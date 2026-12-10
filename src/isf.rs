//! Shaders ISF (Interactive Shader Format) : visuels et filtres de la communauté.
//!
//! Un fichier ISF (`.fs`) est un shader GLSL précédé d'un en-tête JSON (dans un commentaire
//! `/*{ … }*/`) qui décrit ses réglages (curseurs, couleurs, cases, listes, points), ses passes
//! (tampons intermédiaires, éventuellement persistants d'une image à l'autre) et ses images.
//! Le même format est lu par VDMX, MadMapper, Millumin… : des centaines de visuels gratuits
//! existent (isf.video, dossiers d'exemples de ces logiciels).
//!
//! Ce module lit les fichiers et les traduit en GLSL 3.30 ; le rendu est dans `isf_gpu`.
//! Les shaders sont cherchés dans le dossier ISF de l'app, dans les dossiers ISF standard du
//! système (où VDMX et l'éditeur ISF les installent), et quelques exemples sont intégrés.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

/// Type d'un réglage ISF.
#[derive(Clone, Debug, PartialEq)]
pub enum InputKind {
    Float,
    Bool,
    /// Liste de choix (valeurs entières et leurs noms).
    Long { values: Vec<i32>, labels: Vec<String> },
    Color,
    Point2D,
    /// Impulsion : vraie sur une seule image (ici : sur les temps du rythme).
    Event,
    /// Image : la vidéo du calque (`inputImage`), sinon sa vidéo suivante.
    Image,
    /// Son : forme d'onde et spectre, reconstitués d'après l'analyse du rythme.
    Audio,
    AudioFft,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub name: String,
    pub label: String,
    pub kind: InputKind,
    pub default: [f32; 4],
    pub min: [f32; 4],
    pub max: [f32; 4],
}

/// Une passe de rendu.
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    /// Tampon écrit (lisible ensuite sous ce nom) ; aucun : l'image finale.
    pub target: Option<String>,
    /// Le tampon garde son contenu d'une image à l'autre (rétroaction, simulations).
    pub persistent: bool,
    /// Tampon en virgule flottante.
    pub float: bool,
    /// Expressions de taille (`$WIDTH / 2.0`…), sinon celle de l'image.
    pub width: Option<String>,
    pub height: Option<String>,
}

/// Un shader ISF lu et traduit.
#[derive(Debug)]
pub struct Shader {
    pub id: u32,
    pub name: String,
    /// Fichier d'origine (aucun pour les exemples intégrés).
    pub path: Option<PathBuf>,
    pub description: String,
    pub credit: String,
    pub categories: Vec<String>,
    pub inputs: Vec<Input>,
    pub passes: Vec<Pass>,
    /// Images fournies avec le shader : nom du sampler, fichier.
    pub imported: Vec<(String, PathBuf)>,
    /// Sources GLSL 3.30 complètes.
    pub vertex: String,
    pub fragment: String,
    /// Filtre : il transforme la vidéo du calque (réglage `inputImage`).
    pub filter: bool,
    /// Transition : elle passe d'une image à une autre (`startImage`, `endImage`, `progress`).
    pub transition: bool,
    /// Change à chaque relecture du fichier (le programme est alors recompilé).
    pub version: u64,
}

/// Identifiant stable d'un shader, d'après son nom de fichier (enregistré dans les projets).
pub fn id_of(name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.to_lowercase().bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h.max(1)
}

// ------------------------------------------------------------------------------ lecture

/// En-tête JSON : le premier commentaire `/* … */` qui commence par `{`.
fn split_header(src: &str) -> Option<(&str, String)> {
    let mut from = 0;
    while let Some(start) = src[from..].find("/*").map(|k| k + from) {
        let end = src[start + 2..].find("*/").map(|k| k + start + 2)?;
        let inner = &src[start + 2..end];
        if inner.trim_start().starts_with('{') {
            let body = format!("{}{}", &src[..start], &src[end + 2..]);
            return Some((inner, body));
        }
        from = end + 2;
    }
    None
}

/// JSON tolérant : retire les virgules en trop avant `}` et `]` (fréquentes dans les fichiers ISF).
fn relax_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut in_str = false;
    let mut k = 0;
    while k < chars.len() {
        let c = chars[k];
        if in_str {
            out.push(c);
            if c == '\\' && k + 1 < chars.len() {
                out.push(chars[k + 1]);
                k += 1;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if c == ',' {
            let next = chars[k + 1..].iter().find(|c| !c.is_whitespace());
            if !matches!(next, Some('}') | Some(']')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        k += 1;
    }
    out
}

fn num(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => n.as_f64().map(|x| x as f32),
        Value::Bool(b) => Some(*b as i32 as f32),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Valeur d'un réglage : nombre, booléen ou tableau de nombres.
fn vec4(v: Option<&Value>, fallback: [f32; 4]) -> [f32; 4] {
    match v {
        Some(Value::Array(a)) => {
            let mut out = fallback;
            for (k, x) in a.iter().take(4).enumerate() {
                if let Some(x) = num(x) {
                    out[k] = x;
                }
            }
            out
        }
        Some(x) => num(x).map_or(fallback, |x| [x, fallback[1], fallback[2], fallback[3]]),
        None => fallback,
    }
}

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn parse_inputs(j: &Value) -> Vec<Input> {
    let Some(list) = j.get("INPUTS").and_then(Value::as_array) else { return Vec::new() };
    let mut out = Vec::new();
    for i in list {
        let name = text(i.get("NAME"));
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let ty = text(i.get("TYPE")).to_lowercase();
        let (kind, default, min, max) = match ty.as_str() {
            "float" => {
                let min = vec4(i.get("MIN"), [0.0; 4]);
                let max = vec4(i.get("MAX"), [1.0; 4]);
                (InputKind::Float, vec4(i.get("DEFAULT"), [min[0].max(0.0).min(max[0]); 4]), min, max)
            }
            "bool" => (InputKind::Bool, vec4(i.get("DEFAULT"), [0.0; 4]), [0.0; 4], [1.0; 4]),
            "event" => (InputKind::Event, [0.0; 4], [0.0; 4], [1.0; 4]),
            "long" => {
                let mut values: Vec<i32> =
                    i.get("VALUES").and_then(Value::as_array).map_or(Vec::new(), |a| a.iter().filter_map(num).map(|x| x as i32).collect());
                if values.is_empty() {
                    let lo = vec4(i.get("MIN"), [0.0; 4])[0] as i32;
                    let hi = vec4(i.get("MAX"), [lo as f32 + 4.0; 4])[0] as i32;
                    values = (lo..=hi.max(lo).min(lo + 64)).collect();
                }
                let labels: Vec<String> = i.get("LABELS").and_then(Value::as_array).map_or(Vec::new(), |a| a.iter().map(|v| text(Some(v))).collect());
                let labels = values.iter().enumerate().map(|(k, v)| labels.get(k).cloned().unwrap_or_else(|| v.to_string())).collect();
                let first = values.first().copied().unwrap_or(0) as f32;
                let d = vec4(i.get("DEFAULT"), [first; 4]);
                (InputKind::Long { values, labels }, d, [0.0; 4], [0.0; 4])
            }
            "color" => (InputKind::Color, vec4(i.get("DEFAULT"), [1.0; 4]), [0.0; 4], [1.0; 4]),
            "point2d" => {
                let min = vec4(i.get("MIN"), [0.0; 4]);
                let max = vec4(i.get("MAX"), [1.0; 4]);
                (InputKind::Point2D, vec4(i.get("DEFAULT"), [0.5, 0.5, 0.0, 0.0]), min, max)
            }
            "image" => (InputKind::Image, [0.0; 4], [0.0; 4], [0.0; 4]),
            "audio" => (InputKind::Audio, [0.0; 4], [0.0; 4], [0.0; 4]),
            "audiofft" => (InputKind::AudioFft, [0.0; 4], [0.0; 4], [0.0; 4]),
            _ => continue,
        };
        let label = text(i.get("LABEL"));
        out.push(Input { label: if label.is_empty() { pretty(&name) } else { label }, name, kind, default, min, max });
    }
    out
}

/// `fooBarSpeed` → « Foo bar speed ».
fn pretty(name: &str) -> String {
    let mut out = String::new();
    for (k, c) in name.replace('_', " ").chars().enumerate() {
        if k > 0 && c.is_uppercase() && !out.ends_with(' ') {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else if k == 0 {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_passes(j: &Value) -> Vec<Pass> {
    let list = j.get("PASSES").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out: Vec<Pass> = list
        .iter()
        .map(|p| {
            let target = text(p.get("TARGET"));
            let flag = |k: &str| p.get(k).is_some_and(|v| v.as_bool().unwrap_or_else(|| num(v).is_some_and(|x| x != 0.0)));
            let size = |k: &str| p.get(k).map(|v| text(Some(v))).filter(|s| !s.is_empty());
            Pass {
                target: (!target.is_empty()).then_some(target),
                persistent: flag("PERSISTENT"),
                float: flag("FLOAT"),
                width: size("WIDTH"),
                height: size("HEIGHT"),
            }
        })
        .collect();
    if out.is_empty() {
        out.push(Pass { target: None, persistent: false, float: false, width: None, height: None });
    }
    out
}

fn parse_imported(j: &Value, dir: Option<&Path>) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut add = |name: String, v: &Value| {
        let path = text(v.get("PATH"));
        if !name.is_empty() && !path.is_empty() {
            out.push((name, dir.map_or_else(|| PathBuf::from(&path), |d| d.join(&path))));
        }
    };
    match j.get("IMPORTED") {
        Some(Value::Object(m)) => {
            for (k, v) in m {
                let name = text(v.get("NAME"));
                add(if name.is_empty() { k.clone() } else { name }, v);
            }
        }
        Some(Value::Array(a)) => {
            for v in a {
                add(text(v.get("NAME")), v);
            }
        }
        _ => {}
    }
    out
}

/// Remplace des identifiants entiers (pas les morceaux d'autres noms).
fn replace_idents(src: &str, map: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut k = 0;
    while k < bytes.len() {
        let c = bytes[k];
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = k;
            while k < bytes.len() && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_') {
                k += 1;
            }
            let word = &src[start..k];
            out.push_str(map.iter().find(|(a, _)| *a == word).map_or(word, |(_, b)| b));
        } else {
            let ch = src[k..].chars().next().unwrap();
            out.push(ch);
            k += ch.len_utf8();
        }
    }
    out
}

/// Retire les lignes `#version` (la nôtre est ajoutée devant).
fn strip_version(src: &str) -> String {
    src.lines().map(|l| if l.trim_start().starts_with("#version") { "" } else { l }).collect::<Vec<_>>().join("\n")
}

/// Déclarations communes au vertex et au fragment shader.
fn uniforms(inputs: &[Input], passes: &[Pass], imported: &[(String, PathBuf)]) -> String {
    let mut s = String::from(
        "uniform int PASSINDEX;\nuniform vec2 RENDERSIZE;\nuniform float TIME;\nuniform float TIMEDELTA;\n\
         uniform vec4 DATE;\nuniform int FRAMEINDEX;\n",
    );
    let image = |s: &mut String, name: &str| {
        s.push_str(&format!(
            "uniform sampler2D {name};\nuniform vec2 _{name}_imgSize;\nuniform vec4 _{name}_imgRect;\nuniform bool _{name}_flip;\n"
        ));
    };
    for i in inputs {
        match i.kind {
            InputKind::Float => s.push_str(&format!("uniform float {};\n", i.name)),
            InputKind::Bool | InputKind::Event => s.push_str(&format!("uniform bool {};\n", i.name)),
            InputKind::Long { .. } => s.push_str(&format!("uniform int {};\n", i.name)),
            InputKind::Color => s.push_str(&format!("uniform vec4 {};\n", i.name)),
            InputKind::Point2D => s.push_str(&format!("uniform vec2 {};\n", i.name)),
            InputKind::Image | InputKind::Audio | InputKind::AudioFft => image(&mut s, &i.name),
        }
    }
    let mut seen = Vec::new();
    for p in passes {
        if let Some(t) = &p.target
            && !seen.contains(t)
            && !inputs.iter().any(|i| &i.name == t)
        {
            image(&mut s, t);
            seen.push(t.clone());
        }
    }
    for (name, _) in imported {
        image(&mut s, name);
    }
    s
}

const MACROS: &str = "\
#define IMG_NORM_PIXEL(i, c) texture(i, c)
#define IMG_PIXEL(i, c) texture(i, (c) / vec2(textureSize(i, 0)))
#define IMG_THIS_NORM_PIXEL(i) texture(i, isf_FragNormCoord)
#define IMG_THIS_PIXEL(i) texture(i, isf_FragNormCoord)
#define IMG_SIZE(i) vec2(textureSize(i, 0))
#define IMG_NORM_PIXEL_2D(i, s, c) texture(i, c)
#define IMG_PIXEL_2D(i, s, c) texture(i, (c) / vec2(textureSize(i, 0)))
#define IMG_THIS_PIXEL_2D(i, s) texture(i, isf_FragNormCoord)
#define IMG_THIS_NORM_PIXEL_2D(i, s) texture(i, isf_FragNormCoord)
";

const RENAMES_FS: &[(&str, &str)] = &[
    ("gl_FragColor", "isf_FragColor"),
    ("texture2D", "texture"),
    ("texture2DRect", "texture"),
    ("texture2DLod", "textureLod"),
    ("varying", "in"),
    ("vv_FragNormCoord", "isf_FragNormCoord"),
];

const RENAMES_VS: &[(&str, &str)] = &[
    ("texture2D", "texture"),
    ("texture2DRect", "texture"),
    ("texture2DLod", "textureLod"),
    ("varying", "out"),
    ("vv_FragNormCoord", "isf_FragNormCoord"),
    ("vv_vertShaderInit", "isf_vertShaderInit"),
];

/// Lit un shader ISF (`src` : le fichier `.fs`, `vs` : son `.vs` éventuel).
pub fn parse(name: &str, src: &str, vs: Option<&str>, dir: Option<&Path>) -> Result<Shader, String> {
    let (header, body) = split_header(src).ok_or("pas d'en-tête ISF (commentaire /*{ … }*/)")?;
    let j: Value = serde_json::from_str(&relax_json(header)).map_err(|e| format!("en-tête JSON illisible : {e}"))?;
    let inputs = parse_inputs(&j);
    let passes = parse_passes(&j);
    let imported = parse_imported(&j, dir);
    let decl = uniforms(&inputs, &passes, &imported);
    let fragment = format!(
        "#version 330\nin vec2 isf_FragNormCoord;\nout vec4 isf_FragColor;\n{decl}{MACROS}#line 1\n{}",
        replace_idents(&strip_version(&body), RENAMES_FS)
    );
    let init = "layout(location = 0) in vec2 a_pos;\nout vec2 isf_FragNormCoord;\n\
                void isf_vertShaderInit() {\n    gl_Position = vec4(a_pos * 2.0 - 1.0, 0.0, 1.0);\n    isf_FragNormCoord = a_pos;\n}\n";
    let vertex = match vs {
        Some(v) => format!("#version 330\n{init}{decl}#line 1\n{}", replace_idents(&strip_version(v), RENAMES_VS)),
        None => format!("#version 330\n{init}{decl}void main() {{ isf_vertShaderInit(); }}\n"),
    };
    let categories =
        j.get("CATEGORIES").and_then(Value::as_array).map_or(Vec::new(), |a| a.iter().map(|v| text(Some(v))).filter(|s| !s.is_empty()).collect());
    // Toute entrée image compte (`inputImage` des filtres, `startImage` et `endImage` des transitions…).
    let filter = inputs.iter().any(|i| i.kind == InputKind::Image);
    let has = |n: &str, k: InputKind| inputs.iter().any(|i| i.name == n && i.kind == k);
    let transition = has("startImage", InputKind::Image) && has("endImage", InputKind::Image) && has("progress", InputKind::Float);
    Ok(Shader {
        id: id_of(name),
        name: name.to_owned(),
        path: None,
        description: text(j.get("DESCRIPTION")),
        credit: text(j.get("CREDIT")),
        categories,
        inputs,
        passes,
        imported,
        vertex,
        fragment,
        filter,
        transition,
        version: 0,
    })
}

// --------------------------------------------------------------- tailles des passes

/// Évalue une expression de taille ISF (`$WIDTH / 2.0`, `floor($HEIGHT * 0.5)`, `max(…)`…).
pub fn eval(expr: &str, vars: &dyn Fn(&str) -> Option<f32>) -> Option<f32> {
    let toks: Vec<char> = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let mut p = Parser { s: &toks, k: 0, vars };
    let v = p.expr()?;
    (p.k == toks.len() && v.is_finite()).then_some(v)
}

struct Parser<'a> {
    s: &'a [char],
    k: usize,
    vars: &'a dyn Fn(&str) -> Option<f32>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.k).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        let ok = self.peek() == Some(c);
        if ok {
            self.k += 1;
        }
        ok
    }
    fn expr(&mut self) -> Option<f32> {
        let mut v = self.term()?;
        loop {
            if self.eat('+') {
                v += self.term()?;
            } else if self.eat('-') {
                v -= self.term()?;
            } else {
                return Some(v);
            }
        }
    }
    fn term(&mut self) -> Option<f32> {
        let mut v = self.unary()?;
        loop {
            if self.eat('*') {
                v *= self.unary()?;
            } else if self.eat('/') {
                v /= self.unary()?;
            } else {
                return Some(v);
            }
        }
    }
    fn unary(&mut self) -> Option<f32> {
        if self.eat('-') {
            return Some(-self.unary()?);
        }
        if self.eat('+') {
            return self.unary();
        }
        self.atom()
    }
    fn atom(&mut self) -> Option<f32> {
        if self.eat('(') {
            let v = self.expr()?;
            return self.eat(')').then_some(v);
        }
        let c = self.peek()?;
        if c.is_ascii_digit() || c == '.' {
            let start = self.k;
            while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
                self.k += 1;
            }
            return self.s[start..self.k].iter().collect::<String>().parse().ok();
        }
        let var = self.eat('$');
        let start = self.k;
        while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            self.k += 1;
        }
        let name: String = self.s[start..self.k].iter().collect();
        if var {
            return (self.vars)(&name);
        }
        if !self.eat('(') {
            return None;
        }
        let mut args = vec![self.expr()?];
        while self.eat(',') {
            args.push(self.expr()?);
        }
        if !self.eat(')') {
            return None;
        }
        let a = args[0];
        let b = args.get(1).copied();
        Some(match (name.as_str(), b) {
            ("floor", _) => a.floor(),
            ("ceil", _) => a.ceil(),
            ("round", _) => a.round(),
            ("abs", _) => a.abs(),
            ("sqrt", _) => a.sqrt(),
            ("max", Some(b)) => a.max(b),
            ("min", Some(b)) => a.min(b),
            ("pow", Some(b)) => a.powf(b),
            _ => return None,
        })
    }
}

// ------------------------------------------------------------------------ bibliothèque

/// Exemples intégrés (écrits pour OZ Mapping).
const BUILTIN: &[(&str, &str)] = &[
    ("OZ Néons", include_str!("../isf/OZ Néons.fs")),
    ("OZ Traînées", include_str!("../isf/OZ Traînées.fs")),
    ("OZ Prisme", include_str!("../isf/OZ Prisme.fs")),
    ("OZ Mire", include_str!("../isf/OZ Mire.fs")),
];

/// Un fichier qui n'a pas pu être lu.
#[derive(Clone, Debug)]
pub struct Problem {
    pub path: PathBuf,
    pub error: String,
}

#[derive(Default)]
pub struct Library {
    /// Rangés par nom.
    pub shaders: Vec<Arc<Shader>>,
    pub problems: Vec<Problem>,
    /// Date de chaque fichier lu (relu s'il change).
    stamps: HashMap<PathBuf, SystemTime>,
    by_id: HashMap<u32, Arc<Shader>>,
    scanned: Option<Instant>,
    version: u64,
    /// Noms des shaders, gardés pour toujours (étiquettes `&'static str`).
    names: HashMap<u32, &'static str>,
}

fn library() -> &'static RwLock<Library> {
    static LIB: OnceLock<RwLock<Library>> = OnceLock::new();
    LIB.get_or_init(|| RwLock::new(Library::default()))
}

/// Dossier ISF de l'app (créé au besoin).
pub fn user_folder() -> Option<PathBuf> {
    // OZ_ISF_DIR=chemin : autre dossier (essais sans toucher au vrai).
    let dir = match std::env::var_os("OZ_ISF_DIR") {
        Some(d) => PathBuf::from(d),
        None => crate::sketch::data_dir()?.join("ISF"),
    };
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// Dossiers parcourus : celui de l'app, puis les dossiers ISF standard du système.
pub fn folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = user_folder().into_iter().collect();
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            out.push(PathBuf::from(home).join("Library/Graphics/ISF"));
        }
        out.push(PathBuf::from("/Library/Graphics/ISF"));
    }
    #[cfg(windows)]
    out.push(PathBuf::from(r"C:\ProgramData\ISF"));
    #[cfg(all(unix, not(target_os = "macos")))]
    out.push(PathBuf::from("/usr/share/ISF"));
    out.retain(|d| d.is_dir());
    out
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 3 {
                collect(&p, depth + 1, out);
            }
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("fs")) {
            out.push(p);
        }
    }
}

/// Relit les dossiers si le dernier passage date de plus de `every` (les shaders modifiés
/// sont relus : on peut les éditer pendant que le visuel tourne).
pub fn refresh(every: Duration) {
    {
        let lib = library().read().unwrap();
        if lib.scanned.is_some_and(|t| t.elapsed() < every) {
            return;
        }
    }
    let mut files = Vec::new();
    for d in folders() {
        collect(&d, 0, &mut files);
    }
    let mut lib = library().write().unwrap();
    let first = lib.scanned.is_none();
    lib.scanned = Some(Instant::now());
    let stamps: HashMap<PathBuf, SystemTime> =
        files.iter().filter_map(|p| Some((p.clone(), std::fs::metadata(p).ok()?.modified().ok()?))).collect();
    if !first && stamps == lib.stamps {
        return;
    }
    let mut shaders: Vec<Arc<Shader>> = Vec::new();
    let mut problems = Vec::new();
    for (name, src) in BUILTIN {
        match parse(name, src, None, None) {
            Ok(s) => shaders.push(Arc::new(s)),
            Err(e) => problems.push(Problem { path: PathBuf::from(name), error: e }),
        }
    }
    for path in &files {
        let name = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let id = id_of(&name);
        if shaders.iter().any(|s| s.id == id) {
            continue; // même nom dans plusieurs dossiers : le premier (celui de l'app) gagne
        }
        // Inchangé : on garde le shader déjà lu (et son programme compilé).
        if lib.stamps.get(path) == stamps.get(path)
            && let Some(old) = lib.by_id.get(&id).filter(|s| s.path.as_deref() == Some(path.as_path()))
        {
            shaders.push(old.clone());
            continue;
        }
        let read = std::fs::read_to_string(path).map_err(|e| e.to_string());
        let vs = std::fs::read_to_string(path.with_extension("vs")).ok();
        match read.and_then(|src| parse(&name, &src, vs.as_deref(), path.parent())) {
            Ok(mut s) => {
                lib.version += 1;
                s.version = lib.version;
                s.path = Some(path.clone());
                shaders.push(Arc::new(s));
            }
            Err(e) => problems.push(Problem { path: path.clone(), error: e }),
        }
    }
    shaders.sort_by_key(|s| s.name.to_lowercase());
    lib.by_id = shaders.iter().map(|s| (s.id, s.clone())).collect();
    for s in &shaders {
        if !lib.names.contains_key(&s.id) {
            let leaked: &'static str = Box::leak(s.name.clone().into_boxed_str());
            lib.names.insert(s.id, leaked);
        }
    }
    lib.shaders = shaders;
    lib.problems = problems;
    lib.stamps = stamps;
}

/// Force une relecture complète au prochain `refresh`.
pub fn rescan() {
    let mut lib = library().write().unwrap();
    lib.scanned = None;
}

pub fn get(id: u32) -> Option<Arc<Shader>> {
    library().read().unwrap().by_id.get(&id).cloned()
}

pub fn all() -> Vec<Arc<Shader>> {
    library().read().unwrap().shaders.clone()
}

pub fn problems() -> Vec<Problem> {
    library().read().unwrap().problems.clone()
}

/// Nom d'un shader (« ISF introuvable » s'il n'est pas installé sur cette machine).
pub fn name(id: u32) -> &'static str {
    library().read().unwrap().names.get(&id).copied().unwrap_or("ISF introuvable")
}

/// Copie des fichiers ISF dans le dossier de l'app (avec leur `.vs` et leurs images).
pub fn import(files: &[PathBuf]) -> Result<usize, String> {
    let dir = user_folder().ok_or("dossier de l'app introuvable")?;
    let mut n = 0;
    for f in files {
        let src = std::fs::read_to_string(f).map_err(|e| format!("{} : {e}", f.display()))?;
        let name = f.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let shader = parse(&name, &src, None, f.parent()).map_err(|e| format!("{name} : {e}"))?;
        let copy = |from: &Path| -> Result<(), String> {
            let to = dir.join(from.file_name().ok_or("nom de fichier")?);
            if from != to {
                std::fs::copy(from, &to).map_err(|e| format!("{} : {e}", from.display()))?;
            }
            Ok(())
        };
        copy(f)?;
        let vs = f.with_extension("vs");
        if vs.exists() {
            copy(&vs)?;
        }
        for (_, img) in &shader.imported {
            // Images à côté du shader : copiées en gardant le chemin relatif.
            if let (Some(parent), Ok(rel)) = (f.parent(), img.strip_prefix(f.parent().unwrap_or(Path::new("")))) {
                let to = dir.join(rel);
                if let Some(d) = to.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                let _ = std::fs::copy(parent.join(rel), to);
            }
        }
        n += 1;
    }
    rescan();
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"/*{
        "DESCRIPTION": "test",
        "CATEGORIES": ["Generator"],
        "INPUTS": [
            {"NAME": "speed", "TYPE": "float", "DEFAULT": 0.5, "MIN": 0.0, "MAX": 2.0},
            {"NAME": "tint", "TYPE": "color", "DEFAULT": [1.0, 0.5, 0.0, 1.0]},
            {"NAME": "mode", "TYPE": "long", "VALUES": [0, 1, 2], "LABELS": ["A", "B", "C"], "DEFAULT": 1},
            {"NAME": "center", "TYPE": "point2D", "DEFAULT": [0.25, 0.75]},
        ],
        "PASSES": [{"TARGET": "buf", "PERSISTENT": true, "WIDTH": "$WIDTH/2"}, {}],
    }*/
    varying vec2 foo;
    void main() { gl_FragColor = texture2D(buf, vv_FragNormCoord) * tint; }
    "#;

    #[test]
    fn parses_header_and_translates() {
        let s = parse("Test", SAMPLE, None, None).unwrap();
        assert_eq!(s.inputs.len(), 4);
        assert_eq!(s.inputs[0].default[0], 0.5);
        assert_eq!(s.inputs[1].default, [1.0, 0.5, 0.0, 1.0]);
        assert!(matches!(&s.inputs[2].kind, InputKind::Long { labels, .. } if labels[2] == "C"));
        assert_eq!(s.inputs[3].default[..2], [0.25, 0.75]);
        assert_eq!(s.passes.len(), 2);
        assert!(s.passes[0].persistent && s.passes[1].target.is_none());
        assert!(s.fragment.contains("isf_FragColor = texture(buf, isf_FragNormCoord)"));
        assert!(s.fragment.contains("in vec2 foo;"));
        assert!(s.fragment.contains("uniform sampler2D buf;"));
        assert!(!s.filter && !s.transition);
    }

    #[test]
    fn size_expressions() {
        let v = |n: &str| match n {
            "WIDTH" => Some(1920.0),
            "HEIGHT" => Some(1080.0),
            _ => None,
        };
        assert_eq!(eval("$WIDTH/2", &v), Some(960.0));
        assert_eq!(eval("floor($HEIGHT * 0.33)", &v), Some(356.0));
        assert_eq!(eval("max($WIDTH, 2000.0) - -1", &v), Some(2001.0));
        assert_eq!(eval("$NOPE", &v), None);
    }

    #[test]
    fn builtins_parse() {
        for (name, src) in BUILTIN {
            parse(name, src, None, None).unwrap_or_else(|e| panic!("{name} : {e}"));
        }
    }

    #[test]
    fn ids_are_stable() {
        assert_eq!(id_of("Plasma"), id_of("plasma"));
        assert_ne!(id_of("a"), id_of("b"));
    }
}

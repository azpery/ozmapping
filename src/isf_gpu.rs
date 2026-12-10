//! Rendu des shaders ISF (voir `isf.rs`) : compilation, passes, tampons persistants, images.
//!
//! Convention ISF : coordonnées 0..1 avec y vers le haut (celle d'OpenGL). Les vidéos de l'app
//! sont stockées la première ligne en haut : elles sont recopiées retournées avant d'être
//! données au shader, et l'image finale est lue retournée par la passe des visuels générés.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::glow::{self, HasContext as _};

use crate::isf::{self, InputKind, Shader};

/// Ce qu'il faut pour dessiner un shader ISF sur un calque à cet instant.
#[derive(Clone, Debug, PartialEq)]
pub struct IsfDraw {
    pub id: u32,
    /// Valeurs des réglages (nom, valeur) ; les absents gardent leur valeur par défaut.
    pub values: Vec<(String, [f32; 4])>,
    /// Un temps tombe sur cette image (réglages « event »).
    pub beat: bool,
    /// Son : niveau, basses, aigus (0..1).
    pub sound: [f32; 3],
}

struct Prog {
    version: u64,
    program: Option<glow::Program>,
}

/// Tampon d'une passe : deux textures (on lit l'une, on écrit l'autre, puis on échange).
struct Buffer {
    tex: [glow::Texture; 2],
    fbo: [glow::Framebuffer; 2],
    cur: usize,
    size: (u32, u32),
    float: bool,
}

struct Image {
    tex: glow::Texture,
    fbo: glow::Framebuffer,
    size: (u32, u32),
}

#[derive(Default)]
struct Instance {
    buffers: HashMap<String, Buffer>,
    /// Image finale (quand la dernière passe n'écrit pas dans un tampon nommé).
    out: Option<Image>,
    /// Copies retournées des vidéos données au shader.
    inputs: HashMap<String, Image>,
    frame: i32,
    /// Temps du visuel au premier dessin : le shader compte le sien depuis zéro (beaucoup
    /// s'initialisent quand `TIME` est proche de zéro).
    start: Option<f32>,
    last_time: Option<f32>,
    used: Option<Instant>,
}

#[derive(Default)]
pub struct IsfRenderer {
    programs: HashMap<u32, Prog>,
    /// Par calque et par shader.
    instances: HashMap<(u64, u32), Instance>,
    /// Images fournies avec les shaders.
    images: HashMap<PathBuf, Option<(glow::Texture, (u32, u32))>>,
    /// Forme d'onde et spectre.
    audio: Option<[glow::Texture; 2]>,
    copy_fbo: Option<glow::Framebuffer>,
    /// Erreurs de compilation, par shader.
    pub errors: HashMap<u32, String>,
}

const AUDIO_BINS: usize = 256;

/// Visuel donné aux filtres d'un calque sans vidéo : on voit tout de suite ce que fait le filtre.
pub const DEMO: &str = "OZ Mire";
/// Seconde image de démonstration (image d'arrivée des transitions).
pub const DEMO_B: &str = "OZ Néons";
/// Durée d'un aller-retour d'une transition qui avance toute seule, en secondes de visuel.
const TRANSITION_LOOP: f32 = 6.0;

unsafe fn new_texture(gl: &glow::Context, size: (u32, u32), float: bool, wrap: u32) -> Option<glow::Texture> {
    unsafe {
        let t = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, wrap as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, wrap as i32);
        let (internal, ty) = if float { (glow::RGBA32F, glow::FLOAT) } else { (glow::RGBA8, glow::UNSIGNED_BYTE) };
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            internal as i32,
            size.0 as i32,
            size.1 as i32,
            0,
            glow::RGBA,
            ty,
            glow::PixelUnpackData::Slice(None),
        );
        Some(t)
    }
}

/// Texture + framebuffer, effacés (transparents).
unsafe fn new_image(gl: &glow::Context, size: (u32, u32), float: bool) -> Option<Image> {
    unsafe {
        let tex = new_texture(gl, size, float, glow::CLAMP_TO_EDGE)?;
        let fbo = gl.create_framebuffer().ok()?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
        gl.clear_color(0.0, 0.0, 0.0, 0.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        Some(Image { tex, fbo, size })
    }
}

unsafe fn delete_image(gl: &glow::Context, i: &Image) {
    unsafe {
        gl.delete_framebuffer(i.fbo);
        gl.delete_texture(i.tex);
    }
}

unsafe fn delete_instance(gl: &glow::Context, inst: &Instance) {
    unsafe {
        for b in inst.buffers.values() {
            for k in 0..2 {
                gl.delete_framebuffer(b.fbo[k]);
                gl.delete_texture(b.tex[k]);
            }
        }
        for i in inst.inputs.values().chain(inst.out.iter()) {
            delete_image(gl, i);
        }
    }
}

unsafe fn compile(gl: &glow::Context, s: &Shader) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, what, src) in [(glow::VERTEX_SHADER, "vertex", &s.vertex), (glow::FRAGMENT_SHADER, "fragment", &s.fragment)] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, src);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let log = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                for s in shaders {
                    gl.delete_shader(s);
                }
                gl.delete_program(program);
                return Err(format!("{what} : {}", log.trim()));
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        gl.bind_attrib_location(program, 0, "a_pos");
        gl.link_program(program);
        let ok = gl.get_program_link_status(program);
        let log = gl.get_program_info_log(program);
        for s in shaders {
            gl.detach_shader(program, s);
            gl.delete_shader(s);
        }
        if !ok {
            gl.delete_program(program);
            return Err(format!("édition de liens : {}", log.trim()));
        }
        Ok(program)
    }
}

/// Date ISF : année, mois, jour, secondes depuis minuit (UTC).
fn date() -> [f32; 4] {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let days = (secs / 86400.0).floor() as i64;
    // Date civile d'après le nombre de jours (algorithme de Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    [y as f32, m as f32, d as f32, (secs - days as f64 * 86400.0) as f32]
}

impl IsfRenderer {
    pub fn error(&self, id: u32) -> Option<&str> {
        self.errors.get(&id).map(String::as_str)
    }

    pub unsafe fn destroy(&mut self, gl: &glow::Context) {
        unsafe {
            for (_, p) in self.programs.drain() {
                if let Some(p) = p.program {
                    gl.delete_program(p);
                }
            }
            for (_, inst) in self.instances.drain() {
                delete_instance(gl, &inst);
            }
            for (_, i) in self.images.drain() {
                if let Some((t, _)) = i {
                    gl.delete_texture(t);
                }
            }
            if let Some(a) = self.audio.take() {
                gl.delete_texture(a[0]);
                gl.delete_texture(a[1]);
            }
            if let Some(f) = self.copy_fbo.take() {
                gl.delete_framebuffer(f);
            }
        }
    }

    /// Libère ce qui n'a pas servi depuis quelques secondes (calque supprimé, visuel changé).
    pub unsafe fn forget_unused(&mut self, gl: &glow::Context) {
        const GRACE: Duration = Duration::from_secs(3);
        self.instances.retain(|_, inst| {
            let keep = inst.used.is_some_and(|t| t.elapsed() < GRACE);
            if !keep {
                unsafe { delete_instance(gl, inst) };
            }
            keep
        });
    }

    unsafe fn program(&mut self, gl: &glow::Context, s: &Shader) -> Option<glow::Program> {
        if self.programs.get(&s.id).is_none_or(|p| p.version != s.version) {
            if let Some(old) = self.programs.remove(&s.id).and_then(|p| p.program) {
                unsafe { gl.delete_program(old) };
            }
            let program = match unsafe { compile(gl, s) } {
                Ok(p) => {
                    self.errors.remove(&s.id);
                    Some(p)
                }
                Err(e) => {
                    eprintln!("ISF « {} » : {e}", s.name);
                    self.errors.insert(s.id, e);
                    None
                }
            };
            self.programs.insert(s.id, Prog { version: s.version, program });
        }
        self.programs.get(&s.id)?.program
    }

    /// Image fournie avec un shader (chargée au premier usage).
    unsafe fn imported(&mut self, gl: &glow::Context, path: &PathBuf) -> Option<(glow::Texture, (u32, u32))> {
        if let Some(i) = self.images.get(path) {
            return *i;
        }
        let loaded = image::open(path).ok().and_then(|img| unsafe {
            // Première ligne en bas, comme l'attend OpenGL.
            let img = img.flipv().to_rgba8();
            let size = img.dimensions();
            let t = new_texture(gl, size, false, glow::REPEAT)?;
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                size.0 as i32,
                size.1 as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(img.as_raw())),
            );
            Some((t, size))
        });
        self.images.insert(path.clone(), loaded);
        loaded
    }

    /// Forme d'onde et spectre reconstitués d'après le niveau, les basses et les aigus.
    unsafe fn audio(&mut self, gl: &glow::Context, sound: [f32; 3], time: f32) -> Option<[glow::Texture; 2]> {
        unsafe {
            if self.audio.is_none() {
                let a = new_texture(gl, (AUDIO_BINS as u32, 1), false, glow::CLAMP_TO_EDGE)?;
                let b = new_texture(gl, (AUDIO_BINS as u32, 1), false, glow::CLAMP_TO_EDGE)?;
                self.audio = Some([a, b]);
            }
            let tex = self.audio?;
            let [level, bass, high] = sound.map(|v| v.clamp(0.0, 1.0));
            let mut wave = vec![0u8; AUDIO_BINS * 4];
            let mut fft = vec![0u8; AUDIO_BINS * 4];
            for k in 0..AUDIO_BINS {
                let x = k as f32 / (AUDIO_BINS - 1) as f32;
                let w = 0.5
                    + 0.5 * (bass * (x * 12.0 + time * 9.0).sin() * 0.6 + level * (x * 47.0 - time * 23.0).sin() * 0.3 + high * (x * 190.0 + time * 61.0).sin() * 0.2);
                let bell = |c: f32, r: f32| (-((x - c) / r).powi(2)).exp();
                let f = bass * (-x * 7.0).exp() + level * 0.6 * bell(0.3, 0.25) + high * 0.7 * bell(0.8, 0.3);
                for (buf, v) in [(&mut wave, w), (&mut fft, f)] {
                    let b = (v.clamp(0.0, 1.0) * 255.0) as u8;
                    buf[k * 4..k * 4 + 4].copy_from_slice(&[b, b, b, 255]);
                }
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            for (t, data) in [(tex[0], &wave), (tex[1], &fft)] {
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    AUDIO_BINS as i32,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(data)),
                );
            }
            Some(tex)
        }
    }

    /// Comme `render`, en comblant ce qui manque pour qu'on voie toujours quelque chose :
    /// un filtre ou une transition sans vidéo reçoit des visuels de démonstration, et une
    /// transition dont on n'a pas réglé l'avancement fait des allers-retours toute seule.
    pub unsafe fn render_filled(
        &mut self,
        gl: &glow::Context,
        layer: u64,
        d: &IsfDraw,
        size: (u32, u32),
        time: f32,
        video: [Option<(glow::Texture, (u32, u32))>; 2],
        black: glow::Texture,
    ) -> Option<glow::Texture> {
        let shader = isf::get(d.id)?;
        let (mut video, mut upright) = (video, false);
        let mut d = std::borrow::Cow::Borrowed(d);
        unsafe {
            if shader.filter && video[0].is_none() && video[1].is_none() {
                let demo = |name: &str| IsfDraw { id: isf::id_of(name), values: Vec::new(), beat: d.beat, sound: d.sound };
                video[0] = self.render(gl, layer, &demo(DEMO), size, time, [None, None], false, black).map(|t| (t, size));
                if shader.transition {
                    video[1] = self.render(gl, layer, &demo(DEMO_B), size, time, [None, None], false, black).map(|t| (t, size));
                }
                upright = true;
            }
            if shader.transition && !d.values.iter().any(|(n, _)| n == "progress") {
                let (lo, hi) = shader.inputs.iter().find(|i| i.name == "progress").map_or((0.0, 1.0), |i| (i.min[0], i.max[0]));
                let t = (time / TRANSITION_LOOP).rem_euclid(1.0);
                // Aller-retour adouci, avec une pause à chaque bout.
                let tri = (1.0 - (2.0 * t - 1.0).abs()) * 1.4 - 0.2;
                let p = tri.clamp(0.0, 1.0);
                let p = p * p * (3.0 - 2.0 * p);
                d.to_mut().values.push(("progress".into(), [lo + (hi - lo) * p, 0.0, 0.0, 0.0]));
            }
            self.render(gl, layer, &d, size, time, video, upright, black)
        }
    }

    /// Essaie chaque shader installé : (nom, erreur de compilation, image restée noire).
    /// Le quad plein écran doit être en place, sans découpage ni fusion.
    pub unsafe fn probe_all(&mut self, gl: &glow::Context, black: glow::Texture) -> Vec<(String, Option<String>, bool)> {
        let size = (320u32, 180u32);
        let mut out = Vec::new();
        unsafe {
            let fbo = gl.create_framebuffer().ok();
            for (n, s) in isf::all().iter().enumerate() {
                self.program(gl, s);
                if let Some(e) = self.errors.get(&s.id) {
                    out.push((s.name.clone(), Some(e.clone()), false));
                    continue;
                }
                let layer = 0xFFFF_0000_0000 + n as u64;
                let d = IsfDraw { id: s.id, values: Vec::new(), beat: false, sound: [0.6, 0.7, 0.4] };
                let mut brightest = 0u8;
                // Plusieurs instants : tampons persistants, animations, transitions.
                for step in 0..8 {
                    let time = 0.7 + step as f32 * 0.45;
                    let Some(tex) = self.render_filled(gl, layer, &d, size, time, [None, None], black) else { continue };
                    gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
                    gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
                    let mut px = vec![0u8; (size.0 * size.1 * 4) as usize];
                    gl.read_pixels(0, 0, size.0 as i32, size.1 as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
                    for p in px.chunks_exact(4) {
                        // La couleur compte même sans transparence renseignée (voir la passe des visuels).
                        brightest = brightest.max(p[0].max(p[1]).max(p[2]));
                    }
                }
                out.push((s.name.clone(), None, brightest < 8));
                if let Some(inst) = self.instances.remove(&(layer, s.id)) {
                    delete_instance(gl, &inst);
                }
                for demo in [DEMO, DEMO_B] {
                    if let Some(inst) = self.instances.remove(&(layer, isf::id_of(demo))) {
                        delete_instance(gl, &inst);
                    }
                }
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            if let Some(f) = fbo {
                gl.delete_framebuffer(f);
            }
        }
        out
    }

    /// Dessine le shader `d` du calque `layer` à la taille `size` et renvoie son image.
    /// `video` : les vidéos du calque (actuelle et suivante), `black` : texture noire.
    /// Un filtre sans vidéo est montré sur un visuel de démonstration (voir `DEMO`).
    /// Le quad plein écran (attribut 0, 0..1) doit être en place ; le framebuffer, la zone de
    /// dessin et le programme sont changés (à l'appelant de remettre les siens).
    pub unsafe fn render(
        &mut self,
        gl: &glow::Context,
        layer: u64,
        d: &IsfDraw,
        size: (u32, u32),
        time: f32,
        video: [Option<(glow::Texture, (u32, u32))>; 2],
        // Les images de `video` ont déjà y vers le haut (image d'un autre shader) : pas de copie retournée.
        upright: bool,
        black: glow::Texture,
    ) -> Option<glow::Texture> {
        let shader: Arc<Shader> = isf::get(d.id)?;
        unsafe {
            let program = self.program(gl, &shader)?;
            let size = (size.0.max(1), size.1.max(1));
            let value = |name: &str, default: [f32; 4]| d.values.iter().find(|(n, _)| n == name).map_or(default, |(_, v)| *v);

            // Textures des réglages « image » : (nom, texture, taille).
            let mut bound: Vec<(String, glow::Texture, (u32, u32))> = Vec::new();
            let needs_audio = shader.inputs.iter().any(|i| matches!(i.kind, InputKind::Audio | InputKind::AudioFft));
            let audio = if needs_audio { self.audio(gl, d.sound, time) } else { None };
            if self.copy_fbo.is_none() {
                self.copy_fbo = gl.create_framebuffer().ok();
            }
            let copy_fbo = self.copy_fbo?;
            for (name, path) in &shader.imported {
                let (t, s) = self.imported(gl, path).unwrap_or((black, (1, 1)));
                bound.push((name.clone(), t, s));
            }
            let inst = self.instances.entry((layer, d.id)).or_default();
            inst.used = Some(Instant::now());
            let dt = inst.last_time.map_or(0.0, |t| (time - t).clamp(-0.1, 0.1));
            inst.last_time = Some(time);
            // Le temps du visuel boucle (et recule à vitesse négative) : on repart alors de zéro.
            if inst.start.is_none_or(|s| time < s) {
                inst.start = Some(time);
            }
            let time = time - inst.start.unwrap_or(time);
            let first = inst.frame == 0;

            for i in &shader.inputs {
                match i.kind {
                    InputKind::Image => {
                        let first = matches!(i.name.as_str(), "inputImage" | "startImage");
                        let src = if first { video[0].or(video[1]) } else { video[1].or(video[0]) };
                        let Some((src, src_size)) = src else {
                            bound.push((i.name.clone(), black, (1, 1)));
                            continue;
                        };
                        if upright {
                            bound.push((i.name.clone(), src, src_size));
                            continue;
                        }
                        // Copie retournée (la vidéo a sa première ligne en haut).
                        if inst.inputs.get(&i.name).is_some_and(|c| c.size != src_size)
                            && let Some(old) = inst.inputs.remove(&i.name)
                        {
                            delete_image(gl, &old);
                        }
                        if !inst.inputs.contains_key(&i.name) {
                            let img = new_image(gl, src_size, false)?;
                            inst.inputs.insert(i.name.clone(), img);
                        }
                        let copy = &inst.inputs[&i.name];
                        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(copy_fbo));
                        gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(src), 0);
                        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(copy.fbo));
                        let (w, h) = (src_size.0 as i32, src_size.1 as i32);
                        gl.blit_framebuffer(0, 0, w, h, 0, h, w, 0, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                        gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
                        bound.push((i.name.clone(), copy.tex, src_size));
                    }
                    InputKind::Audio => bound.push((i.name.clone(), audio.map_or(black, |a| a[0]), (AUDIO_BINS as u32, 1))),
                    InputKind::AudioFft => bound.push((i.name.clone(), audio.map_or(black, |a| a[1]), (AUDIO_BINS as u32, 1))),
                    _ => {}
                }
            }

            // Tampons des passes, (re)créés à la bonne taille.
            let vars = |name: &str| match name {
                "WIDTH" => Some(size.0 as f32),
                "HEIGHT" => Some(size.1 as f32),
                _ => shader.inputs.iter().find(|i| i.name == name).map(|i| value(name, i.default)[0]),
            };
            let pass_size = |p: &isf::Pass| {
                let dim = |e: &Option<String>, full: u32| {
                    e.as_deref().and_then(|e| isf::eval(e, &vars)).map_or(full, |v| (v.round() as i64).clamp(1, 8192) as u32)
                };
                (dim(&p.width, size.0), dim(&p.height, size.1))
            };
            for p in &shader.passes {
                let Some(target) = &p.target else { continue };
                let want = pass_size(p);
                if inst.buffers.get(target).is_some_and(|b| b.size != want || b.float != p.float)
                    && let Some(b) = inst.buffers.remove(target)
                {
                    for k in 0..2 {
                        gl.delete_framebuffer(b.fbo[k]);
                        gl.delete_texture(b.tex[k]);
                    }
                }
                if !inst.buffers.contains_key(target) {
                    let a = new_image(gl, want, p.float)?;
                    let b = new_image(gl, want, p.float)?;
                    inst.buffers.insert(target.clone(), Buffer { tex: [a.tex, b.tex], fbo: [a.fbo, b.fbo], cur: 0, size: want, float: p.float });
                }
            }
            if inst.out.as_ref().is_some_and(|o| o.size != size)
                && let Some(o) = inst.out.take()
            {
                delete_image(gl, &o);
            }
            if inst.out.is_none() {
                inst.out = new_image(gl, size, false);
            }

            gl.use_program(Some(program));
            let loc = |name: &str| gl.get_uniform_location(program, name);
            gl.uniform_1_f32(loc("TIME").as_ref(), time);
            gl.uniform_1_f32(loc("TIMEDELTA").as_ref(), dt);
            gl.uniform_1_i32(loc("FRAMEINDEX").as_ref(), inst.frame);
            let date = date();
            gl.uniform_4_f32(loc("DATE").as_ref(), date[0], date[1], date[2], date[3]);
            for i in &shader.inputs {
                let v = value(&i.name, i.default);
                let l = loc(&i.name);
                match i.kind {
                    InputKind::Float => gl.uniform_1_f32(l.as_ref(), v[0]),
                    InputKind::Bool => gl.uniform_1_i32(l.as_ref(), (v[0] > 0.5) as i32),
                    InputKind::Long { .. } => gl.uniform_1_i32(l.as_ref(), v[0].round() as i32),
                    // Sur les temps, et à la première image (départ des simulations).
                    InputKind::Event => gl.uniform_1_i32(l.as_ref(), (d.beat || first) as i32),
                    InputKind::Color => gl.uniform_4_f32(l.as_ref(), v[0], v[1], v[2], v[3]),
                    InputKind::Point2D => gl.uniform_2_f32(l.as_ref(), v[0], v[1]),
                    _ => {}
                }
            }
            let bind = |unit: u32, name: &str, tex: glow::Texture, s: (u32, u32)| {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                gl.uniform_1_i32(loc(name).as_ref(), unit as i32);
                gl.uniform_2_f32(loc(&format!("_{name}_imgSize")).as_ref(), s.0 as f32, s.1 as f32);
                gl.uniform_4_f32(loc(&format!("_{name}_imgRect")).as_ref(), 0.0, 0.0, 1.0, 1.0);
                gl.uniform_1_i32(loc(&format!("_{name}_flip")).as_ref(), 0);
            };

            let mut result = None;
            for (index, p) in shader.passes.iter().enumerate() {
                // Textures : réglages et images, puis les tampons (leur dernier contenu).
                let mut unit = 0;
                for (name, tex, s) in &bound {
                    bind(unit, name, *tex, *s);
                    unit += 1;
                }
                for (name, b) in &inst.buffers {
                    if unit >= 15 {
                        break;
                    }
                    bind(unit, name, b.tex[b.cur], b.size);
                    unit += 1;
                }
                let (fbo, tex, target_size) = match p.target.as_ref().and_then(|t| inst.buffers.get(t)) {
                    Some(b) => (b.fbo[1 - b.cur], b.tex[1 - b.cur], b.size),
                    None => {
                        let o = inst.out.as_ref()?;
                        (o.fbo, o.tex, o.size)
                    }
                };
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.viewport(0, 0, target_size.0 as i32, target_size.1 as i32);
                gl.uniform_1_i32(loc("PASSINDEX").as_ref(), index as i32);
                gl.uniform_2_f32(loc("RENDERSIZE").as_ref(), target_size.0 as f32, target_size.1 as f32);
                gl.draw_arrays(glow::TRIANGLES, 0, 6);
                if let Some(b) = p.target.as_ref().and_then(|t| inst.buffers.get_mut(t)) {
                    b.cur = 1 - b.cur;
                }
                result = Some(tex);
            }
            inst.frame = inst.frame.wrapping_add(1);
            for unit in 0..16 {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            gl.active_texture(glow::TEXTURE0);
            result
        }
    }
}

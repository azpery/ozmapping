//! Mapping par caméra : une caméra regarde la scène, les objets (ou les personnes) sont
//! détectés en direct et suivis d'une image à l'autre, puis colorés à leur place exacte dans la
//! sortie (chacun sa couleur, animée comme un effet de groupe).
//!
//! - **Calage** : les coins de l'image projetée tels que la caméra les voit. Une homographie
//!   passe d'un point de la sortie (0..1) au point de l'image de la caméra qui le regarde.
//! - **Détection** (fil à part) : différence avec le fond mémorisé, objets clairs ou sombres, ou
//!   sujet trouvé par le réseau U²-Net ; lissée dans le temps, nettoyée, découpée en éléments.
//! - **Suivi** : chaque élément garde son identifiant (et donc sa couleur) tant qu'il bouge.
//! - **Rendu** : une carte des éléments aux proportions de la sortie ; l'app la colore à chaque
//!   image, et elle sert de source à un calque (effets, fondus, sorties comme d'habitude).
//!
//! La caméra voit aussi ce qu'on projette. Une **marge négative** (éléments légèrement rétrécis)
//! évite que la lumière projetée à côté d'un objet ne soit prise pour un objet : une tache qui
//! n'existerait que par sa propre lumière rétrécit à chaque image et disparaît.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::camera::CamSource;
use crate::group_fx::GroupEffect;
use crate::video::{Frame, FrameSlot};

/// Largeur maximale de l'image de travail de la détection.
const WORK_W: usize = 320;
/// Largeur de la carte des éléments (la hauteur suit les proportions de la sortie).
pub const MAP_W: usize = 480;
/// Au plus ce nombre d'éléments (couleurs distinctes).
pub const MAX_ELEMENTS: u32 = 32;
/// Images pendant lesquelles un élément disparu garde son identifiant (il peut revenir).
const HOLD_FRAMES: u32 = 20;
/// Images moyennées pour mémoriser le fond.
pub const LEARN_FRAMES: usize = 12;

/// Comment trouver les éléments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Detect {
    /// Ce qui a changé depuis la photo de la scène vide.
    #[default]
    Background,
    /// Ce qui est plus clair que le fond (objets blancs sur fond sombre).
    Light,
    /// Ce qui est plus sombre que le fond.
    Dark,
    /// Le sujet principal, trouvé par le réseau de neurones.
    Subject,
}

impl Detect {
    pub const ALL: [Detect; 4] = [Detect::Background, Detect::Light, Detect::Dark, Detect::Subject];

    pub fn label(self) -> &'static str {
        match self {
            Detect::Background => "Différence avec le fond",
            Detect::Light => "Objets clairs",
            Detect::Dark => "Objets sombres",
            Detect::Subject => "Sujet (IA)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Detect::Background => {
                "Mémorisez la scène vide, puis tout ce qui arrive est détecté : personnes, objets posés, déplacés. \
                 Le plus fiable pour suivre ce qui bouge."
            }
            Detect::Light => "Ce qui est plus clair que le fond : objets blancs devant un fond noir (cubes, sculptures).",
            Detect::Dark => "Ce qui est plus sombre que le fond : objets devant un mur clair.",
            Detect::Subject => "Le sujet principal vu par la caméra (réseau U²-Net). Plus lent, sans photo du fond.",
        }
    }
}

/// Ce qui est coloré dans chaque élément.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    #[default]
    Fill,
    Outline,
    /// Intérieur atténué et contour plein.
    Both,
}

impl Style {
    pub const ALL: [Style; 3] = [Style::Fill, Style::Outline, Style::Both];

    pub fn label(self) -> &'static str {
        match self {
            Style::Fill => "Plein",
            Style::Outline => "Contour",
            Style::Both => "Plein + contour",
        }
    }
}

/// Ce que montre un calque relié à la caméra.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Show {
    /// Les éléments détectés, colorés.
    #[default]
    Elements,
    /// L'image brute de la caméra.
    Camera,
}

/// Réglages du mapping par caméra (enregistrés avec le projet).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CamSetup {
    pub source: CamSource,
    pub detect: Detect,
    /// 0..1 : plus haut, plus de choses détectées.
    pub sensitivity: f32,
    /// Taille minimale d'un élément, en fraction de l'image de la caméra.
    pub min_size: f32,
    pub max_elements: u32,
    /// Lissage dans le temps (0 : réagit tout de suite, 0,9 : très calme).
    pub smooth: f32,
    /// Bouche les trous à l'intérieur d'un élément.
    pub fill_holes: bool,
    /// Différence avec le fond : le fond suit lentement les changements de lumière.
    pub adapt: bool,
    /// Marge autour des éléments (fraction de la hauteur de la sortie, négatif : rétrécis).
    pub margin: f32,
    /// Douceur des bords (0..1).
    pub softness: f32,
    /// Coins de l'image projetée vus par la caméra (fractions de son image) : haut-gauche,
    /// haut-droit, bas-droit, bas-gauche.
    pub corners: [[f32; 2]; 4],
    /// Le calage a été fait (sinon : toute l'image de la caméra = toute la sortie).
    pub calibrated: bool,
    /// Sortie projetée pendant le calage et la mémorisation du fond.
    pub output: usize,
    /// Éteindre la sortie pendant la mémorisation du fond.
    pub learn_dark: bool,
    pub style: Style,
    /// Épaisseur du contour (fraction de la hauteur de la sortie).
    pub outline: f32,
    /// Intérieur pour « Plein + contour » (0..1).
    pub fill_level: f32,
    /// Couleurs et animation (chenillard, vague… comme un groupe de calques).
    pub fx: GroupEffect,
    pub show: Show,
}

pub const FULL_FRAME: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

impl Default for CamSetup {
    fn default() -> Self {
        Self {
            source: CamSource::None,
            detect: Detect::Background,
            sensitivity: 0.5,
            min_size: 0.004,
            max_elements: 12,
            smooth: 0.5,
            fill_holes: true,
            adapt: true,
            margin: -0.004,
            softness: 0.3,
            corners: FULL_FRAME,
            calibrated: false,
            output: 0,
            learn_dark: true,
            style: Style::Fill,
            outline: 0.012,
            fill_level: 0.25,
            fx: GroupEffect::default(),
            show: Show::Elements,
        }
    }
}

// ------------------------------------------------------------------ homographie

/// Homographie du carré unité vers un quadrilatère : [a, b, c, d, e, f, g, h] avec
/// x = (a·u + b·v + c) / (g·u + h·v + 1), y = (d·u + e·v + f) / (g·u + h·v + 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Homography([f64; 8]);

impl Homography {
    /// Coins : (0,0), (1,0), (1,1), (0,1) vont sur q[0], q[1], q[2], q[3].
    pub fn square_to_quad(q: [[f32; 2]; 4]) -> Self {
        let p = q.map(|c| [f64::from(c[0]), f64::from(c[1])]);
        let (dx1, dx2, dx3) = (p[1][0] - p[2][0], p[3][0] - p[2][0], p[0][0] - p[1][0] + p[2][0] - p[3][0]);
        let (dy1, dy2, dy3) = (p[1][1] - p[2][1], p[3][1] - p[2][1], p[0][1] - p[1][1] + p[2][1] - p[3][1]);
        let den = dx1 * dy2 - dx2 * dy1;
        let (g, h) = if den.abs() < 1e-12 || (dx3.abs() < 1e-12 && dy3.abs() < 1e-12) {
            (0.0, 0.0)
        } else {
            ((dx3 * dy2 - dx2 * dy3) / den, (dx1 * dy3 - dx3 * dy1) / den)
        };
        Self([
            p[1][0] - p[0][0] + g * p[1][0],
            p[3][0] - p[0][0] + h * p[3][0],
            p[0][0],
            p[1][1] - p[0][1] + g * p[1][1],
            p[3][1] - p[0][1] + h * p[3][1],
            p[0][1],
            g,
            h,
        ])
    }

    pub fn apply(&self, u: f64, v: f64) -> [f64; 2] {
        let [a, b, c, d, e, f, g, h] = self.0;
        let w = g * u + h * v + 1.0;
        let w = if w.abs() < 1e-9 { 1e-9 } else { w };
        [(a * u + b * v + c) / w, (d * u + e * v + f) / w]
    }

    /// Homographie inverse (quadrilatère vers carré unité), None si dégénérée.
    pub fn inverse(&self) -> Option<Inverse> {
        let [a, b, c, d, e, f, g, h] = self.0;
        let m = [[a, b, c], [d, e, f], [g, h, 1.0]];
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        if det.abs() < 1e-12 {
            return None;
        }
        let inv = |r: usize, c: usize| {
            let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
            let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
            // Cofacteur transposé.
            (m[c1][r1] * m[c2][r2] - m[c1][r2] * m[c2][r1]) / det
        };
        Some(Inverse([[inv(0, 0), inv(0, 1), inv(0, 2)], [inv(1, 0), inv(1, 1), inv(1, 2)], [inv(2, 0), inv(2, 1), inv(2, 2)]]))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Inverse([[f64; 3]; 3]);

impl Inverse {
    pub fn apply(&self, x: f64, y: f64) -> [f64; 2] {
        let m = &self.0;
        let w = m[2][0] * x + m[2][1] * y + m[2][2];
        let w = if w.abs() < 1e-12 { 1e-12 } else { w };
        [(m[0][0] * x + m[0][1] * y + m[0][2]) / w, (m[1][0] * x + m[1][1] * y + m[1][2]) / w]
    }
}

// ------------------------------------------------------------------ calage

/// Moyenne de plusieurs images de la caméra (RGB, 0..255), pour le calage.
#[derive(Default)]
pub struct Average {
    pub sum: Vec<f32>,
    pub size: (usize, usize),
    pub count: usize,
    pub last_id: u64,
}

impl Average {
    /// Ajoute l'image si elle est nouvelle (et de la même taille que les précédentes).
    pub fn add(&mut self, f: &Frame) {
        if f.id == self.last_id {
            return;
        }
        let size = (f.width as usize, f.height as usize);
        if self.count == 0 || self.size != size {
            self.sum = vec![0.0; size.0 * size.1 * 3];
            self.size = size;
            self.count = 0;
        }
        for (k, px) in f.data.chunks_exact(4).enumerate() {
            for c in 0..3 {
                self.sum[k * 3 + c] += f32::from(px[c]);
            }
        }
        self.count += 1;
        self.last_id = f.id;
    }

    fn luma(&self) -> Vec<f32> {
        let n = self.count.max(1) as f32;
        self.sum.chunks_exact(3).map(|p| (0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2]) / n).collect()
    }
}

/// Coins de l'image projetée (fractions de l'image de la caméra), d'après une image prise
/// sortie noire et une prise sortie blanche : la zone qui s'est éclairée.
pub fn find_projection(black: &Average, white: &Average) -> Option<[[f32; 2]; 4]> {
    if black.size != white.size || black.count == 0 || white.count == 0 {
        return None;
    }
    let (w, h) = white.size;
    let (lb, lw) = (black.luma(), white.luma());
    let diff: Vec<f32> = lb.iter().zip(&lw).map(|(b, w)| (w - b).max(0.0)).collect();
    let max = diff.iter().copied().fold(0.0f32, f32::max);
    // Moins de 12 niveaux d'écart : le projecteur n'éclaire pas ce que voit la caméra.
    if max < 12.0 {
        return None;
    }
    let threshold = crate::cutout::otsu(&diff).max(max * 0.15);
    let lit: Vec<bool> = diff.iter().map(|&d| d > threshold).collect();
    let (pixels, _) = crate::cutout::regions(&lit, w, h, true).into_iter().max_by_key(|r| r.0.len())?;
    if pixels.len() < w * h / 100 {
        return None;
    }
    let mut pts: Vec<[i64; 2]> = Vec::with_capacity(pixels.len() / 4);
    let mut rows: std::collections::BTreeMap<usize, (usize, usize)> = Default::default();
    for &i in &pixels {
        let e = rows.entry(i / w).or_insert((i % w, i % w));
        e.0 = e.0.min(i % w);
        e.1 = e.1.max(i % w);
    }
    for (&y, &(x0, x1)) in &rows {
        for (x, yy) in [(x0, y), (x1 + 1, y), (x0, y + 1), (x1 + 1, y + 1)] {
            pts.push([x as i64, yy as i64]);
        }
    }
    let hull = crate::cutout::convex_hull(pts);
    if hull.len() < 4 {
        return None;
    }
    let quad = crate::cutout::largest_quad(&hull);
    let q = crate::cutout::order_corners(quad.map(|p| [p[0] as f32, p[1] as f32]));
    Some(q.map(|p| [p[0] / w as f32, p[1] / h as f32]))
}

// ------------------------------------------------------------------ résultat

/// Un élément détecté.
#[derive(Clone, Debug)]
pub struct Element {
    /// Identifiant stable (tant qu'on le suit) : il donne la couleur.
    pub id: u64,
    /// Centre dans la sortie (0..1).
    pub center: [f32; 2],
}

/// Carte des éléments aux proportions de la sortie.
pub struct Detection {
    pub w: usize,
    pub h: usize,
    /// 0 : rien ; k : `elements[k - 1]`.
    pub labels: Vec<u8>,
    /// Couverture (bords adoucis).
    pub alpha: Vec<u8>,
    /// Bande du contour.
    pub edge: Vec<bool>,
    pub elements: Vec<Element>,
    /// Aperçu pour l'interface : les éléments sur l'image de la caméra (RGBA, image de travail).
    pub overlay: (usize, usize, Vec<u8>),
    /// Identifiant de l'image de la caméra analysée.
    pub frame_id: u64,
}

/// Couleur et niveau de chaque élément (dans l'ordre de `Detection::elements`).
pub type Lights = Vec<([f32; 3], f32)>;

/// Teinte propre à un élément (0..1), bien répartie d'un identifiant au suivant.
pub fn element_hue(id: u64) -> f32 {
    ((id as f64 * 0.618_033_988_75).fract()) as f32
}

/// Lumière de chaque élément à cet instant : animation de groupe parcourue de gauche à droite
/// (ou de droite à gauche), couleur propre à chaque élément.
pub fn lights(det: &Detection, fx: &GroupEffect, phase: f64, sound: f32) -> Lights {
    let n = det.elements.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| det.elements[a].center[0].total_cmp(&det.elements[b].center[0]));
    let mut rank = vec![0usize; n];
    for (r, &i) in order.iter().enumerate() {
        rank[i] = if fx.upward { n - 1 - r } else { r };
    }
    det.elements
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let light = fx.light(rank[i], n, phase, sound);
            let shift = if fx.kind == crate::group_fx::GroupFx::ColorCycle { phase as f32 / n.max(1) as f32 } else { 0.0 };
            let level = fx.dim + (1.0 - fx.dim) * light.level;
            (fx.palette.color(element_hue(e.id) + shift), level)
        })
        .collect()
}

/// Colore la carte : image RGBA à alpha prémultiplié, à la taille de la carte.
pub fn colorize(det: &Detection, style: Style, fill_level: f32, lights: &[([f32; 3], f32)], out: &mut Vec<u8>) {
    out.clear();
    out.resize(det.w * det.h * 4, 0);
    for (i, px) in out.chunks_exact_mut(4).enumerate() {
        let l = det.labels[i] as usize;
        if l == 0 || l > lights.len() {
            continue;
        }
        let (c, level) = lights[l - 1];
        let part = match style {
            Style::Fill => 1.0,
            Style::Outline => f32::from(u8::from(det.edge[i])),
            Style::Both => {
                if det.edge[i] {
                    1.0
                } else {
                    fill_level
                }
            }
        };
        let a = f32::from(det.alpha[i]) / 255.0 * part * level.clamp(0.0, 1.0);
        if a <= 0.0 {
            continue;
        }
        px[0] = (c[0] * a * 255.0) as u8;
        px[1] = (c[1] * a * 255.0) as u8;
        px[2] = (c[2] * a * 255.0) as u8;
        px[3] = (a * 255.0) as u8;
    }
}

// ------------------------------------------------------------------ détection

/// Ce que l'app donne au fil de la détection.
#[derive(Clone)]
pub struct Params {
    pub setup: CamSetup,
    /// Proportions de la sortie (largeur / hauteur).
    pub aspect: f32,
}

struct Shared {
    stop: AtomicBool,
    input: Mutex<Option<FrameSlot>>,
    params: Mutex<Params>,
    /// Mémorisation du fond demandée : images restant à moyenner.
    learn: Mutex<usize>,
    has_background: AtomicBool,
    result: Mutex<Option<Arc<Detection>>>,
    serial: AtomicU64,
    error: Mutex<Option<String>>,
    /// Durée de la dernière analyse (ms).
    cost_ms: AtomicU64,
    repaint: Box<dyn Fn() + Send + Sync>,
}

/// Fil de détection (arrêté quand on le lâche).
pub struct Tracker {
    shared: Arc<Shared>,
}

impl Tracker {
    pub fn start(params: Params, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            input: Mutex::new(None),
            params: Mutex::new(params),
            learn: Mutex::new(0),
            has_background: AtomicBool::new(false),
            result: Mutex::new(None),
            serial: AtomicU64::new(0),
            error: Mutex::new(None),
            cost_ms: AtomicU64::new(0),
            repaint: Box::new(repaint),
        });
        {
            let shared = shared.clone();
            let _ = std::thread::Builder::new().name("camera-detection".into()).spawn(move || run(&shared));
        }
        Self { shared }
    }

    pub fn set_input(&self, slot: Option<FrameSlot>) {
        *self.shared.input.lock().unwrap() = slot;
    }

    pub fn set_params(&self, params: Params) {
        *self.shared.params.lock().unwrap() = params;
    }

    /// Mémorise le fond sur les prochaines images.
    pub fn learn_background(&self) {
        *self.shared.learn.lock().unwrap() = LEARN_FRAMES;
    }

    pub fn learning(&self) -> bool {
        *self.shared.learn.lock().unwrap() > 0
    }

    pub fn has_background(&self) -> bool {
        self.shared.has_background.load(Ordering::Relaxed)
    }

    /// Dernier résultat et son numéro (change à chaque analyse).
    pub fn result(&self) -> (u64, Option<Arc<Detection>>) {
        (self.shared.serial.load(Ordering::Relaxed), self.shared.result.lock().unwrap().clone())
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }

    pub fn cost_ms(&self) -> u64 {
        self.shared.cost_ms.load(Ordering::Relaxed)
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn run(shared: &Shared) {
    let mut state = State::default();
    let mut last_id = 0u64;
    while !shared.stop.load(Ordering::Relaxed) {
        let slot = shared.input.lock().unwrap().clone();
        // Copie de l'image la plus récente, si elle est nouvelle.
        let frame = slot.and_then(|s| {
            let g = s.lock().unwrap();
            g.as_ref().filter(|f| f.id != last_id).map(|f| Frame { data: f.data.clone(), width: f.width, height: f.height, id: f.id })
        });
        let Some(frame) = frame else {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        };
        last_id = frame.id;
        let params = shared.params.lock().unwrap().clone();
        let started = std::time::Instant::now();
        let work = Work::from_frame(&frame);
        {
            let mut learn = shared.learn.lock().unwrap();
            if *learn > 0 {
                state.learn(&work, *learn == LEARN_FRAMES);
                *learn -= 1;
                if *learn == 0 {
                    state.finish_learning();
                    shared.has_background.store(true, Ordering::Relaxed);
                }
            }
        }
        match state.process(&work, &params, frame.id) {
            Ok(det) => {
                *shared.result.lock().unwrap() = Some(Arc::new(det));
                *shared.error.lock().unwrap() = None;
            }
            Err(e) => *shared.error.lock().unwrap() = Some(e),
        }
        shared.cost_ms.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
        shared.serial.fetch_add(1, Ordering::Relaxed);
        (shared.repaint)();
    }
}

/// Image de travail (réduite), RGB 0..255.
struct Work {
    w: usize,
    h: usize,
    rgb: Vec<[f32; 3]>,
}

impl Work {
    fn from_frame(f: &Frame) -> Self {
        let (fw, fh) = (f.width as usize, f.height as usize);
        let step = fw.div_ceil(WORK_W).max(1);
        let (w, h) = ((fw / step).max(1), (fh / step).max(1));
        let mut rgb = vec![[0.0f32; 3]; w * h];
        let n = (step * step) as f32;
        for y in 0..h {
            for x in 0..w {
                let mut s = [0.0f32; 3];
                for dy in 0..step {
                    let row = (y * step + dy).min(fh - 1) * fw;
                    for dx in 0..step {
                        let k = (row + (x * step + dx).min(fw - 1)) * 4;
                        s[0] += f32::from(f.data[k]);
                        s[1] += f32::from(f.data[k + 1]);
                        s[2] += f32::from(f.data[k + 2]);
                    }
                }
                rgb[y * w + x] = s.map(|v| v / n);
            }
        }
        Self { w, h, rgb }
    }
}

struct Track {
    id: u64,
    center: [f32; 2],
    missing: u32,
}

/// Table : pour chaque point de la carte, sa position dans l'image de travail (ou rien).
struct Lut {
    key: ([[f32; 2]; 4], usize, usize, usize, usize),
    pos: Vec<Option<[f32; 2]>>,
    /// Point de l'image de travail dans l'image projetée.
    inside: Vec<bool>,
}

#[derive(Default)]
struct State {
    background: Option<Vec<[f32; 3]>>,
    learn_sum: Vec<[f32; 3]>,
    learn_n: usize,
    /// Probabilité « élément », lissée dans le temps.
    acc: Vec<f32>,
    tracks: Vec<Track>,
    next_id: u64,
    lut: Option<Lut>,
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn luma(c: [f32; 3]) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

impl State {
    fn learn(&mut self, work: &Work, first: bool) {
        if first || self.learn_sum.len() != work.rgb.len() {
            self.learn_sum = vec![[0.0; 3]; work.rgb.len()];
            self.learn_n = 0;
        }
        for (s, p) in self.learn_sum.iter_mut().zip(&work.rgb) {
            for c in 0..3 {
                s[c] += p[c];
            }
        }
        self.learn_n += 1;
    }

    fn finish_learning(&mut self) {
        let n = self.learn_n.max(1) as f32;
        self.background = Some(self.learn_sum.iter().map(|s| s.map(|v| v / n)).collect());
        self.acc.clear();
        self.tracks.clear();
    }

    /// Probabilité « élément » de chaque pixel de l'image de travail.
    fn probability(&mut self, work: &Work, s: &CamSetup) -> Result<Vec<f32>, String> {
        let sens = s.sensitivity.clamp(0.0, 1.0);
        Ok(match s.detect {
            Detect::Background => {
                let Some(bg) = self.background.as_ref().filter(|b| b.len() == work.rgb.len()) else {
                    return Ok(vec![0.0; work.rgb.len()]);
                };
                // Écart de couleur (0..1), un peu flouté contre le bruit de la caméra.
                let raw: Vec<f32> = work
                    .rgb
                    .iter()
                    .zip(bg)
                    .map(|(p, b)| {
                        let d = [p[0] - b[0], p[1] - b[1], p[2] - b[2]];
                        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / 441.0
                    })
                    .collect();
                let d = blur3(&raw, work.w, work.h);
                let t = 0.30 + (0.035 - 0.30) * sens;
                d.iter().map(|&v| smoothstep(t * 0.6, t * 1.4, v)).collect()
            }
            Detect::Light | Detect::Dark => {
                let lum: Vec<f32> = work.rgb.iter().map(|&c| luma(c)).collect();
                let lum = blur3(&lum, work.w, work.h);
                let t = crate::cutout::otsu(&lum);
                let shift = (0.5 - sens) * 80.0;
                if s.detect == Detect::Light {
                    let t = t + shift;
                    lum.iter().map(|&v| smoothstep(t - 10.0, t + 10.0, v)).collect()
                } else {
                    let t = t - shift;
                    lum.iter().map(|&v| 1.0 - smoothstep(t - 10.0, t + 10.0, v)).collect()
                }
            }
            Detect::Subject => {
                let rgb8: Vec<[u8; 3]> = work.rgb.iter().map(|c| c.map(|v| v.clamp(0.0, 255.0) as u8)).collect();
                let sal = crate::cutout::saliency(&rgb8, work.w, work.h, [0, 0, work.w, work.h]).map_err(|e| format!("{e:#}"))?;
                let t = 0.8 + (0.2 - 0.8) * sens;
                sal.iter().map(|&v| smoothstep(t - 0.12, t + 0.12, v)).collect()
            }
        })
    }

    fn lut(&mut self, corners: [[f32; 2]; 4], cw: usize, ch: usize, mw: usize, mh: usize) -> &Lut {
        let key = (corners, cw, ch, mw, mh);
        if self.lut.as_ref().is_none_or(|l| l.key != key) {
            let hmg = Homography::square_to_quad(corners);
            let mut pos = Vec::with_capacity(mw * mh);
            for y in 0..mh {
                for x in 0..mw {
                    let [cx, cy] = hmg.apply((x as f64 + 0.5) / mw as f64, (y as f64 + 0.5) / mh as f64);
                    let (px, py) = (cx * cw as f64 - 0.5, cy * ch as f64 - 0.5);
                    pos.push((px >= -0.5 && py >= -0.5 && px <= cw as f64 - 0.5 && py <= ch as f64 - 0.5).then_some([px as f32, py as f32]));
                }
            }
            let inside = match hmg.inverse() {
                Some(inv) => (0..cw * ch)
                    .map(|i| {
                        let [u, v] = inv.apply(((i % cw) as f64 + 0.5) / cw as f64, ((i / cw) as f64 + 0.5) / ch as f64);
                        (-0.01..=1.01).contains(&u) && (-0.01..=1.01).contains(&v)
                    })
                    .collect(),
                None => vec![true; cw * ch],
            };
            self.lut = Some(Lut { key, pos, inside });
        }
        self.lut.as_ref().unwrap()
    }

    fn process(&mut self, work: &Work, params: &Params, frame_id: u64) -> Result<Detection, String> {
        let s = &params.setup;
        let (cw, ch) = (work.w, work.h);
        let mut prob = self.probability(work, s)?;
        let corners = if s.calibrated { s.corners } else { FULL_FRAME };
        let mw = MAP_W;
        let mh = ((MAP_W as f32 / params.aspect.clamp(0.2, 5.0)).round() as usize).clamp(16, MAP_W * 5);
        // Hors de l'image projetée : rien à colorer, rien à détecter.
        {
            let lut = self.lut(corners, cw, ch, mw, mh);
            for (p, &ok) in prob.iter_mut().zip(&lut.inside) {
                if !ok {
                    *p = 0.0;
                }
            }
        }
        // Lissage dans le temps.
        let keep = s.smooth.clamp(0.0, 0.95);
        if self.acc.len() != prob.len() {
            self.acc = prob.clone();
        } else {
            for (a, p) in self.acc.iter_mut().zip(&prob) {
                *a = *a * keep + p * (1.0 - keep);
            }
        }
        // Nettoyage : petits points retirés (ouverture), trous bouchés.
        let mut bin: Vec<bool> = self.acc.iter().map(|&a| a > 0.5).collect();
        bin = dilate_bool(&erode_bool(&bin, cw, ch, 1), cw, ch, 1);
        if s.fill_holes {
            crate::cutout::fill_holes(&mut bin, cw, ch, None);
        }
        // Le fond suit lentement la lumière, là où il n'y a rien.
        if s.adapt && s.detect == Detect::Background {
            if let Some(bg) = self.background.as_mut().filter(|b| b.len() == work.rgb.len()) {
                let dil = dilate_bool(&bin, cw, ch, 2);
                for ((b, p), &busy) in bg.iter_mut().zip(&work.rgb).zip(&dil) {
                    if !busy {
                        for c in 0..3 {
                            b[c] += (p[c] - b[c]) * 0.01;
                        }
                    }
                }
            }
        }
        // Éléments : régions assez grandes, les plus grandes d'abord.
        let min_px = ((s.min_size.clamp(0.0, 0.5) * (cw * ch) as f32) as usize).max(4);
        let mut comps: Vec<Vec<usize>> = crate::cutout::regions(&bin, cw, ch, true)
            .into_iter()
            .map(|r| r.0)
            .filter(|p| p.len() >= min_px)
            .collect();
        comps.sort_by_key(|p| std::cmp::Reverse(p.len()));
        comps.truncate(s.max_elements.clamp(1, MAX_ELEMENTS) as usize);

        // Suivi : chaque région reprend l'élément le plus proche de l'image précédente.
        let centers: Vec<[f32; 2]> = comps
            .iter()
            .map(|p| {
                let (mut sx, mut sy) = (0.0f64, 0.0f64);
                for &i in p {
                    sx += (i % cw) as f64;
                    sy += (i / cw) as f64;
                }
                let n = p.len().max(1) as f64;
                [(sx / n) as f32, (sy / n) as f32]
            })
            .collect();
        let reach = 0.25 * cw.max(ch) as f32;
        let mut taken = vec![false; self.tracks.len()];
        let mut ids = Vec::with_capacity(comps.len());
        for (k, c) in centers.iter().enumerate() {
            let size = (comps[k].len() as f32).sqrt();
            let best = self
                .tracks
                .iter()
                .enumerate()
                .filter(|(t, _)| !taken[*t])
                .map(|(t, tr)| (t, (tr.center[0] - c[0]).hypot(tr.center[1] - c[1])))
                .filter(|&(_, d)| d <= reach.max(size))
                .min_by(|a, b| a.1.total_cmp(&b.1));
            match best {
                Some((t, _)) => {
                    taken[t] = true;
                    self.tracks[t].center = *c;
                    self.tracks[t].missing = 0;
                    ids.push(self.tracks[t].id);
                }
                None => {
                    self.next_id += 1;
                    ids.push(self.next_id);
                    self.tracks.push(Track { id: self.next_id, center: *c, missing: 0 });
                    taken.push(true);
                }
            }
        }
        for (t, tr) in self.tracks.iter_mut().enumerate() {
            if !taken[t] {
                tr.missing += 1;
            }
        }
        self.tracks.retain(|t| t.missing <= HOLD_FRAMES);

        // Étiquettes dans l'image de travail, et champ continu cohérent avec elles (bords doux).
        let mut label_cam = vec![0u8; cw * ch];
        for (k, p) in comps.iter().enumerate() {
            for &i in p {
                label_cam[i] = (k + 1) as u8;
            }
        }
        let field: Vec<f32> =
            self.acc.iter().zip(&label_cam).map(|(&a, &l)| if l > 0 { a.max(0.56) } else { a.min(0.44) }).collect();

        // Aperçu pour l'interface.
        let mut overlay = vec![0u8; cw * ch * 4];
        for (i, &l) in label_cam.iter().enumerate() {
            if l > 0 {
                let c = s.fx.palette.color(element_hue(ids[l as usize - 1]));
                let c = if s.fx.palette == crate::group_fx::GroupPalette::White {
                    crate::group_fx::GroupPalette::Rainbow.color(element_hue(ids[l as usize - 1]))
                } else {
                    c
                };
                overlay[i * 4] = (c[0] * 255.0) as u8;
                overlay[i * 4 + 1] = (c[1] * 255.0) as u8;
                overlay[i * 4 + 2] = (c[2] * 255.0) as u8;
                overlay[i * 4 + 3] = 150;
            }
        }

        // Carte aux proportions de la sortie.
        let soft = 0.02 + 0.2 * s.softness.clamp(0.0, 1.0);
        let lut = self.lut(corners, cw, ch, mw, mh);
        let mut labels = vec![0u8; mw * mh];
        let mut alpha = vec![0u8; mw * mh];
        for (o, pos) in lut.pos.iter().enumerate() {
            let Some([px, py]) = *pos else { continue };
            let (x, y) = (px.clamp(0.0, (cw - 1) as f32), py.clamp(0.0, (ch - 1) as f32));
            let (x0, y0) = (x.floor() as usize, y.floor() as usize);
            let (x1, y1) = ((x0 + 1).min(cw - 1), (y0 + 1).min(ch - 1));
            let (tx, ty) = (x - x0 as f32, y - y0 as f32);
            let at = |xx: usize, yy: usize| field[yy * cw + xx];
            let f = (at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx) * (1.0 - ty) + (at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx) * ty;
            let a = smoothstep(0.5 - soft, 0.5 + soft, f);
            if a <= 0.0 {
                continue;
            }
            // Étiquette : le plus proche, sinon un voisin (bord adouci à l'extérieur).
            let near = label_cam[(y.round() as usize).min(ch - 1) * cw + (x.round() as usize).min(cw - 1)];
            let l = if near > 0 {
                near
            } else {
                [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].iter().map(|&(xx, yy)| label_cam[yy * cw + xx]).find(|&l| l > 0).unwrap_or(0)
            };
            if l > 0 {
                labels[o] = l;
                alpha[o] = (a * 255.0) as u8;
            }
        }
        // Marge : éléments rétrécis ou élargis (en pixels de la carte).
        let r = (s.margin.abs() * mh as f32).round() as usize;
        if r > 0 {
            if s.margin < 0.0 {
                let kept = erode_labels(&labels, mw, mh, r);
                for i in 0..labels.len() {
                    if kept[i] == 0 {
                        labels[i] = 0;
                        alpha[i] = 0;
                    }
                }
            } else {
                let grown = dilate_labels(&labels, mw, mh, r);
                for i in 0..labels.len() {
                    if labels[i] == 0 && grown[i] > 0 {
                        alpha[i] = 255;
                    }
                }
                labels = grown;
            }
            // Bords redevenus nets : un léger flou les adoucit.
            let a: Vec<f32> = alpha.iter().map(|&v| f32::from(v)).collect();
            alpha = blur3(&a, mw, mh).iter().zip(&labels).map(|(&v, &l)| if l > 0 { v as u8 } else { 0 }).collect();
        }
        // Contour : ce qui n'est pas à l'intérieur de l'élément rétréci de l'épaisseur voulue.
        let er = ((s.outline.clamp(0.0, 0.2) * mh as f32).round() as usize).max(1);
        let inner = erode_labels(&labels, mw, mh, er);
        let edge: Vec<bool> = labels.iter().zip(&inner).map(|(&l, &k)| l > 0 && k == 0).collect();

        // Éléments : centre et surface dans la carte.
        let mut sums = vec![(0.0f64, 0.0f64, 0usize); comps.len()];
        for (i, &l) in labels.iter().enumerate() {
            if l > 0 {
                let e = &mut sums[l as usize - 1];
                e.0 += (i % mw) as f64;
                e.1 += (i / mw) as f64;
                e.2 += 1;
            }
        }
        let elements = ids
            .iter()
            .zip(&sums)
            .zip(&centers)
            .map(|((&id, &(sx, sy, n)), c)| {
                let center = if n > 0 {
                    [(sx / n as f64 + 0.5) as f32 / mw as f32, (sy / n as f64 + 0.5) as f32 / mh as f32]
                } else {
                    // Hors de la sortie : position approchée d'après la caméra.
                    [c[0] / cw as f32, c[1] / ch as f32]
                };
                Element { id, center }
            })
            .collect();
        Ok(Detection { w: mw, h: mh, labels, alpha, edge, elements, overlay: (cw, ch, overlay), frame_id })
    }
}

// ------------------------------------------------------------------ morphologie

fn blur3(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut tmp = vec![0.0f32; v.len()];
    for y in 0..h {
        for x in 0..w {
            let (a, b) = (x.saturating_sub(1), (x + 1).min(w - 1));
            tmp[y * w + x] = (v[y * w + a] + v[y * w + x] + v[y * w + b]) / 3.0;
        }
    }
    let mut out = vec![0.0f32; v.len()];
    for y in 0..h {
        let (a, b) = (y.saturating_sub(1), (y + 1).min(h - 1));
        for x in 0..w {
            out[y * w + x] = (tmp[a * w + x] + tmp[y * w + x] + tmp[b * w + x]) / 3.0;
        }
    }
    out
}

fn erode_bool(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let l: Vec<u8> = m.iter().map(|&b| u8::from(b)).collect();
    erode_labels(&l, w, h, r).iter().map(|&v| v > 0).collect()
}

fn dilate_bool(m: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let l: Vec<u8> = m.iter().map(|&b| u8::from(b)).collect();
    dilate_labels(&l, w, h, r).iter().map(|&v| v > 0).collect()
}

/// Érosion carrée de rayon `r` : un pixel garde son étiquette si tout son voisinage a la même
/// (le bord de l'image ne compte pas comme une différence).
fn erode_labels(l: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    // Longueurs des suites identiques à gauche et à droite, puis en haut et en bas.
    let mut ok_h = vec![false; l.len()];
    let mut run = vec![0usize; w];
    for y in 0..h {
        let row = &l[y * w..(y + 1) * w];
        for x in 0..w {
            run[x] = if x > 0 && row[x - 1] == row[x] { run[x - 1] + 1 } else { 0 };
        }
        let mut right = 0usize;
        for x in (0..w).rev() {
            right = if x + 1 < w && row[x + 1] == row[x] { right + 1 } else { 0 };
            let left_ok = run[x] >= r || run[x] == x;
            let right_ok = right >= r || right == w - 1 - x;
            ok_h[y * w + x] = row[x] > 0 && left_ok && right_ok;
        }
    }
    let mut out = vec![0u8; l.len()];
    let mut up = vec![0usize; h];
    for x in 0..w {
        let same = |y0: usize, y1: usize| ok_h[y0 * w + x] && ok_h[y1 * w + x] && l[y0 * w + x] == l[y1 * w + x];
        for y in 0..h {
            up[y] = if y > 0 && same(y - 1, y) { up[y - 1] + 1 } else { 0 };
        }
        let mut down = 0usize;
        for y in (0..h).rev() {
            down = if y + 1 < h && same(y + 1, y) { down + 1 } else { 0 };
            let i = y * w + x;
            if ok_h[i] && (up[y] >= r || up[y] == y) && (down >= r || down == h - 1 - y) {
                out[i] = l[i];
            }
        }
    }
    out
}

/// Dilatation carrée de rayon `r` : un pixel vide prend l'étiquette d'un voisin proche.
fn dilate_labels(l: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    let pass = |src: &[u8], len: usize, count: usize, at: &dyn Fn(usize, usize) -> usize| -> Vec<u8> {
        let mut out = src.to_vec();
        for line in 0..count {
            // Dernière étiquette vue (et sa distance) en avançant, puis en reculant.
            let mut last: Option<(u8, usize)> = None;
            let mut best = vec![(0u8, usize::MAX); len];
            for k in 0..len {
                let v = src[at(line, k)];
                if v > 0 {
                    last = Some((v, k));
                }
                if let Some((lv, lk)) = last {
                    best[k] = (lv, k - lk);
                }
            }
            last = None;
            for k in (0..len).rev() {
                let v = src[at(line, k)];
                if v > 0 {
                    last = Some((v, k));
                }
                if let Some((lv, lk)) = last {
                    if lk - k < best[k].1 {
                        best[k] = (lv, lk - k);
                    }
                }
                let i = at(line, k);
                if src[i] == 0 && best[k].1 <= r {
                    out[i] = best[k].0;
                }
            }
        }
        out
    };
    let horiz = pass(l, w, h, &|y, x| y * w + x);
    pass(&horiz, h, w, &|x, y| y * w + x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3], id: u64) -> Frame {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let c = f(x, y);
                data.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        Frame { data, width: w, height: h, id }
    }

    #[test]
    fn homography_round_trip() {
        let q = [[0.1, 0.2], [0.85, 0.1], [0.9, 0.95], [0.05, 0.8]];
        let h = Homography::square_to_quad(q);
        for (k, uv) in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].iter().enumerate() {
            let p = h.apply(uv[0], uv[1]);
            assert!((p[0] - f64::from(q[k][0])).abs() < 1e-6 && (p[1] - f64::from(q[k][1])).abs() < 1e-6, "coin {k}: {p:?}");
        }
        let inv = h.inverse().unwrap();
        let p = h.apply(0.3, 0.7);
        let back = inv.apply(p[0], p[1]);
        assert!((back[0] - 0.3).abs() < 1e-6 && (back[1] - 0.7).abs() < 1e-6);
    }

    #[test]
    fn morphology() {
        let (w, h) = (20, 10);
        let mut l = vec![0u8; w * h];
        for y in 2..8 {
            for x in 3..9 {
                l[y * w + x] = 1;
            }
        }
        let e = erode_labels(&l, w, h, 1);
        assert_eq!(e.iter().filter(|&&v| v > 0).count(), 4 * 4);
        let d = dilate_labels(&l, w, h, 1);
        assert_eq!(d.iter().filter(|&&v| v > 0).count(), 8 * 8);
        // Deux étiquettes voisines : chacune s'érode le long de leur frontière.
        let mut two = vec![1u8; w * h];
        for y in 0..h {
            for x in 10..w {
                two[y * w + x] = 2;
            }
        }
        let e = erode_labels(&two, w, h, 2);
        assert_eq!(e[5 * w + 8], 0);
        assert_eq!(e[5 * w + 7], 1);
        assert_eq!(e[5 * w + 12], 2);
    }

    #[test]
    fn finds_projected_area() {
        let (w, h) = (200, 150);
        let inside = |x: u32, y: u32| (40..160).contains(&x) && (30..120).contains(&y);
        let mut black = Average::default();
        black.add(&frame(w, h, |_, _| [20, 20, 25], 1));
        let mut white = Average::default();
        white.add(&frame(w, h, |x, y| if inside(x, y) { [230, 230, 220] } else { [22, 21, 25] }, 2));
        let q = find_projection(&black, &white).expect("zone éclairée");
        let want = [[0.2, 0.2], [0.8, 0.2], [0.8, 0.8], [0.2, 0.8]];
        for k in 0..4 {
            assert!((q[k][0] - want[k][0]).abs() < 0.02 && (q[k][1] - want[k][1]).abs() < 0.02, "coin {k}: {:?}", q[k]);
        }
    }

    fn params() -> Params {
        let setup = CamSetup { smooth: 0.0, margin: 0.0, ..CamSetup::default() };
        Params { setup, aspect: 16.0 / 9.0 }
    }

    #[test]
    fn background_difference_tracks_two_objects() {
        let (w, h) = (320, 180);
        let bg = |_: u32, _: u32| [60u8, 70, 80];
        let mut st = State::default();
        for k in 0..3 {
            st.learn(&Work::from_frame(&frame(w, h, bg, k)), k == 0);
        }
        st.finish_learning();
        let scene = |ax: u32| {
            move |x: u32, y: u32| {
                if (ax..ax + 50).contains(&x) && (40..120).contains(&y) {
                    [230, 200, 40]
                } else if (220..290).contains(&x) && (60..150).contains(&y) {
                    [20, 30, 200]
                } else {
                    [60, 70, 80]
                }
            }
        };
        let p = params();
        let d1 = st.process(&Work::from_frame(&frame(w, h, scene(30), 10)), &p, 10).unwrap();
        assert_eq!(d1.elements.len(), 2);
        // Le premier objet se déplace un peu : il garde son identifiant.
        let left1 = d1.elements.iter().min_by(|a, b| a.center[0].total_cmp(&b.center[0])).unwrap().id;
        let d2 = st.process(&Work::from_frame(&frame(w, h, scene(45), 11)), &p, 11).unwrap();
        assert_eq!(d2.elements.len(), 2);
        let left2 = d2.elements.iter().min_by(|a, b| a.center[0].total_cmp(&b.center[0])).unwrap();
        assert_eq!(left1, left2.id);
        // Centre de l'objet de gauche dans la sortie (toute l'image : pas de calage).
        assert!((left2.center[0] - 70.0 / 320.0).abs() < 0.03, "{:?}", left2.center);
        // Couleurs : deux teintes différentes, rien hors des objets.
        let lights = lights(&d2, &GroupEffect::default(), 0.0, 0.0);
        let mut img = Vec::new();
        colorize(&d2, Style::Fill, 0.3, &lights, &mut img);
        let px = |x: usize, y: usize| &img[(y * d2.w + x) * 4..(y * d2.w + x) * 4 + 4];
        assert_eq!(px(5, 5)[3], 0);
        let a = px((d2.w as f32 * 70.0 / 320.0) as usize, d2.h / 2);
        let b = px((d2.w as f32 * 255.0 / 320.0) as usize, (d2.h as f32 * 105.0 / 180.0) as usize);
        assert!(a[3] > 200 && b[3] > 200);
        assert_ne!(&a[..3], &b[..3]);
    }

    #[test]
    fn calibration_maps_camera_to_output() {
        // La sortie occupe le centre de l'image de la caméra ; un objet au quart gauche de la sortie.
        let (w, h) = (320, 240);
        let corners = [[0.25, 0.25], [0.75, 0.25], [0.75, 0.75], [0.25, 0.75]];
        let mut st = State::default();
        st.learn(&Work::from_frame(&frame(w, h, |_, _| [10, 10, 10], 1)), true);
        st.finish_learning();
        // Objet : x de 0,25 à 0,375 de la sortie, toute sa hauteur → caméra x 80..120, y 60..180.
        let obj = |x: u32, y: u32| if (80..120).contains(&x) && (60..180).contains(&y) { [240, 240, 240] } else { [10, 10, 10] };
        let mut p = params();
        p.setup.calibrated = true;
        p.setup.corners = corners;
        let d = st.process(&Work::from_frame(&frame(w, h, obj, 2)), &p, 2).unwrap();
        assert_eq!(d.elements.len(), 1);
        let c = d.elements[0].center;
        assert!((c[0] - 0.125).abs() < 0.03 && (c[1] - 0.5).abs() < 0.05, "{c:?}");
        // Quelque chose hors de l'image projetée est ignoré.
        let outside = |x: u32, y: u32| if x < 40 && y < 40 { [240, 240, 240] } else { [10, 10, 10] };
        let d = st.process(&Work::from_frame(&frame(w, h, outside, 3)), &p, 3).unwrap();
        assert!(d.elements.is_empty());
    }

    #[test]
    fn negative_margin_kills_projected_ghosts() {
        // Une tache qui n'existe que par la lumière projetée sur le fond rétrécit à chaque image.
        let (w, h) = (320, 180);
        let mut st = State::default();
        st.learn(&Work::from_frame(&frame(w, h, |_, _| [40, 40, 40], 1)), true);
        st.finish_learning();
        let mut p = params();
        p.setup.margin = -0.03;
        p.setup.adapt = false;
        let mut lit: Option<Arc<Detection>> = None;
        let mut sizes = Vec::new();
        for k in 0..40 {
            // Image vue : le fond, éclairé là où la carte précédente colorait (k = 0 : tache initiale).
            let d = lit.clone();
            let f = frame(
                w,
                h,
                move |x, y| {
                    let on = match &d {
                        None => (100..200).contains(&x) && (50..130).contains(&y),
                        Some(d) => {
                            let (mx, my) = ((x as usize * d.w) / w as usize, (y as usize * d.h) / h as usize);
                            d.labels[my * d.w + mx] > 0
                        }
                    };
                    if on { [200, 60, 60] } else { [40, 40, 40] }
                },
                k + 2,
            );
            let det = st.process(&Work::from_frame(&f), &p, k + 2).unwrap();
            sizes.push(det.labels.iter().filter(|&&l| l > 0).count());
            lit = Some(Arc::new(det));
        }
        assert!(sizes[0] > 0);
        assert_eq!(*sizes.last().unwrap(), 0, "{sizes:?}");
    }

    /// Essai avec une vraie caméra : `OZ_TEST_CAMERA="MacBook Pro Camera" cargo test -- --ignored real_camera`.
    #[test]
    #[ignore]
    fn real_camera() {
        let Ok(name) = std::env::var("OZ_TEST_CAMERA") else { return };
        let cap = crate::camera::Capture::start(&name, || {});
        let (_, slot) = cap.source();
        let t0 = std::time::Instant::now();
        let mut ids = std::collections::HashSet::new();
        let mut size = (0, 0);
        while t0.elapsed() < Duration::from_secs(12) {
            if let Some(f) = slot.lock().unwrap().as_ref() {
                ids.insert(f.id);
                size = (f.width, f.height);
                if ids.len() == 1 {
                    eprintln!("première image après {:?}", t0.elapsed());
                }
            }
            if ids.len() >= 60 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("état {:?}, {} images, taille {size:?}, en {:?}", cap.status(), ids.len(), t0.elapsed());
        assert!(ids.len() > 10, "{:?}", cap.status());
        // Détection branchée sur la caméra.
        let tracker = Tracker::start(Params { setup: CamSetup::default(), aspect: 16.0 / 9.0 }, || {});
        tracker.set_input(Some(slot.clone()));
        tracker.learn_background();
        let t1 = std::time::Instant::now();
        while tracker.learning() && t1.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(500));
        let (serial, det) = tracker.result();
        let det = det.expect("détection");
        eprintln!("fond : {}, analyses : {serial}, {} ms, {} éléments", tracker.has_background(), tracker.cost_ms(), det.elements.len());
        assert!(tracker.has_background());
    }
}

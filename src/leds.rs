//! LEDs pilotées par des contrôleurs WLED (ESP32) ou PixLite (Advatek).
//!
//! On modélise l'installation en 3D (colonnes, bandes, anneaux, matrices, spirales posés dans
//! la salle), on la teste dans le simulateur, puis on envoie les couleurs aux WLED en DDP
//! (UDP, port 4048). Les LEDs reprennent l'image de la sortie : chaque LED, vue de face, de
//! dessus ou de côté, prend la couleur du point de l'image où elle tombe. Des mires de test
//! (couleur unie, chenillard, balayage, identification) servent à vérifier le câblage.
//!
//! La répartition des LEDs suit WLED : pour chaque contrôleur, sortie par sortie, les
//! éléments branchés sur une même sortie se suivent dans l'ordre de la liste.
//! « Envoyer la configuration » écrit ces sorties dans WLED (pins, longueurs, ordre des
//! couleurs), redémarre le contrôleur et crée un segment par élément.
//!
//! Un PixLite reçoit les mêmes couleurs en Art-Net ou en sACN (E1.31) : les LEDs se suivent
//! à partir d'un premier univers, 170 LEDs par univers. Il ne se configure pas d'ici : on
//! reporte dans son interface l'univers et le canal de départ de chaque sortie, affichés
//! dans l'onglet Contrôleurs.

use std::collections::HashMap;
use std::io::{Read, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

pub use crate::palettes::Palette;
use serde_json::{Value, json};

/// Port DDP de WLED.
pub const DDP_PORT: u16 = 4048;
/// Données RGB par paquet DDP (480 LEDs).
const DDP_CHUNK: usize = 1440;
/// LEDs par élément au plus.
pub const MAX_COUNT: u32 = 2000;
/// Ordres des couleurs, dans l'ordre des codes WLED (0 = GRB…).
pub const ORDERS: [&str; 6] = ["GRB", "RGB", "BRG", "RBG", "BGR", "GBR"];

/// Modèles de contrôleurs proposés : nom, pins des sorties (None : à lire sur le contrôleur).
pub const MODELS: [(&str, &[Option<u8>]); 5] = [
    (
        "ESP32 DevKitC (8 sorties)",
        &[Some(16), Some(17), Some(18), Some(19), Some(21), Some(22), Some(23), Some(27)],
    ),
    ("ESP32 (1 sortie, pin 16)", &[Some(16)]),
    ("Gledopto 4 sorties", &[None, None, None, None]),
    ("Gledopto 6 sorties", &[None, None, None, None, None, None]),
    // GL-C-619WL : sorties IO16, IO14, IO13, IO12, IO4, IO2, dans l'ordre du bornier.
    ("Gledopto Elite 6D-EXMU (6 sorties)", &[Some(16), Some(14), Some(13), Some(12), Some(4), Some(2)]),
];

/// Modèles de PixLite proposés : nom, nombre de sorties.
pub const PIXLITE_MODELS: [(&str, usize); 4] =
    [("PixLite 4 sorties", 4), ("PixLite 8 sorties", 8), ("PixLite 16 sorties", 16), ("PixLite 32 sorties", 32)];
/// LEDs RGB par univers (510 canaux : une LED n'est jamais coupée entre deux univers).
pub const PIXELS_PER_UNIVERSE: usize = 170;

/// Façon d'envoyer les couleurs à un contrôleur.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    /// WLED : DDP (UDP, port 4048).
    #[default]
    Ddp,
    /// PixLite : Art-Net (UDP, port 6454).
    ArtNet,
    /// PixLite : sACN / E1.31 (UDP, port 5568).
    Sacn,
}

impl Protocol {
    /// Protocoles d'un PixLite.
    pub const PIXLITE: [Protocol; 2] = [Protocol::ArtNet, Protocol::Sacn];

    pub fn label(self) -> &'static str {
        match self {
            Protocol::Ddp => "DDP",
            Protocol::ArtNet => "Art-Net",
            Protocol::Sacn => "sACN (E1.31)",
        }
    }

    pub fn port(self) -> u16 {
        match self {
            Protocol::Ddp => DDP_PORT,
            Protocol::ArtNet => 6454,
            Protocol::Sacn => 5568,
        }
    }

    /// Plus petit numéro d'univers (Art-Net compte à partir de 0, sACN à partir de 1).
    pub fn first_universe(self) -> u16 {
        u16::from(self == Protocol::Sacn)
    }
}

// ---------------------------------------------------------------- modèle (enregistré dans le projet)

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LedSetup {
    /// Salle : largeur (X, centrée sur 0) et profondeur (Z, de 0 vers le fond), en mètres.
    pub room: [f32; 2],
    pub controllers: Vec<Controller>,
    pub fixtures: Vec<Fixture>,
    /// Décor de la scène : écrans et surfaces mappées, volumes.
    pub surfaces: Vec<Surface>,
    /// Appareils DMX de la scène (laser, derby, bulles, fumée…) et leur sortie.
    pub dmx: Vec<crate::dmx::Fixture>,
    pub dmx_out: crate::dmx::Output,
    /// Lasers ILDA (Ether Dream) et réglages de laser mémorisés.
    pub lasers: Vec<crate::laser::Laser>,
    pub laser_cues: Vec<crate::laser::Cue>,
    /// Son qui anime les lasers.
    pub laser_audio: crate::laser::AudioSettings,
    /// Photo de référence sous la planche à dessin 2D, sa largeur réelle (m) et son opacité.
    pub plan_photo: Option<std::path::PathBuf>,
    pub plan_photo_w: f32,
    pub plan_bg: f32,
    /// Écran (id) sur lequel l'image des LEDs est calée : les LEDs prolongent son image.
    /// Aucun : l'image couvre l'installation des LEDs, vue selon `projection`.
    pub image_on: Option<u32>,
    /// Groupes d'objets de la scène (déplacés, tournés, redimensionnés ensemble).
    pub sets: Vec<LedGroup>,
    /// Groupes de bandeaux, dans l'ordre où les scénarios les animent.
    pub groups: Vec<LedGroup>,
    /// Scénario joué quand `source` vaut `Source::Scenario`.
    pub scenario: ScenarioSettings,
    /// Réaction au son, quel que soit l'effet.
    pub sound: SoundReact,
    /// Sortie dont l'image est suivie par les LEDs (index dans les sorties du projet).
    pub video_output: usize,
    /// Ce qu'affichent les LEDs.
    pub source: Source,
    pub test_color: [u8; 3],
    /// Luminosité générale (0-1).
    pub brightness: f32,
    /// Direction selon laquelle l'image de la sortie est plaquée sur les LEDs.
    pub projection: Projection,
    /// L'image couvre toute l'installation, quitte à être déformée (sinon : proportions gardées).
    pub stretch: bool,
    /// Images par seconde envoyées aux WLED.
    pub fps: u32,
    /// Renommer un élément le range à sa place selon son nom (ordre naturel : « 2 » avant « 10 »).
    pub auto_sort: bool,
}

impl Default for LedSetup {
    fn default() -> Self {
        Self {
            room: [6.0, 9.0],
            controllers: vec![Controller::new(1, "ESP32 principal", 0)],
            fixtures: Vec::new(),
            surfaces: Vec::new(),
            dmx: Vec::new(),
            dmx_out: crate::dmx::Output::default(),
            lasers: Vec::new(),
            laser_cues: Vec::new(),
            laser_audio: crate::laser::AudioSettings::default(),
            plan_photo: None,
            plan_photo_w: 4.0,
            plan_bg: 0.5,
            image_on: None,
            sets: Vec::new(),
            groups: Vec::new(),
            scenario: ScenarioSettings::default(),
            sound: SoundReact::default(),
            video_output: 0,
            source: Source::Video,
            test_color: [255, 120, 0],
            brightness: 1.0,
            projection: Projection::Front,
            stretch: false,
            fps: 40,
            auto_sort: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Controller {
    pub id: u32,
    pub name: String,
    /// Adresse IP ou nom (« wled-salon.local »).
    pub host: String,
    /// Pin de chaque sortie (None : inconnu, à lire sur le contrôleur).
    pub pins: Vec<Option<u8>>,
    /// Ordre des couleurs des bandeaux (index dans `ORDERS`).
    pub order: usize,
    /// Reçoit les couleurs en direct.
    pub enabled: bool,
    /// Modèle choisi (nom dans `MODELS`). Vide dans les anciens projets : on le retrouve par les pins.
    #[serde(default)]
    pub model: String,
    /// DDP : contrôleur WLED. Art-Net ou sACN : PixLite.
    pub protocol: Protocol,
    /// PixLite : univers de la première LED, tel qu'on le saisit dans le PixLite.
    pub universe: u16,
    /// LEDs réservées sur chaque sortie (0 ou absent : juste celles des éléments branchés). Lues
    /// sur le contrôleur : la sortie suivante commence après, même si la fin du fil reste noire.
    pub lens: Vec<u32>,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new(1, "WLED", 0)
    }
}

impl Controller {
    pub fn new(id: u32, name: &str, model: usize) -> Self {
        Self {
            id,
            name: name.into(),
            host: String::new(),
            pins: MODELS[model.min(MODELS.len() - 1)].1.to_vec(),
            order: 1,
            enabled: true,
            model: MODELS[model.min(MODELS.len() - 1)].0.into(),
            protocol: Protocol::Ddp,
            universe: 1,
            lens: Vec::new(),
        }
    }

    /// PixLite (modèle : index dans `PIXLITE_MODELS`), en Art-Net à partir de l'univers 1.
    pub fn pixlite(id: u32, name: &str, model: usize) -> Self {
        let mut c = Self::new(id, name, 0);
        c.set_pixlite(model);
        c
    }

    /// Fait de ce contrôleur un PixLite du modèle donné (garde son protocole s'il en était déjà un).
    pub fn set_pixlite(&mut self, model: usize) {
        let (name, outputs) = PIXLITE_MODELS[model.min(PIXLITE_MODELS.len() - 1)];
        self.pins = vec![None; outputs];
        self.lens.clear();
        self.model = name.into();
        if !self.is_pixlite() {
            self.protocol = Protocol::ArtNet;
        }
        self.universe = self.universe.max(self.protocol.first_universe());
    }

    /// Fait de ce contrôleur un WLED du modèle donné (index dans `MODELS`).
    pub fn set_wled(&mut self, model: usize) {
        let (name, pins) = MODELS[model.min(MODELS.len() - 1)];
        self.pins = pins.to_vec();
        self.lens.clear();
        self.model = name.into();
        self.protocol = Protocol::Ddp;
    }

    /// LEDs réservées sur la sortie `o` (0 : aucune réserve).
    pub fn reserved(&self, o: usize) -> usize {
        self.lens.get(o).copied().unwrap_or(0) as usize
    }

    pub fn is_pixlite(&self) -> bool {
        self.protocol != Protocol::Ddp
    }

    /// PixLite : univers et canal (1-510) de la LED d'adresse `address`.
    pub fn dmx_address(&self, address: usize) -> (usize, usize) {
        (usize::from(self.universe) + address / PIXELS_PER_UNIVERSE, address % PIXELS_PER_UNIVERSE * 3 + 1)
    }

    /// Nom du modèle à afficher : celui choisi, sinon celui dont les pins sont les mêmes.
    pub fn model_name(&self) -> Option<&'static str> {
        if self.is_pixlite() {
            return PIXLITE_MODELS
                .iter()
                .find(|(name, _)| *name == self.model)
                .or_else(|| PIXLITE_MODELS.iter().find(|(_, n)| *n == self.pins.len()))
                .map(|(name, _)| *name);
        }
        // Le modèle choisi, tant que ses sorties sont bien celles du contrôleur (une lecture a pu
        // les remplacer : afficher encore « 8 sorties » pour trois pins lues trompait).
        let fits = |pins: &[Option<u8>]| pins == self.pins.as_slice() || (pins.len() == self.pins.len() && pins.iter().all(Option::is_none));
        MODELS
            .iter()
            .find(|(name, pins)| *name == self.model && fits(pins))
            .or_else(|| MODELS.iter().find(|(_, pins)| *pins == self.pins.as_slice()))
            .map(|(name, _)| *name)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FixtureKind {
    /// Colonne verticale posée au sol (hauteur = `size[0]`).
    #[default]
    Column,
    /// Bande droite (longueur = `size[0]`), le long de l'axe X local.
    Strip,
    /// Anneau (rayon = `size[0]`), à plat face à la salle.
    Ring,
    /// Arche : moitié haute d'un anneau (rayon = `size[0]`), posée sur ses deux pieds, face à la salle.
    /// `pos` est le milieu entre les deux pieds ; les LEDs vont du pied gauche au pied droit.
    Arch,
    /// Matrice (largeur × hauteur = `size`, `cols` × `rows` LEDs).
    Matrix,
    /// Spirale autour d'un axe vertical (rayon = `size[0]`, hauteur = `size[1]`, `turns` tours).
    Spiral,
    /// Tracé libre dessiné point par point (`points`), LEDs réparties régulièrement dessus.
    Path,
    /// Ciel étoilé : `count` LEDs semées au hasard sur un rectangle horizontal au plafond
    /// (largeur × profondeur = `size`, centré sur `pos`).
    Sky,
}

impl FixtureKind {
    pub const ALL: [FixtureKind; 8] = [
        FixtureKind::Column,
        FixtureKind::Strip,
        FixtureKind::Ring,
        FixtureKind::Arch,
        FixtureKind::Matrix,
        FixtureKind::Spiral,
        FixtureKind::Sky,
        FixtureKind::Path,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FixtureKind::Column => "Colonne",
            FixtureKind::Strip => "Bande",
            FixtureKind::Ring => "Anneau",
            FixtureKind::Arch => "Arche",
            FixtureKind::Matrix => "Matrice",
            FixtureKind::Spiral => "Spirale",
            FixtureKind::Path => "Tracé libre",
            FixtureKind::Sky => "Ciel étoilé",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fixture {
    pub id: u32,
    pub name: String,
    pub kind: FixtureKind,
    /// Position (m) : pied de la colonne, début de la bande, centre de l'anneau, de la matrice,
    /// base de la spirale.
    pub pos: [f32; 3],
    /// Orientation en degrés : rotation autour de Y (cap), puis X (inclinaison), puis Z (roulis).
    pub rot: [f32; 3],
    /// Nombre de LEDs (sauf matrice : `cols` × `rows`).
    pub count: u32,
    pub size: [f32; 2],
    pub cols: u32,
    pub rows: u32,
    /// Matrice câblée en zigzag (une ligne sur deux à l'envers).
    pub serpentine: bool,
    pub turns: f32,
    /// Points du tracé libre, relatifs à `pos` (avant rotation).
    pub points: Vec<[f32; 3]>,
    /// Le tracé revient à son premier point.
    pub closed: bool,
    /// Contrôleur (id) et sortie (index) où l'élément est branché.
    pub controller: u32,
    pub output: usize,
    /// Câblé depuis l'autre bout.
    pub reverse: bool,
    /// LEDs laissées noires sur le fil avant cet élément (un bout de ruban caché, des LEDs
    /// qu'aucun segment n'utilise dans le contrôleur).
    pub gap: u32,
    /// Groupe de bandeaux (id, 0 : aucun) pour les scénarios.
    pub group: u32,
    /// Groupe d'objets de la scène (id, 0 : aucun).
    pub set: u32,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Colonne 1".into(),
            kind: FixtureKind::Column,
            pos: [0.0, 0.0, 2.0],
            rot: [0.0; 3],
            count: 30,
            size: [1.5, 1.0],
            cols: 16,
            rows: 16,
            serpentine: true,
            turns: 4.0,
            points: Vec::new(),
            closed: false,
            controller: 1,
            output: 0,
            reverse: false,
            gap: 0,
            group: 0,
            set: 0,
        }
    }
}

impl Fixture {
    /// Nouvel élément d'un type, avec des dimensions raisonnables.
    pub fn new(kind: FixtureKind, id: u32, name: String) -> Self {
        let base = Self { id, name, kind, ..Self::default() };
        match kind {
            FixtureKind::Column => base,
            FixtureKind::Strip => Self { pos: [-1.0, 1.0, 2.0], size: [2.0, 1.0], count: 60, ..base },
            FixtureKind::Ring => Self { pos: [0.0, 1.5, 2.0], size: [0.5, 1.0], count: 48, ..base },
            FixtureKind::Arch => Self { pos: [0.0, 0.0, 2.0], size: [1.0, 1.0], count: 60, ..base },
            FixtureKind::Matrix => Self { pos: [0.0, 1.5, 2.0], size: [1.0, 1.0], ..base },
            FixtureKind::Spiral => Self { size: [0.4, 2.0], count: 150, ..base },
            FixtureKind::Path => Self { count: 60, ..base },
            FixtureKind::Sky => Self { pos: [0.0, 2.6, 3.0], size: [4.0, 4.0], count: 200, ..base },
        }
    }

    pub fn led_count(&self) -> usize {
        match self.kind {
            FixtureKind::Matrix => (self.cols.max(1) * self.rows.max(1)).min(MAX_COUNT * 8) as usize,
            _ => self.count.clamp(1, MAX_COUNT) as usize,
        }
    }

    /// Positions des LEDs dans la salle, dans l'ordre du câblage.
    pub fn positions(&self) -> Vec<[f32; 3]> {
        let n = self.led_count();
        let step = |i: usize| if n > 1 { i as f32 / (n - 1) as f32 } else { 0.5 };
        let mut local: Vec<[f32; 3]> = match self.kind {
            FixtureKind::Column => (0..n).map(|i| [0.0, (i as f32 + 0.5) / n as f32 * self.size[0], 0.0]).collect(),
            FixtureKind::Strip => (0..n).map(|i| [step(i) * self.size[0], 0.0, 0.0]).collect(),
            FixtureKind::Ring => (0..n)
                .map(|i| {
                    let a = i as f32 / n as f32 * std::f32::consts::TAU;
                    [a.sin() * self.size[0], a.cos() * self.size[0], 0.0]
                })
                .collect(),
            // Demi-cercle du pied gauche (-90°) au pied droit (+90°), en passant par le sommet.
            FixtureKind::Arch => (0..n)
                .map(|i| {
                    let a = (step(i) - 0.5) * std::f32::consts::PI;
                    [a.sin() * self.size[0], a.cos() * self.size[0], 0.0]
                })
                .collect(),
            FixtureKind::Matrix => {
                let (cols, rows) = (self.cols.max(1) as usize, self.rows.max(1) as usize);
                let mut v = Vec::with_capacity(cols * rows);
                // Départ en haut à gauche, ligne par ligne.
                for r in 0..rows {
                    for c in 0..cols {
                        let c = if self.serpentine && r % 2 == 1 { cols - 1 - c } else { c };
                        let x = if cols > 1 { c as f32 / (cols - 1) as f32 - 0.5 } else { 0.0 };
                        let y = if rows > 1 { 0.5 - r as f32 / (rows - 1) as f32 } else { 0.0 };
                        v.push([x * self.size[0], y * self.size[1], 0.0]);
                    }
                }
                v
            }
            FixtureKind::Spiral => (0..n)
                .map(|i| {
                    let t = step(i);
                    let a = t * self.turns * std::f32::consts::TAU;
                    [a.sin() * self.size[0], t * self.size[1], a.cos() * self.size[0]]
                })
                .collect(),
            FixtureKind::Sky => self.sky_points(n),
            FixtureKind::Path => {
                let pts = self.path();
                let total = path_length(&pts);
                if pts.len() < 2 || total < 1e-4 {
                    vec![pts.first().copied().unwrap_or_default(); n]
                } else {
                    // Boucle fermée : pas de LED en double sur le point de départ.
                    let span = if self.closed { n as f32 } else { (n.max(2) - 1) as f32 };
                    (0..n).map(|i| point_at(&pts, total * if n > 1 { i as f32 / span } else { 0.5 })).collect()
                }
            }
        };
        if self.reverse {
            local.reverse();
        }
        let m = rotation(self.rot);
        local
            .into_iter()
            .map(|p| {
                let q = mat_mul(&m, p);
                [q[0] + self.pos[0], q[1] + self.pos[1], q[2] + self.pos[2]]
            })
            .collect()
    }
}

impl Fixture {
    /// Étoiles du ciel étoilé : semées au hasard (toujours pareil pour un même élément), puis
    /// rangées en allers-retours le long de la largeur, comme le fil qui les relie.
    fn sky_points(&self, n: usize) -> Vec<[f32; 3]> {
        let bands = ((n as f32 / 8.0).sqrt().round() as usize).max(1);
        let mut stars: Vec<(usize, f32, f32)> = (0..n as u32)
            .map(|i| {
                let (x, z) = (hash01(self.id, i, 21), hash01(self.id, i, 22));
                (((z * bands as f32) as usize).min(bands - 1), x, z)
            })
            .collect();
        stars.sort_by(|a, b| {
            let x = if a.0 % 2 == 0 { a.1.total_cmp(&b.1) } else { b.1.total_cmp(&a.1) };
            a.0.cmp(&b.0).then(x)
        });
        stars.into_iter().map(|(_, x, z)| [(x - 0.5) * self.size[0], 0.0, (z - 0.5) * self.size[1]]).collect()
    }

    /// Coins du ciel étoilé dans la salle (son cadre, pour le dessiner).
    pub fn sky_corners(&self) -> [[f32; 3]; 4] {
        let (w, d) = (self.size[0] / 2.0, self.size[1] / 2.0);
        let m = rotation(self.rot);
        [[-w, 0.0, -d], [w, 0.0, -d], [w, 0.0, d], [-w, 0.0, d]].map(|p| {
            let q = mat_mul(&m, p);
            [q[0] + self.pos[0], q[1] + self.pos[1], q[2] + self.pos[2]]
        })
    }

    /// Points du tracé libre (le premier répété à la fin si la boucle est fermée).
    pub fn path(&self) -> Vec<[f32; 3]> {
        let mut pts = self.points.clone();
        if self.closed && pts.len() > 2 {
            pts.push(pts[0]);
        }
        pts
    }

    /// Longueur du tracé libre (m).
    pub fn path_length(&self) -> f32 {
        path_length(&self.path())
    }

    /// Tracé plat (tous ses points dans le plan local XY) : il se modifie sur la planche 2D.
    pub fn is_flat(&self) -> bool {
        self.kind == FixtureKind::Path && self.points.len() >= 2 && self.points.iter().all(|p| p[2].abs() < 1e-4)
    }

    /// Tracé libre à partir de points de la salle : la position devient le premier point.
    pub fn set_path(&mut self, world: &[[f32; 3]], closed: bool) {
        let origin = world.first().copied().unwrap_or_default();
        self.pos = origin;
        self.rot = [0.0; 3];
        self.points = world.iter().map(|p| [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]]).collect();
        self.closed = closed;
    }
}

fn path_length(pts: &[[f32; 3]]) -> f32 {
    pts.windows(2).map(|w| dist(w[0], w[1])).sum()
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

type Block = ([f32; 3], [f32; 3], [u8; 3], bool);

/// Silhouette d'un DJ (1,80 m) debout en `z`, tourné vers l'avant, les mains sur les platines ;
/// il hoche la tête et plie un peu les genoux sur les temps.
fn dj_blocks(z: f32, beat: f32) -> Vec<Block> {
    let (cloth, pants, skin) = ([30, 30, 36], [22, 24, 40], [196, 150, 120]);
    let bob = 0.03 * (beat * std::f32::consts::PI).sin().abs();
    let nod = 0.04 * (beat * std::f32::consts::TAU).sin();
    let y = -bob;
    vec![
        ([-0.2, 0.0, z - 0.09], [-0.04, 0.88 + y, z + 0.09], pants, false),
        ([0.04, 0.0, z - 0.09], [0.2, 0.88 + y, z + 0.09], pants, false),
        ([-0.23, 0.88 + y, z - 0.12], [0.23, 1.5 + y, z + 0.12], cloth, false),
        ([-0.08, 1.5 + y, z - 0.06], [0.08, 1.56 + y, z + 0.06], skin, false),
        ([-0.11, 1.56 + y, z - 0.12 + nod], [0.11, 1.8 + y, z + 0.11 + nod], skin, false),
        // Bras tendus vers la cabine.
        ([-0.33, 1.2 + y, z - 0.48], [-0.23, 1.3 + y, z + 0.05], cloth, false),
        ([0.23, 1.2 + y, z - 0.48], [0.33, 1.3 + y, z + 0.05], cloth, false),
        // Casque.
        ([-0.13, 1.66 + y, z - 0.04 + nod], [0.13, 1.83 + y, z + 0.04 + nod], [15, 15, 18], false),
    ]
}

const CLOTHES: [[u8; 3]; 8] = [
    [200, 40, 60],
    [40, 90, 200],
    [240, 200, 40],
    [30, 30, 34],
    [235, 235, 235],
    [60, 170, 90],
    [150, 60, 190],
    [240, 120, 30],
];
const SKINS: [[u8; 3]; 4] = [[236, 196, 164], [198, 150, 118], [150, 104, 74], [96, 64, 44]];

/// Nombre pseudo-aléatoire stable (0-1) : la foule garde la même allure d'une image à l'autre.
pub fn hash01(a: u32, b: u32, c: u32) -> f32 {
    let mut h = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B) ^ c.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    (h & 0xFF_FFFF) as f32 / 0x100_0000 as f32
}

/// Une personne du public, tournée vers le fond de la salle (vers la scène).
struct Dancer {
    x: f32,
    z: f32,
    scale: f32,
    /// Décalage dans le temps (0-1 temps) et énergie (0-1).
    phase: f32,
    energy: f32,
    shirt: [u8; 3],
    skin: [u8; 3],
    /// Danse les bras en l'air (sinon les coudes pliés).
    arms_up: bool,
}

impl Dancer {
    fn blocks(&self, beat: f32) -> Vec<Block> {
        use std::f32::consts::PI;
        let t = beat + self.phase * 0.35;
        let e = self.energy;
        // Rebond sur chaque temps, balancement sur deux temps.
        let jump = 0.09 * e * (t * PI).sin().abs();
        let sway = 0.06 * e * (t * PI * 0.5).sin();
        let s = self.scale;
        let (x, z) = (self.x + sway, self.z);
        let pants = [40, 44, 60];
        let y0 = jump;
        let p = |lo: [f32; 3], hi: [f32; 3], color: [u8; 3]| -> Block {
            (
                [x + lo[0] * s, y0 + lo[1] * s, z + lo[2] * s],
                [x + hi[0] * s, y0 + hi[1] * s, z + hi[2] * s],
                color,
                false,
            )
        };
        let mut b = vec![
            // Jambes (la première touche toujours le sol).
            ([x - 0.17 * s, 0.0, z - 0.08 * s], [x - 0.03 * s, y0 + 0.85 * s, z + 0.08 * s], pants, false),
            p([0.03, 0.0, -0.08], [0.17, 0.85, 0.08], pants),
            p([-0.21, 0.85, -0.11], [0.21, 1.45, 0.11], self.shirt),
            p([-0.07, 1.45, -0.06], [0.07, 1.51, 0.06], self.skin),
            p([-0.1, 1.51, -0.1], [0.1, 1.73, 0.1], self.skin),
        ];
        // Bras : levés en rythme, ou coudes pliés qui battent la mesure.
        let lift = (0.5 + 0.5 * (t * PI).cos()) * e;
        for side in [-1.0f32, 1.0] {
            let (x0, x1) = if side < 0.0 { (-0.31, -0.21) } else { (0.21, 0.31) };
            if self.arms_up {
                let top = 1.45 + 0.15 + 0.45 * lift;
                b.push(p([x0, 1.2, -0.05], [x1, top, 0.05], self.skin));
            } else {
                let fore = 1.05 + 0.25 * lift;
                b.push(p([x0, 1.05, -0.05], [x1, 1.42, 0.05], self.shirt));
                b.push(p([x0, fore, 0.05], [x1, fore + 0.09, 0.38], self.skin));
            }
        }
        b
    }
}

/// Couleur plus sombre (k < 1) ou plus claire (k > 1).
fn shade(c: [u8; 3], k: f32) -> [u8; 3] {
    c.map(|v| (v as f32 * k).clamp(0.0, 255.0) as u8)
}

type Facet = ([[f32; 3]; 4], [u8; 3]);

/// Tube (ou cône si un rayon est nul) de `a` à `b`, rayons `r0` en bas et `r1` en haut.
fn tube(out: &mut Vec<Facet>, a: [f32; 3], b: [f32; 3], r0: f32, r1: f32, n: usize, color: [u8; 3]) {
    let axis = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    if len < 1e-5 {
        return;
    }
    let ax = axis.map(|v| v / len);
    // Repère autour de l'axe.
    let helper = if ax[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let u = norm3(cross3(ax, helper));
    let v = cross3(ax, u);
    let ring = |c: [f32; 3], r: f32, k: usize| {
        let t = k as f32 / n as f32 * std::f32::consts::TAU;
        let (s, co) = (t.sin(), t.cos());
        [0, 1, 2].map(|i| c[i] + (u[i] * co + v[i] * s) * r)
    };
    for k in 0..n {
        // Un peu d'ombre d'un côté : les facettes se distinguent même sans lumière.
        let lit = 0.82 + 0.18 * ((k as f32 + 0.5) / n as f32 * std::f32::consts::TAU).cos();
        out.push(([ring(b, r1, k), ring(b, r1, k + 1), ring(a, r0, k + 1), ring(a, r0, k)], shade(color, lit)));
    }
}

/// Disque horizontal (dessous d'un cône, terre d'un pot).
fn disc(out: &mut Vec<Facet>, c: [f32; 3], r: f32, n: usize, color: [u8; 3]) {
    for k in 0..n {
        let p = |k: usize| {
            let t = k as f32 / n as f32 * std::f32::consts::TAU;
            [c[0] + t.cos() * r, c[1], c[2] + t.sin() * r]
        };
        out.push(([p(k), p(k + 1), c, c], color));
    }
}

/// Boule (rayons par axe), un peu bosselée (`bump` : part du rayon) : feuillage, rocher.
fn blob(out: &mut Vec<Facet>, c: [f32; 3], r: [f32; 3], color: [u8; 3], (id, salt, bump): (u32, u32, f32)) {
    let (lon, lat) = (12usize, 7usize);
    let pt = |i: usize, j: usize| {
        let (a, b) = (i as f32 / lon as f32 * std::f32::consts::TAU, j as f32 / lat as f32 * std::f32::consts::PI);
        // Même bosse pour un point partagé (le tour se referme, les pôles sont uniques).
        let key = if j == 0 || j == lat { j as u32 * 1000 } else { (i % lon) as u32 + j as u32 * 1000 };
        let k = 1.0 + bump * (hash01(id, salt * 7919 + key, 11) - 0.5) * 2.0;
        [c[0] + r[0] * b.sin() * a.cos() * k, c[1] + r[1] * b.cos() * k, c[2] + r[2] * b.sin() * a.sin() * k]
    };
    for j in 0..lat {
        for i in 0..lon {
            // Plus clair en haut, plus sombre dessous.
            let lit = 1.1 - 0.45 * (j as f32 + 0.5) / lat as f32;
            out.push(([pt(i, j), pt(i + 1, j), pt(i + 1, j + 1), pt(i, j + 1)], shade(color, lit)));
        }
    }
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn norm3(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-9);
    a.map(|v| v / l)
}

/// Point situé à la distance `d` le long du tracé.
fn point_at(pts: &[[f32; 3]], mut d: f32) -> [f32; 3] {
    for w in pts.windows(2) {
        let l = dist(w[0], w[1]);
        if d <= l && l > 0.0 {
            let t = d / l;
            return [0, 1, 2].map(|k| w[0][k] + (w[1][k] - w[0][k]) * t);
        }
        d -= l;
    }
    *pts.last().unwrap()
}

/// Déplace les éléments `items` (index, dans n'importe quel ordre) d'un bloc, pour qu'ils
/// viennent juste avant l'élément qui était au rang `at` (`at` = longueur : à la fin).
/// Renvoie le rang du premier élément déplacé.
pub fn move_block<T>(v: &mut Vec<T>, items: &[usize], at: usize) -> usize {
    let mut items: Vec<usize> = items.iter().copied().filter(|&i| i < v.len()).collect();
    items.sort_unstable();
    items.dedup();
    let before = items.iter().filter(|&&i| i < at).count();
    let mut block = Vec::with_capacity(items.len());
    for &i in items.iter().rev() {
        block.push(v.remove(i));
    }
    block.reverse();
    let target = at.min(v.len() + before) - before;
    let target = target.min(v.len());
    for (k, item) in block.into_iter().enumerate() {
        v.insert(target + k, item);
    }
    target
}

/// Rang de chaque élément dans les scénarios, et nombre de rangs : les groupes qui ont des
/// bandeaux, dans leur ordre, puis chaque élément sans groupe comme son propre groupe. Un
/// groupe vide ne compte pas (pas de trou dans une vague) ; un élément sans groupe joue quand
/// même (avant, il restait noir dès qu'un groupe existait).
pub fn scenario_slots(setup: &LedSetup) -> (Vec<usize>, usize) {
    let mut n = 0;
    let mut of_group: HashMap<u32, usize> = HashMap::new();
    for g in &setup.groups {
        if setup.fixtures.iter().any(|f| f.group == g.id) {
            of_group.insert(g.id, n);
            n += 1;
        }
    }
    let slots = setup
        .fixtures
        .iter()
        .map(|f| match of_group.get(&f.group) {
            Some(&s) => s,
            None => {
                n += 1;
                n - 1
            }
        })
        .collect();
    (slots, n.max(1))
}

/// Rang de chaque élément dans son groupe de bandeaux, et taille de ce groupe : un groupe qui a
/// son propre effet le joue entre ses bandeaux (la vague passe de l'un à l'autre), chacun
/// comptant comme un groupe. Élément sans groupe : seul.
pub fn inner_slots(setup: &LedSetup) -> Vec<(usize, usize)> {
    let mut size: HashMap<u32, usize> = HashMap::new();
    let ranks: Vec<usize> = setup
        .fixtures
        .iter()
        .map(|f| {
            let n = size.entry(f.group).or_insert(0);
            *n += 1;
            *n - 1
        })
        .collect();
    setup.fixtures.iter().zip(ranks).map(|(f, r)| if f.group == 0 { (0, 1) } else { (r, size[&f.group]) }).collect()
}

/// Parties d'une scène à importer d'un autre projet.
#[derive(Clone, Copy, Debug)]
pub struct ImportParts {
    pub fixtures: bool,
    pub decor: bool,
    pub dmx: bool,
    pub lasers: bool,
}

/// Bilan d'un import : éléments LED ajoutés (id), et nombre d'objets ajoutés.
#[derive(Clone, Debug, Default)]
pub struct Imported {
    pub fixtures: Vec<u32>,
    pub surfaces: usize,
    pub dmx: usize,
    pub lasers: usize,
    pub controllers: usize,
}

/// Reporte sur `to` ce qui a changé de `before` à `after` (réglage modifié sur plusieurs
/// éléments choisis ensemble). Mêmes valeurs pour les réglages ; même déplacement pour la
/// position. Le nom et le tracé restent propres à chaque élément.
pub fn spread_change(before: &Fixture, after: &Fixture, to: &mut Fixture) {
    macro_rules! same {
        ($($field:ident),*) => {$(
            if after.$field != before.$field {
                to.$field = after.$field.clone();
            }
        )*};
    }
    same!(kind, rot, count, size, cols, rows, serpentine, turns, closed, controller, output, reverse, gap, group, set);
    for k in 0..3 {
        to.pos[k] += after.pos[k] - before.pos[k];
    }
}

/// Compare deux noms en ordre naturel : les nombres sont comparés par valeur (« 2 » avant
/// « 10 »), le texte sans tenir compte des majuscules ni des espaces en trop autour.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.trim().chars().peekable(), b.trim().chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.next_if(char::is_ascii_digit) {
                    n.push(c);
                }
                let mut m = String::new();
                while let Some(d) = y.next_if(char::is_ascii_digit) {
                    m.push(d);
                }
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Point local `p` d'un objet posé en `pos`, orienté selon `rot` (degrés), dans la salle.
pub fn place(pos: [f32; 3], rot: [f32; 3], p: [f32; 3]) -> [f32; 3] {
    let q = mat_mul(&rotation(rot), p);
    [q[0] + pos[0], q[1] + pos[1], q[2] + pos[2]]
}

/// Matrice de rotation (degrés) : Y, puis X, puis Z.
fn rotation(deg: [f32; 3]) -> [[f32; 3]; 3] {
    let [y, x, z] = deg.map(f32::to_radians);
    let (sy, cy, sx, cx, sz, cz) = (y.sin(), y.cos(), x.sin(), x.cos(), z.sin(), z.cos());
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mat_mat(&mat_mat(&ry, &rx), &rz)
}

fn mat_mat(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn mat_mul(m: &[[f32; 3]; 3], p: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2])
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SurfaceKind {
    /// Surface plane (écran, toile, élément mappé) qui affiche l'image de la sortie.
    #[default]
    Screen,
    /// Volume (boîte, mur), avec l'image sur sa face avant si on le souhaite.
    Box,
    /// Scène (estrade) : largeur, hauteur du plateau, profondeur.
    Stage,
    /// Cabine DJ : façade (qui peut afficher l'image), plateau, platines, et le DJ si on veut.
    Booth,
    /// Public qui danse : zone (largeur × profondeur), `people` personnes de hauteur `size[1]`.
    Crowd,
    /// Panneaux ondulés superposés (comme « les chips ») : largeur totale × hauteur maximale.
    Panels,
    /// Caisson de basses (kick / bass) : la membrane bat sur les temps.
    Sub,
    /// Enceinte d'aigus (tops), sur pied (hauteur du pied : `stand`).
    Top,
    /// Pont (structure en treillis) : deux tours et une poutre ; largeur = portée.
    Truss,
    /// Soleil à rayons (disque plat), diamètre = largeur.
    Sun,
    /// Vidéoprojecteur : projette l'image d'une sortie sur ce qu'il y a devant lui.
    Projector,
    /// Arbre feuillu : tronc et feuillage en boules ; largeur = feuillage, hauteur totale.
    Tree,
    /// Sapin : tronc et trois étages de branches.
    Pine,
    /// Mur en pierres irrégulières, jointoyées.
    StoneWall,
    /// Tapis posé au sol, avec bordure et franges.
    Rug,
    /// Table : plateau sur quatre pieds (hauteur = dessus du plateau).
    Table,
    /// Chaise tournée vers l'avant (dossier derrière).
    Chair,
    /// Canapé : assise, coussins, dossier et accoudoirs.
    Sofa,
    /// Plante en pot.
    Plant,
    /// Comptoir de bar avec son plateau et son repose-pieds.
    Bar,
    /// Colonne ronde avec base et chapiteau.
    Pillar,
    /// Lampadaire : pied, tige et abat-jour.
    Lamp,
    /// Rocher irrégulier.
    Rock,
    /// Barrière : poteaux et deux lisses.
    Fence,
    /// Caisson d'infra à pavillon replié (21 pouces) : grande bouche en fente en bas de la façade.
    InfraMth,
    /// Bass bin « scoop » (18 pouces) : haut-parleur en haut, la courbe du scoop dessous.
    SuperScoop,
    /// Kick « Cubo » (15 pouces) : caisson presque cubique à court pavillon ; la membrane bat sur les temps.
    CuboKick,
    /// Tête MT 130 : deux pavillons médium et un pavillon d'aigus au-dessus.
    Mt130,
}

impl SurfaceKind {
    pub const ALL: [SurfaceKind; 28] = [
        SurfaceKind::Screen,
        SurfaceKind::Box,
        SurfaceKind::Stage,
        SurfaceKind::Booth,
        SurfaceKind::Crowd,
        SurfaceKind::Panels,
        SurfaceKind::Sub,
        SurfaceKind::Top,
        SurfaceKind::Truss,
        SurfaceKind::Sun,
        SurfaceKind::Projector,
        SurfaceKind::Tree,
        SurfaceKind::Pine,
        SurfaceKind::StoneWall,
        SurfaceKind::Rug,
        SurfaceKind::Table,
        SurfaceKind::Chair,
        SurfaceKind::Sofa,
        SurfaceKind::Plant,
        SurfaceKind::Bar,
        SurfaceKind::Pillar,
        SurfaceKind::Lamp,
        SurfaceKind::Rock,
        SurfaceKind::Fence,
        SurfaceKind::InfraMth,
        SurfaceKind::SuperScoop,
        SurfaceKind::CuboKick,
        SurfaceKind::Mt130,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SurfaceKind::Screen => "Écran",
            SurfaceKind::Box => "Volume",
            SurfaceKind::Stage => "Scène",
            SurfaceKind::Booth => "Cabine DJ",
            SurfaceKind::Crowd => "Public",
            SurfaceKind::Panels => "Panneaux superposés",
            SurfaceKind::Sub => "Caisson de basses",
            SurfaceKind::Top => "Enceinte d'aigus",
            SurfaceKind::Truss => "Pont",
            SurfaceKind::Sun => "Soleil",
            SurfaceKind::Projector => "Vidéoprojecteur",
            SurfaceKind::Tree => "Arbre",
            SurfaceKind::Pine => "Sapin",
            SurfaceKind::StoneWall => "Mur en pierre",
            SurfaceKind::Rug => "Tapis",
            SurfaceKind::Table => "Table",
            SurfaceKind::Chair => "Chaise",
            SurfaceKind::Sofa => "Canapé",
            SurfaceKind::Plant => "Plante",
            SurfaceKind::Bar => "Bar",
            SurfaceKind::Pillar => "Pilier",
            SurfaceKind::Lamp => "Lampadaire",
            SurfaceKind::Rock => "Rocher",
            SurfaceKind::Fence => "Barrière",
            SurfaceKind::InfraMth => "Infra MTH 21\"",
            SurfaceKind::SuperScoop => "Super Scoop 18\"",
            SurfaceKind::CuboKick => "Cubo Kick 15\"",
            SurfaceKind::Mt130 => "Tête MT 130",
        }
    }
}

/// Face d'un objet du décor, prête à dessiner.
pub struct Face3 {
    /// Coins : haut gauche, haut droit, bas droit, bas gauche vus de l'extérieur.
    pub quad: [[f32; 3]; 4],
    pub color: [u8; 3],
    /// Affiche l'image de la sortie.
    pub output: bool,
    /// Point de l'image de sortie sur chaque coin.
    pub uv: [[f32; 2]; 4],
    /// Arêtes à dessiner : haut, droite, bas, gauche (bits 0 à 3).
    pub edges: u8,
}

/// Réglages des panneaux ondulés superposés (« les chips »).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Panels {
    pub count: u32,
    /// Recouvrement d'un panneau sur son voisin (part de sa largeur).
    pub overlap: f32,
    /// Hauteur des panneaux du centre, rapportée à celle des bords.
    pub low: f32,
    /// Écart entre deux couches (m) : la place des LEDs.
    pub gap: f32,
    /// Amplitude de l'ondulation des bords (m).
    pub wave: f32,
    /// Couleurs du centre et des bords (dégradé).
    pub inner: [u8; 3],
    pub outer: [u8; 3],
    /// Soleil au centre : diamètre (0 : aucun) et couleur.
    pub sun: f32,
    pub sun_color: [u8; 3],
}

impl Default for Panels {
    fn default() -> Self {
        Self {
            count: 15,
            overlap: 0.45,
            low: 0.5,
            gap: 0.05,
            wave: 0.035,
            inner: [244, 186, 40],
            outer: [214, 36, 48],
            sun: 0.0,
            sun_color: [242, 200, 30],
        }
    }
}

/// Un panneau : rangées (hauteur, bord gauche, bord droit), profondeur, couleur, côté (-1, 0, 1)
/// et rang depuis le centre (0-1).
struct Panel {
    rows: Vec<(f32, f32, f32)>,
    z: f32,
    color: [u8; 3],
    side: f32,
    rank: f32,
}


/// Objet du décor : écran ou volume, posé dans la salle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Surface {
    pub id: u32,
    pub name: String,
    pub kind: SurfaceKind,
    /// Milieu du bas de l'objet (m).
    pub pos: [f32; 3],
    /// Orientation en degrés (comme les éléments LED).
    pub rot: [f32; 3],
    /// Largeur, hauteur, profondeur (m ; profondeur ignorée pour un écran).
    pub size: [f32; 3],
    pub color: [u8; 3],
    /// La face avant affiche l'image de la sortie.
    pub show_output: bool,
    /// Partie de la sortie affichée : gauche, haut, droite, bas (0-1).
    pub crop: [f32; 4],
    /// Cabine DJ : un DJ se tient derrière.
    pub dj: bool,
    /// Public : nombre de personnes et énergie de la danse (0 : immobiles, 1 : à fond).
    pub people: u32,
    pub dance: f32,
    /// Panneaux superposés.
    pub panels: Panels,
    /// Groupe d'objets de la scène (id, 0 : aucun).
    pub set: u32,
    /// Hauteur du pied d'une enceinte d'aigus (m).
    pub stand: f32,
    /// Sortie affichée (index dans les sorties du projet) quand `show_output` est coché.
    pub output: usize,
    /// Vidéoprojecteur : rapport de projection (distance / largeur de l'image).
    pub throw: f32,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Écran 1".into(),
            kind: SurfaceKind::Screen,
            pos: [0.0, 0.8, 8.0],
            rot: [0.0; 3],
            size: [3.2, 1.8, 0.4],
            color: [200, 200, 205],
            show_output: true,
            crop: [0.0, 0.0, 1.0, 1.0],
            dj: true,
            people: 24,
            dance: 0.7,
            panels: Panels::default(),
            set: 0,
            stand: 1.2,
            output: 0,
            throw: 1.5,
        }
    }
}

impl Surface {
    /// Objets du décor proposés à l'ajout (nom, objet placé d'après la salle).
    pub fn presets(setup: &LedSetup) -> Vec<(&'static str, Surface)> {
        let room = setup.room;
        let mid = (room[1] * 0.5).max(1.0);
        let side = (room[0] * 0.5 - 1.0).max(0.8);
        let deco = |kind: SurfaceKind, pos: [f32; 3], size: [f32; 3], color: [u8; 3]| Surface {
            kind,
            pos,
            size,
            color,
            show_output: false,
            ..Surface::default()
        };
    vec![
            ("Écran", Surface { pos: [0.0, 0.8, (room[1] - 0.3).max(0.5)], ..Surface::default() }),
            (
                "Boîte",
                Surface {
                    kind: SurfaceKind::Box,
                    pos: [0.0, 0.0, room[1] * 0.5],
                    size: [1.0, 1.0, 1.0],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            (
                "Mur",
                Surface {
                    kind: SurfaceKind::Box,
                    pos: [0.0, 0.0, room[1]],
                    size: [room[0], 3.0, 0.15],
                    color: [120, 124, 132],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            (
                "Scène",
                Surface {
                    kind: SurfaceKind::Stage,
                    pos: [0.0, 0.0, (room[1] - 2.3).max(2.0)],
                    size: [(room[0] - 1.0).clamp(1.0, 8.0), 0.8, 4.0],
                    color: [48, 48, 56],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            (
                "Public",
                Surface {
                    kind: SurfaceKind::Crowd,
                    pos: [0.0, 0.0, (room[1] * 0.3).max(1.5)],
                    size: [(room[0] - 1.5).clamp(1.0, 6.0), 1.75, (room[1] * 0.35).clamp(1.0, 5.0)],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            (
                "Chips",
                Surface {
                    kind: SurfaceKind::Panels,
                    pos: [0.0, 0.5, (room[1] - 1.0).max(1.0)],
                    size: [5.5, 2.6, 0.5],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            (
                "Vidéoprojecteur",
                Surface {
                    kind: SurfaceKind::Projector,
                    // À l'avant de la salle, tourné vers le fond.
                    pos: [0.0, 1.4, 0.6],
                    rot: [180.0, 0.0, 0.0],
                    size: [0.4, 0.16, 0.32],
                    color: [210, 210, 214],
                    show_output: true,
                    throw: 1.5,
                    ..Surface::default()
                },
            ),
            (
                "Soleil",
                Surface {
                    kind: SurfaceKind::Sun,
                    pos: [0.0, 0.6, (room[1] - 1.1).max(1.0)],
                    size: [1.3, 1.3, 0.02],
                    color: [242, 200, 30],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            (
                "Caisson de basses",
                Surface {
                    kind: SurfaceKind::Sub,
                    pos: [-(room[0] * 0.5 - 0.6).max(0.5), 0.0, (room[1] - 1.5).max(1.0)],
                    size: [0.6, 0.7, 0.75],
                    color: [28, 28, 32],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            (
                "Enceinte d'aigus",
                Surface {
                    kind: SurfaceKind::Top,
                    pos: [-(room[0] * 0.5 - 0.6).max(0.5), 0.0, (room[1] - 2.0).max(1.0)],
                    size: [0.4, 0.6, 0.35],
                    color: [28, 28, 32],
                    show_output: false,
                    stand: 1.4,
                    ..Surface::default()
                },
            ),
            (
                "Pont",
                Surface {
                    kind: SurfaceKind::Truss,
                    pos: [0.0, 0.0, (room[1] - 1.2).max(1.0)],
                    size: [(room[0] - 0.6).clamp(1.0, 12.0), 3.0, 0.3],
                    color: [170, 172, 178],
                    show_output: false,
                    ..Surface::default()
                },
            ),
            ("Cabine DJ", {
                // Posée au milieu de la scène s'il y en a une.
                let stage = setup.surfaces.iter().find(|s| s.kind == SurfaceKind::Stage);
                let (y, z) = stage.map_or((0.0, room[1] * 0.6), |st| (st.top(), st.pos[2] - 0.4));
                Surface {
                    kind: SurfaceKind::Booth,
                    pos: [stage.map_or(0.0, |st| st.pos[0]), y, z],
                    size: [1.8, 1.05, 0.7],
                    color: [30, 30, 34],
                    show_output: true,
                    ..Surface::default()
                }
            }),
            // Nature et mobilier.
            ("Arbre", deco(SurfaceKind::Tree, [-side, 0.0, mid], [2.2, 4.0, 2.2], [70, 132, 60])),
            ("Sapin", deco(SurfaceKind::Pine, [side, 0.0, mid], [1.8, 4.5, 1.8], [38, 96, 56])),
            ("Plante", deco(SurfaceKind::Plant, [side, 0.0, mid * 0.6], [0.5, 1.3, 0.5], [62, 142, 70])),
            ("Rocher", deco(SurfaceKind::Rock, [-side, 0.0, mid * 0.6], [1.0, 0.6, 0.8], [122, 118, 110])),
            ("Mur en pierre", deco(SurfaceKind::StoneWall, [0.0, 0.0, room[1]], [room[0].min(6.0), 2.2, 0.4], [150, 142, 128])),
            ("Barrière", deco(SurfaceKind::Fence, [0.0, 0.0, mid * 0.5], [3.0, 1.0, 0.08], [132, 100, 70])),
            ("Pilier", deco(SurfaceKind::Pillar, [-side, 0.0, mid], [0.5, 3.0, 0.5], [205, 200, 190])),
            ("Tapis", deco(SurfaceKind::Rug, [0.0, 0.0, mid], [3.0, 0.015, 2.0], [150, 42, 52])),
            ("Table", deco(SurfaceKind::Table, [0.0, 0.0, mid], [1.6, 0.75, 0.9], [122, 86, 56])),
            ("Chaise", deco(SurfaceKind::Chair, [0.0, 0.0, mid - 0.8], [0.45, 0.9, 0.48], [122, 86, 56])),
            ("Canapé", deco(SurfaceKind::Sofa, [0.0, 0.0, mid + 1.5], [2.0, 0.85, 0.9], [72, 82, 112])),
            ("Bar", deco(SurfaceKind::Bar, [side, 0.0, mid], [3.0, 1.1, 0.6], [58, 44, 34])),
            ("Lampadaire", deco(SurfaceKind::Lamp, [-side, 0.0, mid + 1.0], [0.45, 1.7, 0.45], [246, 226, 172])),
            // Enceintes de sound system (dimensions approchées, à ajuster).
            ("Infra MTH 21\"", deco(SurfaceKind::InfraMth, [-side, 0.0, (room[1] - 1.5).max(1.0)], [0.8, 1.25, 1.0], [32, 32, 36])),
            ("Super Scoop Mogale 18\"", deco(SurfaceKind::SuperScoop, [-side + 0.9, 0.0, (room[1] - 1.5).max(1.0)], [0.62, 0.95, 0.85], [32, 32, 36])),
            ("Cubo Kick 15\"", deco(SurfaceKind::CuboKick, [-side, 1.25, (room[1] - 1.5).max(1.0)], [0.56, 0.56, 0.62], [32, 32, 36])),
            ("Tête MT 130", deco(SurfaceKind::Mt130, [-side, 1.81, (room[1] - 1.5).max(1.0)], [0.56, 0.72, 0.6], [32, 32, 36])),
        ]
    }
}

impl Surface {
    /// Coins de la face avant (vers l'avant de la salle) : haut gauche, haut droit, bas droit, bas gauche.
    pub fn front(&self) -> [[f32; 3]; 4] {
        let [w, h, _] = self.size;
        let z = self.front_z();
        [[-w / 2.0, h, z], [w / 2.0, h, z], [w / 2.0, 0.0, z], [-w / 2.0, 0.0, z]].map(|p| self.world(p))
    }

    fn front_z(&self) -> f32 {
        if matches!(self.kind, SurfaceKind::Screen | SurfaceKind::Sun) { 0.0 } else { -self.size[2] / 2.0 }
    }

    /// Hauteur du dessus (pour poser un objet sur une scène).
    pub fn top(&self) -> f32 {
        self.pos[1] + self.size[1]
    }

    /// Le point (x, z) de la salle est au-dessus de l'objet (sans tenir compte de sa rotation
    /// autour de X et Z).
    pub fn covers(&self, x: f32, z: f32) -> bool {
        let a = -self.rot[0].to_radians();
        let (dx, dz) = (x - self.pos[0], z - self.pos[2]);
        let (lx, lz) = (dx * a.cos() + dz * a.sin(), -dx * a.sin() + dz * a.cos());
        lx.abs() <= self.size[0] / 2.0 && lz.abs() <= self.size[2] / 2.0
    }

    /// Faces visibles de l'objet (pavés qui le composent).
    /// `beat` : numéro du temps musical (fractionnaire), pour faire danser les personnages.
    pub fn faces(&self, beat: f32) -> Vec<Face3> {
        let [u0, v0, u1, v1] = self.crop;
        let full = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
        if self.kind == SurfaceKind::Screen {
            return vec![Face3 { quad: self.front(), color: self.color, output: self.show_output, uv: full, edges: 0b1111 }];
        }
        if self.kind == SurfaceKind::Panels {
            return self.panel_faces();
        }
        if self.kind == SurfaceKind::Sun {
            return self.sun_faces();
        }
        let mut faces = Vec::new();
        for (lo, hi, color, output) in self.blocks(beat) {
            let c = |x: f32, y: f32, z: f32| self.world([x, y, z]);
            let ([x0, y0, z0], [x1, y1, z1]) = (lo, hi);
            let quads = [
                [c(x0, y1, z0), c(x1, y1, z0), c(x1, y0, z0), c(x0, y0, z0)],
                [c(x1, y1, z1), c(x0, y1, z1), c(x0, y0, z1), c(x1, y0, z1)],
                [c(x0, y1, z1), c(x0, y1, z0), c(x0, y0, z0), c(x0, y0, z1)],
                [c(x1, y1, z0), c(x1, y1, z1), c(x1, y0, z1), c(x1, y0, z0)],
                [c(x0, y1, z1), c(x1, y1, z1), c(x1, y1, z0), c(x0, y1, z0)],
                [c(x0, y0, z0), c(x1, y0, z0), c(x1, y0, z1), c(x0, y0, z1)],
            ];
            for (k, quad) in quads.into_iter().enumerate() {
                faces.push(Face3 { quad, color, output: output && k == 0, uv: full, edges: 0b1111 });
            }
        }
        // Formes rondes (troncs, feuillages, pots…) : facettes sans contour.
        for (quad, color) in self.curved(beat) {
            faces.push(Face3 { quad: quad.map(|p| self.world(p)), color, output: false, uv: full, edges: 0 });
        }
        faces
    }

    /// Enceintes de sound system : caisson et façade (bouches de pavillons en retrait, en marches
    /// pour l'évasement). Les haut-parleurs ronds sont dans `curved`.
    fn speaker_blocks(&self, _beat: f32) -> Vec<Block> {
        let [w, h, d] = self.size;
        let (hw, hd) = (w / 2.0, d / 2.0);
        let dark = [14, 14, 16];
        let inner = [26, 26, 30];
        let t = 0.025;
        let mut b = vec![([-hw, 0.0, -hd + t], [hw, h, hd], self.color, false)];
        // Bouche de pavillon : cadre de la façade autour d'un creux qui s'évase vers l'avant.
        let mouth = |b: &mut Vec<Block>, x0: f32, y0: f32, x1: f32, y1: f32| {
            let steps = 3;
            for k in 0..steps {
                let f = k as f32 / steps as f32;
                let (ix, iy) = ((x1 - x0) * 0.12 * f, (y1 - y0) * 0.12 * f);
                let z0 = -hd + t + 0.04 * k as f32;
                let col = if k == 0 { dark } else { inner };
                // Quatre bords du creux à cette profondeur.
                let e = 0.02;
                b.push(([x0 + ix, y0 + iy, z0], [x0 + ix + e, y1 - iy, z0 + 0.04], col, false));
                b.push(([x1 - ix - e, y0 + iy, z0], [x1 - ix, y1 - iy, z0 + 0.04], col, false));
                b.push(([x0 + ix, y0 + iy, z0], [x1 - ix, y0 + iy + e, z0 + 0.04], col, false));
                b.push(([x0 + ix, y1 - iy - e, z0], [x1 - ix, y1 - iy, z0 + 0.04], col, false));
            }
            // Fond du pavillon.
            let (ix, iy) = ((x1 - x0) * 0.36, (y1 - y0) * 0.36);
            b.push(([x0 + ix, y0 + iy, -hd + t + 0.12], [x1 - ix, y1 - iy, -hd + t + 0.13], dark, false));
        };
        // Cadre de façade (le reste de la face avant).
        let face = |b: &mut Vec<Block>, holes: &[(f32, f32, f32, f32)]| {
            let _ = holes;
            b.push(([-hw, 0.0, -hd], [hw, 0.03, -hd + t], self.color, false));
            b.push(([-hw, h - 0.03, -hd], [hw, h, -hd + t], self.color, false));
            b.push(([-hw, 0.0, -hd], [-hw + 0.03, h, -hd + t], self.color, false));
            b.push(([hw - 0.03, 0.0, -hd], [hw, h, -hd + t], self.color, false));
        };
        match self.kind {
            SurfaceKind::InfraMth => {
                // Grande fente en bas (sortie du pavillon replié), façade pleine au-dessus.
                let slot = (h * 0.32).max(0.15);
                mouth(&mut b, -hw + 0.05, 0.05, hw - 0.05, slot);
                b.push(([-hw, slot, -hd], [hw, h, -hd + t], shade(self.color, 1.08), false));
                face(&mut b, &[]);
            }
            SurfaceKind::SuperScoop => {
                // Scoop : marches qui descendent en s'avançant sous le haut-parleur (la courbe).
                let n = 7;
                let top = h * 0.5;
                for k in 0..n {
                    let f = (k as f32 + 1.0) / n as f32;
                    let y = top * (1.0 - f);
                    let z = -hd + t + d * 0.55 * (1.0 - (f * std::f32::consts::FRAC_PI_2).sin());
                    b.push(([-hw + 0.04, y, z], [hw - 0.04, y + top / n as f32 + 0.005, hd - 0.05], inner, false));
                }
                b.push(([-hw, top, -hd], [hw, h, -hd + t], shade(self.color, 1.08), false));
                b.push(([-hw, 0.0, -hd], [-hw + 0.04, top, hd], self.color, false));
                b.push(([hw - 0.04, 0.0, -hd], [hw, top, hd], self.color, false));
            }
            SurfaceKind::CuboKick => {
                mouth(&mut b, -hw + 0.04, 0.04, hw - 0.04, h - 0.04);
                face(&mut b, &[]);
            }
            SurfaceKind::Mt130 => {
                // Deux pavillons médium côte à côte, le pavillon d'aigus au-dessus.
                let split = h * 0.62;
                mouth(&mut b, -hw + 0.03, 0.03, -0.01, split);
                mouth(&mut b, 0.01, 0.03, hw - 0.03, split);
                mouth(&mut b, -hw * 0.75, split + 0.03, hw * 0.75, h - 0.03);
                b.push(([-hw, split, -hd], [-hw * 0.75, h, -hd + t], self.color, false));
                b.push(([hw * 0.75, split, -hd], [hw, h, -hd + t], self.color, false));
                face(&mut b, &[]);
            }
            _ => {}
        }
        b
    }

    /// Pierres du mur, en rangs décalés, de tailles et de teintes variées, sur un fond de joints.
    fn stone_blocks(&self) -> Vec<Block> {
        let [w, h, d] = self.size;
        let (hw, hd) = (w / 2.0, d / 2.0);
        let mut b = vec![([-hw + 0.01, 0.0, -hd * 0.6], [hw - 0.01, h - 0.01, hd], shade(self.color, 0.45), false)];
        let mut y = 0.0;
        let mut row = 0u32;
        while y < h - 0.01 && b.len() < 900 {
            let rh = (0.17 + 0.09 * hash01(self.id, row, 1)).min(h - y);
            let mut x = -hw - 0.25 * hash01(self.id, row, 2) * if row % 2 == 0 { 1.0 } else { 0.0 };
            let mut k = 0u32;
            while x < hw - 0.01 {
                let r = |salt: u32| hash01(self.id, row * 997 + k, salt);
                let sw = 0.24 + 0.3 * r(3);
                let (x0, x1) = (x.max(-hw), (x + sw).min(hw));
                let gap = 0.012;
                let out = 0.015 + 0.03 * r(4);
                let tint = 0.72 + 0.42 * r(5);
                let warm = (r(6) - 0.5) * 18.0;
                let c = self.color;
                let color = [
                    (c[0] as f32 * tint + warm).clamp(0.0, 255.0) as u8,
                    (c[1] as f32 * tint).clamp(0.0, 255.0) as u8,
                    (c[2] as f32 * tint - warm).clamp(0.0, 255.0) as u8,
                ];
                if x1 - x0 > 0.03 {
                    b.push(([x0 + gap, y + gap, -hd - out], [x1 - gap, y + rh - gap, hd * 0.5], color, false));
                }
                x += sw;
                k += 1;
            }
            y += rh;
            row += 1;
        }
        b
    }

    /// Facettes des formes rondes, en coordonnées locales (le bas de l'objet en y = 0).
    fn curved(&self, beat: f32) -> Vec<([[f32; 3]; 4], [u8; 3])> {
        let [w, h, d] = self.size;
        let mut q = Vec::new();
        let id = self.id;
        match self.kind {
            SurfaceKind::Tree => {
                let bark = [96, 66, 42];
                tube(&mut q, [0.0, 0.0, 0.0], [0.0, h * 0.5, 0.0], w * 0.07, w * 0.045, 10, bark);
                // Branches qui partent du tronc vers le feuillage.
                for k in 0..3 {
                    let a = k as f32 * 2.1 + hash01(id, k, 9) * 0.6;
                    tube(&mut q, [0.0, h * 0.38, 0.0], [a.sin() * w * 0.22, h * 0.58, a.cos() * d * 0.22], w * 0.03, w * 0.015, 6, bark);
                }
                let blobs = [([0.0, 0.66, 0.0], [0.46, 0.3, 0.46]), ([-0.2, 0.55, 0.12], [0.3, 0.2, 0.3]),
                             ([0.22, 0.58, -0.1], [0.3, 0.21, 0.3]), ([0.05, 0.84, 0.05], [0.28, 0.16, 0.28])];
                for (k, (c, r)) in blobs.iter().enumerate() {
                    let col = shade(self.color, 0.85 + 0.3 * hash01(id, k as u32, 3));
                    blob(&mut q, [c[0] * w, c[1] * h, c[2] * d], [r[0] * w, r[1] * h, r[2] * d], col, (id, k as u32, 0.18));
                }
            }
            SurfaceKind::Pine => {
                tube(&mut q, [0.0, 0.0, 0.0], [0.0, h * 0.2, 0.0], w * 0.06, w * 0.05, 8, [90, 62, 40]);
                for (k, (y0, r, len)) in [(0.12f32, 0.5f32, 0.42f32), (0.38, 0.4, 0.36), (0.6, 0.29, 0.4)].iter().enumerate() {
                    let col = shade(self.color, 0.85 + 0.12 * k as f32);
                    tube(&mut q, [0.0, h * y0, 0.0], [0.0, h * (y0 + len), 0.0], w * r, 0.0, 14, col);
                    disc(&mut q, [0.0, h * y0, 0.0], w * r, 14, shade(col, 0.6));
                }
            }
            SurfaceKind::Plant => {
                let pot_h = h * 0.32;
                tube(&mut q, [0.0, 0.0, 0.0], [0.0, pot_h, 0.0], w * 0.3, w * 0.4, 14, [176, 96, 62]);
                disc(&mut q, [0.0, pot_h * 0.94, 0.0], w * 0.38, 14, [60, 42, 30]);
                // Feuilles en lames qui s'ouvrent vers le haut.
                for k in 0..9 {
                    let a = k as f32 * 2.4 + hash01(id, k, 1);
                    let spread = 0.15 + 0.4 * hash01(id, k, 2);
                    let tip = [a.sin() * w * spread, h * (0.75 + 0.25 * hash01(id, k, 3)), a.cos() * d * spread];
                    tube(&mut q, [0.0, pot_h * 0.95, 0.0], tip, w * 0.06, 0.0, 5, shade(self.color, 0.8 + 0.4 * hash01(id, k, 4)));
                }
            }
            SurfaceKind::Pillar => {
                let k = (h * 0.06).clamp(0.05, 0.3);
                tube(&mut q, [0.0, k, 0.0], [0.0, h - k, 0.0], w * 0.4, w * 0.36, 18, self.color);
            }
            SurfaceKind::Lamp => {
                let metal = [60, 60, 66];
                tube(&mut q, [0.0, 0.0, 0.0], [0.0, 0.03, 0.0], w * 0.4, w * 0.4, 16, metal);
                disc(&mut q, [0.0, 0.03, 0.0], w * 0.4, 16, metal);
                tube(&mut q, [0.0, 0.03, 0.0], [0.0, h * 0.82, 0.0], 0.015, 0.015, 6, metal);
                tube(&mut q, [0.0, h * 0.72, 0.0], [0.0, h, 0.0], w * 0.5, w * 0.32, 16, self.color);
                blob(&mut q, [0.0, h * 0.78, 0.0], [w * 0.1; 3], [255, 244, 210], (id, 0, 0.0));
            }
            SurfaceKind::SuperScoop | SurfaceKind::CuboKick => {
                // Haut-parleur vu de face : saladier et cône, qui avance sur les temps (le kick).
                let kick = 0.03 * (-(beat.fract()) * 7.0).exp();
                let [_, _, dd] = self.size;
                let (cy, r, z) = if self.kind == SurfaceKind::SuperScoop {
                    (h * 0.75, (w.min(h * 0.5) * 0.4).max(0.05), -dd / 2.0 + 0.03)
                } else {
                    (h * 0.5, (w.min(h) * 0.3).max(0.05), -dd / 2.0 + 0.16)
                };
                let n = 24;
                let ring = |rr: f32, zz: f32, k: usize| {
                    let a = k as f32 / n as f32 * std::f32::consts::TAU;
                    [a.cos() * rr, cy + a.sin() * rr, zz]
                };
                for k in 0..n {
                    // Suspension (anneau clair), cône sombre jusqu'au cache-noyau.
                    q.push(([ring(r, z - 0.005, k), ring(r, z - 0.005, k + 1), ring(r * 0.88, z - 0.01 - kick * 0.5, k + 1), ring(r * 0.88, z - 0.01 - kick * 0.5, k)], [60, 60, 66]));
                    q.push(([ring(r * 0.88, z - 0.01 - kick * 0.5, k), ring(r * 0.88, z - 0.01 - kick * 0.5, k + 1), ring(r * 0.25, z + 0.04 - kick, k + 1), ring(r * 0.25, z + 0.04 - kick, k)], [20, 20, 24]));
                    q.push(([ring(r * 0.25, z + 0.04 - kick, k), ring(r * 0.25, z + 0.04 - kick, k + 1), [0.0, cy, z + 0.02 - kick], [0.0, cy, z + 0.02 - kick]], [40, 40, 46]));
                }
            }
            SurfaceKind::Rock => {
                blob(&mut q, [0.0, h * 0.45, 0.0], [w * 0.5, h * 0.55, d * 0.5], self.color, (id, 0, 0.3));
            }
            _ => {}
        }
        q
    }

    /// Panneaux en coordonnées locales : le centre devant, les bords derrière, en V.
    fn panel_shapes(&self) -> Vec<Panel> {
        let p = &self.panels;
        let n = p.count.clamp(1, 60) as usize;
        let [w, h, _] = self.size;
        let step = w / n as f32;
        let pw = step * (1.0 + p.overlap.clamp(0.0, 2.0));
        let c = (n as f32 - 1.0) / 2.0;
        let lerp = |a: u8, b: u8, t: f32| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        (0..n)
            .map(|i| {
                let side = (i as f32 - c).signum() * if (i as f32 - c).abs() < 0.01 { 0.0 } else { 1.0 };
                let rank = if c > 0.0 { (i as f32 - c).abs() / c } else { 0.0 };
                let height = h * (p.low + (1.0 - p.low) * rank.powf(1.5));
                let cx = -w / 2.0 + step * (i as f32 + 0.5);
                let phase = i as f32 * 1.7;
                // Sommet arrondi, qui part en flamme vers l'extérieur sur les panneaux des bords.
                let cap = (pw * 0.6).min(height * 0.5);
                let rows_n = ((height / 0.08).ceil() as usize).max(4);
                let rows = (0..=rows_n)
                    .map(|k| {
                        let y = height * k as f32 / rows_n as f32;
                        let wave = p.wave * (y / 0.55 * std::f32::consts::TAU + phase).sin();
                        let (f, shift) = if y > height - cap {
                            let t = (y - (height - cap)) / cap;
                            ((1.0 - t * t).max(0.0).sqrt(), side * pw * 0.35 * rank * rank * t)
                        } else {
                            (1.0, 0.0)
                        };
                        (y, cx - pw / 2.0 * f + wave + shift, cx + pw / 2.0 * f + wave + shift)
                    })
                    .collect();
                Panel {
                    rows,
                    z: (i as f32 - c).abs().round() * p.gap,
                    // Le jaune du centre tient plus longtemps avant de virer au rouge.
                    color: [0, 1, 2].map(|k| lerp(p.inner[k], p.outer[k], rank.powf(1.4))),
                    side,
                    rank,
                }
            })
            .collect()
    }

    fn panel_faces(&self) -> Vec<Face3> {
        let [w, h, _] = self.size;
        let [u0, v0, u1, v1] = self.crop;
        let uv = |x: f32, y: f32| {
            let (s, t) = ((x / w.max(0.01) + 0.5).clamp(0.0, 1.0), (1.0 - y / h.max(0.01)).clamp(0.0, 1.0));
            [u0 + s * (u1 - u0), v0 + t * (v1 - v0)]
        };
        let mut faces = Vec::new();
        for panel in self.panel_shapes() {
            let last = panel.rows.len() - 2;
            for (k, r) in panel.rows.windows(2).enumerate() {
                let ((ya, la, ra), (yb, lb, rb)) = (r[0], r[1]);
                let local = [[lb, yb, panel.z], [rb, yb, panel.z], [ra, ya, panel.z], [la, ya, panel.z]];
                let mut edges = 0b1010;
                if k == last {
                    edges |= 0b0001;
                }
                if k == 0 {
                    edges |= 0b0100;
                }
                faces.push(Face3 {
                    quad: local.map(|q| self.world(q)),
                    color: panel.color,
                    output: self.show_output,
                    uv: local.map(|q| uv(q[0], q[1])),
                    edges,
                });
            }
        }
        // Soleil à rayons, posé devant le panneau du centre.
        let p = &self.panels;
        if p.sun > 0.01 {
            let r = p.sun / 2.0;
            let center_h = h * p.low;
            let (cx, cy, z) = (0.0, (center_h - r * 0.75).max(r), -p.gap);
            let n = 32;
            let pt = |k: usize| {
                let a = k as f32 / n as f32 * std::f32::consts::TAU;
                let rr = if k % 2 == 0 { r } else { r * 0.8 };
                [cx + a.sin() * rr, cy + a.cos() * rr, z]
            };
            for k in 0..n {
                let local = [pt(k), pt(k + 1), [cx, cy, z], [cx, cy, z]];
                faces.push(Face3 {
                    quad: local.map(|q| self.world(q)),
                    color: p.sun_color,
                    output: false,
                    uv: local.map(|q| uv(q[0], q[1])),
                    edges: 0b0001,
                });
            }
        }
        faces
    }

    /// Soleil à rayons, à plat face à l'avant : le bas du disque à la position de l'objet.
    fn sun_faces(&self) -> Vec<Face3> {
        let d = self.size[0].max(0.05);
        let r = d / 2.0;
        let (cx, cy) = (0.0, r);
        let [u0, v0, u1, v1] = self.crop;
        let uv = |x: f32, y: f32| {
            let (s, t) = ((x / d + 0.5).clamp(0.0, 1.0), (1.0 - y / d).clamp(0.0, 1.0));
            [u0 + s * (u1 - u0), v0 + t * (v1 - v0)]
        };
        let n = 32;
        let pt = |k: usize| {
            let a = k as f32 / n as f32 * std::f32::consts::TAU;
            let rr = if k % 2 == 0 { r } else { r * 0.8 };
            [cx + a.sin() * rr, cy + a.cos() * rr, 0.0]
        };
        (0..n)
            .map(|k| {
                let local = [pt(k), pt(k + 1), [cx, cy, 0.0], [cx, cy, 0.0]];
                Face3 {
                    quad: local.map(|q| self.world(q)),
                    color: self.color,
                    output: self.show_output,
                    uv: local.map(|q| uv(q[0], q[1])),
                    edges: 0b0001,
                }
            })
            .collect()
    }

    /// Tracés des bandes LED entre les panneaux : derrière le bord extérieur de chaque panneau
    /// (deux bords pour celui du centre), au milieu de l'écart avec la couche suivante.
    /// Chaque tracé vient avec son côté (-1 : gauche, 1 : droite) ; de gauche à droite.
    pub fn panel_led_paths(&self) -> Vec<(f32, Vec<[f32; 3]>)> {
        let gap = self.panels.gap;
        let mut paths = Vec::new();
        for panel in self.panel_shapes() {
            if panel.rank >= 0.999 {
                continue;
            }
            let sides: &[f32] = if panel.side == 0.0 { &[-1.0, 1.0] } else { std::slice::from_ref(&panel.side) };
            for &side in sides {
                let pts: Vec<[f32; 3]> = panel
                    .rows
                    .iter()
                    // On s'arrête avant que le sommet ne se referme.
                    .take_while(|r| (r.2 - r.1) > 0.4 * (panel.rows[0].2 - panel.rows[0].1))
                    .map(|&(y, l, r)| {
                        let x = if side > 0.0 { r - 0.03 } else { l + 0.03 };
                        self.world([x, y.max(0.03), panel.z + gap / 2.0])
                    })
                    .collect();
                if pts.len() >= 2 {
                    paths.push((side, pts));
                }
            }
        }
        paths
    }

    /// Pavés (coin bas, coin haut, couleur, façade qui affiche l'image) en coordonnées locales.
    fn blocks(&self, beat: f32) -> Vec<([f32; 3], [f32; 3], [u8; 3], bool)> {
        let [w, h, d] = self.size;
        let (hw, hd) = (w / 2.0, d / 2.0);
        match self.kind {
            SurfaceKind::Screen | SurfaceKind::Panels | SurfaceKind::Sun => Vec::new(),
            // Formes rondes : voir `curved`.
            SurfaceKind::Tree | SurfaceKind::Pine | SurfaceKind::Plant | SurfaceKind::Lamp | SurfaceKind::Rock => Vec::new(),
            SurfaceKind::Pillar => {
                // Base et chapiteau carrés ; le fût rond est dans `curved`.
                let k = (h * 0.06).clamp(0.05, 0.3);
                vec![([-hw, 0.0, -hd], [hw, k, hd], self.color, false), ([-hw, h - k, -hd], [hw, h, hd], self.color, false)]
            }
            SurfaceKind::StoneWall => self.stone_blocks(),
            SurfaceKind::Rug => {
                let t = h.clamp(0.005, 0.05);
                let dark = shade(self.color, 0.55);
                let light = shade(self.color, 1.35);
                let mut b = vec![
                    ([-hw, 0.0, -hd], [hw, t, hd], dark, false),
                    ([-hw + 0.12, t, -hd + 0.12], [hw - 0.12, t + 0.002, hd - 0.12], self.color, false),
                    ([-w * 0.15, t + 0.002, -d * 0.15], [w * 0.15, t + 0.004, d * 0.15], light, false),
                ];
                // Franges aux deux bouts.
                let n = ((d / 0.05) as usize).clamp(2, 200);
                for i in 0..n {
                    let z = -hd + d * (i as f32 + 0.5) / n as f32;
                    for x in [-hw - 0.06, hw] {
                        b.push(([x, 0.0, z - 0.006], [x + 0.06, 0.004, z + 0.006], [225, 215, 190], false));
                    }
                }
                b
            }
            SurfaceKind::Table => {
                let (t, leg, ins) = (0.04, 0.05, 0.06);
                let mut b = vec![([-hw, h - t, -hd], [hw, h, hd], self.color, false)];
                for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    let (cx, cz) = (x * (hw - ins), z * (hd - ins));
                    b.push(([cx - leg / 2.0, 0.0, cz - leg / 2.0], [cx + leg / 2.0, h - t, cz + leg / 2.0], shade(self.color, 0.8), false));
                }
                b
            }
            SurfaceKind::Chair => {
                // Assise à mi-hauteur, dossier derrière (+z) : la chaise regarde vers l'avant.
                let seat = (h * 0.5).min(0.47);
                let (t, leg) = (0.04, 0.035);
                let leg_c = shade(self.color, 0.8);
                let mut b = vec![([-hw, seat - t, -hd], [hw, seat, hd], self.color, false)];
                for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    let (cx, cz) = (x * (hw - leg), z * (hd - leg));
                    let top = if z > 0.0 { h } else { seat - t };
                    b.push(([cx - leg / 2.0, 0.0, cz - leg / 2.0], [cx + leg / 2.0, top, cz + leg / 2.0], leg_c, false));
                }
                b.push(([-hw + leg, h - (h - seat) * 0.45, hd - leg - 0.01], [hw - leg, h - 0.02, hd - leg + 0.01], self.color, false));
                b
            }
            SurfaceKind::Sofa => {
                let base = h * 0.2;
                let seat = h * 0.5;
                let (arm, back) = ((w * 0.09).clamp(0.1, 0.25), (d * 0.22).clamp(0.12, 0.3));
                let cushion = shade(self.color, 1.15);
                let mut b = vec![
                    ([-hw, 0.0, -hd], [hw, base, hd], shade(self.color, 0.6), false),
                    ([-hw, base, -hd], [hw, seat - 0.12, hd], self.color, false),
                    ([-hw, base, hd - back], [hw, h, hd], self.color, false),
                    ([-hw, base, -hd], [-hw + arm, seat + 0.18, hd], self.color, false),
                    ([hw - arm, base, -hd], [hw, seat + 0.18, hd], self.color, false),
                ];
                // Coussins d'assise.
                let n = if w > 1.6 { 3 } else { 2 };
                let inner = w - 2.0 * arm;
                for i in 0..n {
                    let x0 = -hw + arm + inner * i as f32 / n as f32 + 0.01;
                    let x1 = -hw + arm + inner * (i + 1) as f32 / n as f32 - 0.01;
                    b.push(([x0, seat - 0.12, -hd + 0.02], [x1, seat, hd - back], cushion, false));
                }
                b
            }
            SurfaceKind::Bar => {
                let top = 0.05;
                let wood = [110, 75, 45];
                vec![
                    ([-hw, 0.0, -hd + 0.05], [hw, h - top, hd], self.color, false),
                    ([-hw - 0.05, h - top, -hd - 0.08], [hw + 0.05, h, hd + 0.05], wood, false),
                    ([-hw, 0.22, -hd - 0.12], [hw, 0.25, -hd - 0.09], [170, 170, 175], false),
                    ([-hw, 0.0, -hd], [hw, 0.08, -hd + 0.05], shade(self.color, 0.6), false),
                ]
            }
            SurfaceKind::InfraMth | SurfaceKind::SuperScoop | SurfaceKind::CuboKick | SurfaceKind::Mt130 => self.speaker_blocks(beat),
            SurfaceKind::Fence => {
                let mut b = Vec::new();
                let n = ((w / 1.0).ceil() as usize).max(1);
                let post = 0.08;
                for i in 0..=n {
                    let x = -hw + w * i as f32 / n as f32;
                    b.push(([x - post / 2.0, 0.0, -post / 2.0], [x + post / 2.0, h, post / 2.0], shade(self.color, 0.85), false));
                }
                for y in [h * 0.35, h * 0.8] {
                    b.push(([-hw, y - 0.05, -post / 2.0 - 0.02], [hw, y + 0.05, -post / 2.0], self.color, false));
                }
                b
            }
            SurfaceKind::Box | SurfaceKind::Stage => vec![([-hw, 0.0, -hd], [hw, h, hd], self.color, self.show_output)],
            SurfaceKind::Booth => {
                let t = 0.04;
                let dark = [28, 28, 32];
                let mut b = vec![
                    // Façade, côtés, plateau.
                    ([-hw, 0.0, -hd], [hw, h, -hd + t], self.color, self.show_output),
                    ([-hw, 0.0, -hd + t], [-hw + t, h, hd], self.color, false),
                    ([hw - t, 0.0, -hd + t], [hw, h, hd], self.color, false),
                    ([-hw - 0.03, h, -hd - 0.03], [hw + 0.03, h + t, hd], [45, 45, 50], false),
                ];
                // Deux platines et une table de mixage.
                let top = h + t;
                for x in [-w * 0.28, w * 0.28] {
                    b.push(([x - 0.17, top, -0.12], [x + 0.17, top + 0.05, 0.18], dark, false));
                }
                b.push(([-0.13, top, -0.12], [0.13, top + 0.08, 0.2], [55, 55, 62], false));
                if self.dj {
                    b.extend(dj_blocks(hd + 0.35, beat));
                }
                b
            }
            SurfaceKind::Projector => {
                // Boîtier et objectif (sur la face avant).
                let lens = (h.min(w) * 0.3).max(0.03);
                vec![
                    ([-hw, 0.0, -hd], [hw, h, hd], self.color, false),
                    ([-lens, h * 0.5 - lens, -hd - 0.04], [lens, h * 0.5 + lens, -hd], [20, 20, 24], false),
                ]
            }
            SurfaceKind::Sub => {
                // Caisson, façade, deux haut-parleurs qui avancent sur les temps (le kick).
                let kick = 0.035 * (-(beat.fract()) * 7.0).exp();
                let dark = [18, 18, 20];
                let mut b = vec![([-hw, 0.0, -hd], [hw, h, hd], self.color, false)];
                for k in 0..2 {
                    let y0 = h * (0.08 + 0.48 * k as f32);
                    let s = (w.min(h * 0.46) * 0.42).min(hw * 0.8);
                    b.push(([-s, y0, -hd - 0.01 - kick], [s, y0 + 2.0 * s.min(h * 0.21), -hd], dark, false));
                }
                b
            }
            SurfaceKind::Top => {
                // Pied, enceinte, pavillon d'aigus et haut-parleur de grave.
                let y0 = self.stand.max(0.0);
                let pole = 0.025;
                let dark = [18, 18, 20];
                vec![
                    ([-pole, 0.0, -pole], [pole, y0, pole], [90, 90, 96], false),
                    ([-hw * 0.9, 0.0, -hd * 0.9], [hw * 0.9, 0.03, hd * 0.9], [90, 90, 96], false),
                    ([-hw, y0, -hd], [hw, y0 + h, hd], self.color, false),
                    ([-hw * 0.6, y0 + h * 0.62, -hd - 0.01], [hw * 0.6, y0 + h * 0.9, -hd], dark, false),
                    ([-hw * 0.7, y0 + h * 0.08, -hd - 0.01], [hw * 0.7, y0 + h * 0.55, -hd], dark, false),
                ]
            }
            SurfaceKind::Truss => {
                // Treillis : 4 membrures par tour et pour la poutre, des barreaux tous les 50 cm.
                let sec = d.clamp(0.15, 0.6);
                let (c, t) = (sec / 2.0, 0.025);
                let col = self.color;
                let mut b = Vec::new();
                let segment = |a: [f32; 3], len: f32, axis: usize, b: &mut Vec<Block>| {
                    // Quatre membrures parallèles à `axis`, autour de l'axe passant par `a`.
                    let others: Vec<usize> = (0..3).filter(|&k| k != axis).collect();
                    for (s0, s1) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                        let mut lo = a;
                        let mut hi = a;
                        hi[axis] += len;
                        for (k, sg) in others.iter().zip([s0, s1]) {
                            lo[*k] += sg * c - t;
                            hi[*k] += sg * c + t;
                        }
                        b.push((lo, hi, col, false));
                    }
                    // Barreaux.
                    let n = (len / 0.5).floor() as usize;
                    for i in 0..=n {
                        let p = (i as f32 * 0.5).min(len);
                        for (k_bar, k_off) in [(others[0], others[1]), (others[1], others[0])] {
                            for sg in [-1.0f32, 1.0] {
                                let mut lo = a;
                                let mut hi = a;
                                lo[axis] += p - t;
                                hi[axis] += p + t;
                                lo[k_bar] -= c;
                                hi[k_bar] += c;
                                lo[k_off] += sg * c - t;
                                hi[k_off] += sg * c + t;
                                b.push((lo, hi, col, false));
                            }
                        }
                    }
                };
                // Deux tours (verticales, axe Y) et la poutre (axe X) posée dessus.
                segment([-hw + c, 0.0, 0.0], h - sec, 1, &mut b);
                segment([hw - c, 0.0, 0.0], h - sec, 1, &mut b);
                segment([-hw, h - c, 0.0], w, 0, &mut b);
                b
            }
            SurfaceKind::Crowd => {
                // Grille irrégulière : chacun sa place, sa taille, ses couleurs et son décalage.
                let n = self.people.clamp(1, 400) as usize;
                let cols = ((n as f32 * w / d.max(0.1)).sqrt().ceil() as usize).max(1);
                let rows = n.div_ceil(cols);
                let mut b = Vec::new();
                for k in 0..n {
                    let r = |salt: u32| hash01(self.id, k as u32, salt);
                    let (c, row) = (k % cols, k / cols);
                    let x = -hw + w * (c as f32 + 0.25 + 0.5 * r(1)) / cols as f32;
                    let z = -hd + d * (row as f32 + 0.25 + 0.5 * r(2)) / rows as f32;
                    let dancer = Dancer {
                        x,
                        z,
                        scale: h / 1.75 * (0.9 + 0.18 * r(3)),
                        phase: r(4),
                        energy: self.dance * (0.6 + 0.4 * r(5)),
                        shirt: CLOTHES[(r(6) * CLOTHES.len() as f32) as usize % CLOTHES.len()],
                        skin: SKINS[(r(7) * SKINS.len() as f32) as usize % SKINS.len()],
                        arms_up: r(8) < 0.45,
                    };
                    b.extend(dancer.blocks(beat));
                }
                b
            }
        }
    }

    fn world(&self, p: [f32; 3]) -> [f32; 3] {
        let q = mat_mul(&rotation(self.rot), p);
        [q[0] + self.pos[0], q[1] + self.pos[1], q[2] + self.pos[2]]
    }

    /// Objectif d'un vidéoprojecteur (dans la salle).
    pub fn lens(&self) -> [f32; 3] {
        self.world([0.0, self.size[1] * 0.5, -self.size[2] * 0.5 - 0.04])
    }

    /// Vidéoprojecteur : point de son image (0-1, y vers le bas) qui éclaire le point `p` de la
    /// salle ; aucun s'il est derrière l'objectif. `aspect` : largeur / hauteur de l'image.
    pub fn projected_uv(&self, p: [f32; 3], aspect: f32) -> Option<[f32; 2]> {
        let m = rotation(self.rot);
        let o = self.lens();
        let d = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
        // Rotation inverse (transposée) : repère du projecteur, qui regarde vers -Z.
        let l = [0, 1, 2].map(|i| m[0][i] * d[0] + m[1][i] * d[1] + m[2][i] * d[2]);
        if l[2] > -0.02 {
            return None;
        }
        let throw = self.throw.clamp(0.2, 10.0);
        let u = 0.5 + l[0] / -l[2] * throw;
        let v = 0.5 - l[1] / -l[2] * throw * aspect.max(0.1);
        Some([u, v])
    }

    /// Point de l'image de sortie (0-1) qui tombe, de face, sur un point de la salle.
    pub fn image_uv(&self, p: [f32; 3]) -> [f32; 2] {
        let m = rotation(self.rot);
        let d = [p[0] - self.pos[0], p[1] - self.pos[1], p[2] - self.pos[2]];
        // Rotation inverse (transposée).
        let l = [0, 1, 2].map(|i| m[0][i] * d[0] + m[1][i] * d[1] + m[2][i] * d[2]);
        let s = l[0] / self.size[0].max(1e-3) + 0.5;
        let t = 1.0 - l[1] / self.size[1].max(1e-3);
        let [u0, v0, u1, v1] = self.crop;
        [(u0 + s * (u1 - u0)).clamp(0.0, 1.0), (v0 + t * (v1 - v0)).clamp(0.0, 1.0)]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    /// L'image de la sortie, plaquée sur les LEDs.
    #[default]
    Video,
    /// Couleur dominante de la vidéo, lissée, sur tout le bandeau (éclairage d'ambiance).
    VideoAverage,
    /// Scénario qui fait jouer les groupes de bandeaux les uns avec les autres.
    Scenario,
    Solid,
    Rainbow,
    /// Un point qui parcourt chaque élément du début à la fin (sens du câblage).
    Chase,
    /// Un plan lumineux qui traverse la salle.
    SweepX,
    SweepY,
    SweepZ,
    /// Chaque élément d'une couleur, sa première LED en blanc.
    Identify,
    Off,
}

impl Source {
    pub const ALL: [Source; 11] = [
        Source::Video,
        Source::VideoAverage,
        Source::Scenario,
        Source::Solid,
        Source::Rainbow,
        Source::Chase,
        Source::SweepX,
        Source::SweepY,
        Source::SweepZ,
        Source::Identify,
        Source::Off,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Source::Video => "Image de la sortie (chaque LED à sa place)",
            Source::VideoAverage => "Couleur de la vidéo (ambiance)",
            Source::Scenario => "Scénario (les bandeaux jouent ensemble)",
            Source::Solid => "Couleur unie",
            Source::Rainbow => "Arc-en-ciel",
            Source::Chase => "Chenillard (sens du câblage)",
            Source::SweepX => "Balayage gauche → droite",
            Source::SweepY => "Balayage bas → haut",
            Source::SweepZ => "Balayage avant → fond",
            Source::Identify => "Identifier les éléments",
            Source::Off => "Noir",
        }
    }
}

/// Groupe de bandeaux : les éléments d'un groupe s'allument ensemble (ex. les deux chips
/// symétriques, gauche et droite).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LedGroup {
    pub id: u32,
    pub name: String,
    /// Effet propre au groupe de bandeaux (aucun : l'effet général de l'onglet Sortie).
    pub effect: Option<GroupEffect>,
}

impl Default for LedGroup {
    fn default() -> Self {
        Self { id: 1, name: "Groupe 1".into(), effect: None }
    }
}

/// Réaction des LEDs au son (onglet Rythme : micro, carte son, ou tempo tapé).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundReact {
    /// La luminosité suit le volume (0 : pas du tout, 1 : entièrement).
    pub follow: f32,
    /// Flash sur les temps : allumées sur le temps, puis elles retombent (0 à 1).
    pub flash: f32,
    /// Le kick seul (les coups de grosse caisse détectés, pas la ligne de basse) plutôt que
    /// tout le son.
    pub bass: bool,
    /// Réaction au son allumée (éteinte : le son n'agit plus, les réglages sont gardés).
    pub on: bool,
}

impl Default for SoundReact {
    fn default() -> Self {
        Self { follow: 0.0, flash: 0.0, bass: true, on: true }
    }
}

impl SoundReact {
    /// Facteur de luminosité pour ce niveau et cette enveloppe de temps.
    pub fn factor(&self, m: &Music) -> f32 {
        if !self.on {
            return 1.0;
        }
        // Kick seul : tout part des coups de grosse caisse (une ligne de basse, une voix ou une
        // caisse claire ne font rien). Sinon : le volume du son et les temps de l'onglet Rythme.
        let (lv, env) = if self.bass { (m.kick, m.kick) } else { (m.level, m.env) };
        let follow = 1.0 - self.follow.clamp(0.0, 1.0) * (1.0 - lv.clamp(0.0, 1.0));
        let flash = 1.0 - self.flash.clamp(0.0, 1.0) * (1.0 - env.clamp(0.0, 1.0));
        follow * flash
    }
}

/// Effet d'un groupe de bandeaux, à la place de l'effet général.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupEffect {
    pub source: Source,
    /// Scénario (si `source` est un scénario).
    pub scenario: ScenarioKind,
    /// Couleur (si `source` est une couleur unie).
    pub color: [u8; 3],
    /// Luminosité du groupe (0-1).
    pub brightness: f32,
    /// Réagit au son (réglages généraux de l'onglet Sortie).
    pub sound: bool,
    /// Sortie suivie (image, couleur de la vidéo) ; aucune : celle de l'effet général.
    pub output: Option<usize>,
    /// Palette du scénario du groupe (automatique : celle de l'effet général).
    pub palette: Palette,
    /// Réglages de l'effet du groupe (vitesse, taille, couleurs, miroir) : les siens.
    pub tune: Tune,
    /// Le groupe enchaîne des effets au hasard, sur les mesures (toutes les `chain_bars`).
    pub chain: bool,
    pub chain_bars: u32,
    /// Scénario musical du groupe (s'il est allumé : ses effets à lui pour chaque moment).
    pub show: crate::show::Show,
}

impl Default for GroupEffect {
    fn default() -> Self {
        Self {
            source: Source::Video,
            scenario: ScenarioKind::Wave,
            color: [255, 120, 0],
            brightness: 1.0,
            sound: true,
            output: None,
            palette: Palette::Auto,
            tune: Tune::default(),
            chain: false,
            chain_bars: 4,
            show: crate::show::Show::default(),
        }
    }
}

impl GroupEffect {
    /// Ce que le lecteur du groupe doit jouer : rien (un seul effet), un enchaînement au hasard
    /// sur les mesures, ou le scénario musical du groupe.
    pub fn program(&self) -> crate::show::Program<'_> {
        if self.source != Source::Scenario {
            crate::show::Program::Off
        } else if self.show.on {
            crate::show::Program::Show(&self.show)
        } else if self.chain {
            crate::show::Program::Random { bars: self.chain_bars.clamp(1, 64), fade: 1.0 }
        } else {
            crate::show::Program::Off
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScenarioKind {
    /// Les groupes s'allument l'un après l'autre.
    #[default]
    Sequence,
    /// Double battement de tous les groupes, et de temps en temps une vague groupe par groupe.
    HeartBeat,
    /// La luminosité ondule, décalée d'un groupe à l'autre.
    Wave,
    /// Même vague, couleurs qui tournent.
    WaveColors,
    /// Arc-en-ciel qui défile le long des bandeaux.
    Rainbow,
    /// Points lumineux qui serpentent d'un bandeau à l'autre.
    Comets,
    /// Étincelles blanches au hasard.
    Sparkles,
    /// Vumètre arc-en-ciel depuis le milieu des bandeaux, au son.
    Sound,
    /// Flammes qui montent du bas des bandeaux.
    Fire,
    /// Météore : tête brillante et traîne qui s'effiloche.
    Meteor,
    /// LEDs qui s'allument et s'éteignent doucement au hasard.
    Twinkle,
    /// Tout respire lentement.
    Breathe,
    /// Point qui fait l'aller-retour le long des bandeaux.
    Scanner,
    /// Une LED sur trois qui défile (enseigne de théâtre).
    TheaterChase,
    /// Ondes qui s'élargissent depuis un point au hasard.
    Ripple,
    /// Plasma : couleurs qui se mêlent en continu.
    Plasma,
    /// Dégradé de la palette qui défile.
    Gradient,
    /// Balles qui rebondissent dans les bandeaux.
    Bounce,
    /// Gouttes qui tombent du haut des bandeaux.
    Rain,
    /// Éclairs au hasard.
    Lightning,
    /// Flash blanc sur chaque temps.
    Strobe,
    /// Tout le bandeau pulse avec le son (ou le tempo).
    Pulse,
    /// Ciel étoilé : chaque LED est une étoile, plus ou moins brillante, qui scintille doucement.
    Stars,
    /// Une couleur remplit le bandeau, puis une autre la remplace.
    Wipe,
    /// Les LEDs s'allument une à une au hasard, puis s'éteignent de même.
    Dissolve,
    /// Vagues de lumière qui courent le long des bandeaux.
    Running,
    /// Rampes de lumière qui défilent.
    Saw,
    /// Un bloc vif court sur un fond de couleur.
    Chase,
    /// Toute l'installation change doucement de couleur.
    Colorloop,
    /// Chaque LED prend une couleur au hasard, qui change en fondu.
    Dynamic,
    /// Un segment qui tourne en s'allongeant et en se rétractant.
    Android,
    /// Voiles de lumière lents qui se croisent.
    Aurora,
    /// Houle bleu-vert en plusieurs couches, avec de l'écume.
    Pacifica,
    /// Arc-en-ciel dont la lumière ondule.
    Pride,
    /// Plusieurs points de couleur qui vont et viennent, chacun à sa cadence.
    Juggle,
    /// Un point qui se balance en laissant une traîne.
    Sinelon,
    /// Bandes de couleur qui pulsent sur chaque temps.
    Bpm,
    /// Gerbes d'étincelles qui éclatent, bandeau par bandeau.
    Fireworks,
    /// Grains qui sautent du bas des bandeaux, chacun à son heure.
    Popcorn,
    /// Une goutte gonfle en haut, tombe et éclabousse en bas.
    Drip,
    /// Chaque bandeau vacille comme une flamme, à sa façon.
    Candle,
    /// Dégradé qui défile, piqué d'éclats blancs.
    Glitter,
    /// Deux couleurs qui tournent en clignotant.
    Police,
    /// Des briques tombent et s'empilent, puis tout s'efface.
    Tetris,
    /// La lumière monte du bas, du rouge au blanc, puis redescend.
    Sunrise,
    /// Des paires d'yeux apparaissent, clignent et disparaissent.
    Eyes,
    /// Zones de couleur qui s'écoulent depuis le milieu des bandeaux.
    Flow,
    /// Un motif qui part dans un sens, ralentit et repart dans l'autre.
    Washer,
    /// Couleurs qui dérivent comme des nuages.
    Noise,
    /// Points régulièrement espacés qui grossissent et rétrécissent.
    Spots,
    /// Pluie de code : têtes claires et traînes qui s'effacent.
    Matrix,
    /// Une onde part du milieu des bandeaux à chaque temps.
    BeatWaves,
    /// Taches de lumière colorées qui se promènent et se croisent.
    Spotlights,
    /// Deux couleurs qui alternent d'une LED à l'autre, en fondu.
    Railway,
    /// Trois blocs de couleur qui se suivent.
    TriChase,
    /// Trois barres qui oscillent et se mélangent en se croisant.
    Oscillate,
    /// Rafale de flashs sur chaque temps.
    StrobeMega,
    /// Lueur changeante d'un écran de télé.
    Tv,
    /// Graves, médiums et aigus remplissent chacun le bandeau selon leur force, et se mélangent.
    FxEnergy,
    /// Barre qui monte avec les graves, éclats sur les aigus.
    FxPower,
    /// Chaque groupe s'allume selon la force de sa part du son, des graves aux aigus.
    FxMagnitude,
    /// Dégradé dont chaque zone suit sa fréquence : graves d'un bout, aigus de l'autre.
    FxWavelength,
    /// Une seule couleur pour tout : rouge des graves, vert des médiums, bleu des aigus.
    FxSpectrum,
    /// Le son défile depuis le milieu des bandeaux : on voit la seconde qui vient de passer.
    FxScroll,
    /// Chaque groupe est une colonne d'égaliseur, des graves aux aigus.
    FxEqualizer,
    /// Le bandeau est découpé en blocs, chacun suit une bande du son.
    FxBlocks,
    /// Une barre traverse le bandeau à chaque temps, dans un sens puis dans l'autre.
    FxBar,
    /// À chaque temps, une nouvelle couleur recouvre la précédente.
    FxMultiBar,
    /// Gouttes graves, médiums et aiguës, qui brillent avec leur part du son.
    FxRain,
    /// Flash sur chaque coup de grosse caisse, crépitement sur les aigus.
    FxStrobe,
    /// Un dégradé qui avance au pas du son : il s'arrête quand la musique s'arrête.
    FxMarching,
    /// Les couleurs coulent du milieu vers les bouts, poussées par le son.
    FxMelt,
    /// Bulles de couleur lentes, que le son remue.
    FxLava,
    /// Un point va et vient au pas du son et grossit avec les graves.
    FxScan,
    /// À chaque temps, une poignée de LEDs au hasard s'allume avec le son.
    FxPixels,
    /// Flammes qui montent avec les graves.
    FxFire,
    /// Tunnel : anneaux de lumière qui filent de l'entrée vers le fond, un par temps.
    TnRings,
    /// Tunnel : traits de lumière qui foncent vers le fond en accélérant.
    TnWarp,
    /// Tunnel : bras de lumière qui s'enroulent autour des arches en avançant.
    TnHelix,
    /// Tunnel : toutes les couleurs enroulées en spirale, qui tournent doucement.
    TnVortex,
    /// Tunnel : à chaque temps, une onde part de l'entrée et traverse tout le tunnel.
    TnShock,
    /// Tunnel : le son file vers le fond, graves aux pieds des arches et aigus au sommet.
    TnSound,
    /// Tunnel : les arches se remplissent des pieds au sommet, l'une après l'autre.
    TnGate,
    /// Tunnel : un mur de lumière fait l'aller-retour dans la profondeur.
    TnScan,
    /// Tunnel : damier de deux couleurs qui s'inverse à chaque temps.
    TnChecker,
    /// Tunnel : une couleur remplit le tunnel arche après arche, puis une autre la chasse.
    TnFill,
    /// Tunnel : houle lente de lumière et de couleurs le long du tunnel.
    TnTide,
    /// Tunnel : à chaque temps, les arches claquent l'une après l'autre jusqu'au fond.
    TnVolley,
}

impl ScenarioKind {
    pub const ALL: [ScenarioKind; 88] = [
        ScenarioKind::Sequence,
        ScenarioKind::HeartBeat,
        ScenarioKind::Wave,
        ScenarioKind::WaveColors,
        ScenarioKind::Rainbow,
        ScenarioKind::Comets,
        ScenarioKind::Sparkles,
        ScenarioKind::Sound,
        ScenarioKind::Fire,
        ScenarioKind::Meteor,
        ScenarioKind::Twinkle,
        ScenarioKind::Breathe,
        ScenarioKind::Scanner,
        ScenarioKind::TheaterChase,
        ScenarioKind::Ripple,
        ScenarioKind::Plasma,
        ScenarioKind::Gradient,
        ScenarioKind::Bounce,
        ScenarioKind::Rain,
        ScenarioKind::Lightning,
        ScenarioKind::Strobe,
        ScenarioKind::Pulse,
        ScenarioKind::Stars,
        ScenarioKind::Wipe,
        ScenarioKind::Dissolve,
        ScenarioKind::Running,
        ScenarioKind::Saw,
        ScenarioKind::Chase,
        ScenarioKind::Colorloop,
        ScenarioKind::Dynamic,
        ScenarioKind::Android,
        ScenarioKind::Aurora,
        ScenarioKind::Pacifica,
        ScenarioKind::Pride,
        ScenarioKind::Juggle,
        ScenarioKind::Sinelon,
        ScenarioKind::Bpm,
        ScenarioKind::Fireworks,
        ScenarioKind::Popcorn,
        ScenarioKind::Drip,
        ScenarioKind::Candle,
        ScenarioKind::Glitter,
        ScenarioKind::Police,
        ScenarioKind::Tetris,
        ScenarioKind::Sunrise,
        ScenarioKind::Eyes,
        ScenarioKind::Flow,
        ScenarioKind::Washer,
        ScenarioKind::Noise,
        ScenarioKind::Spots,
        ScenarioKind::Matrix,
        ScenarioKind::BeatWaves,
        ScenarioKind::Spotlights,
        ScenarioKind::Railway,
        ScenarioKind::TriChase,
        ScenarioKind::Oscillate,
        ScenarioKind::StrobeMega,
        ScenarioKind::Tv,
        ScenarioKind::FxEnergy,
        ScenarioKind::FxPower,
        ScenarioKind::FxMagnitude,
        ScenarioKind::FxWavelength,
        ScenarioKind::FxSpectrum,
        ScenarioKind::FxScroll,
        ScenarioKind::FxEqualizer,
        ScenarioKind::FxBlocks,
        ScenarioKind::FxBar,
        ScenarioKind::FxMultiBar,
        ScenarioKind::FxRain,
        ScenarioKind::FxStrobe,
        ScenarioKind::FxMarching,
        ScenarioKind::FxMelt,
        ScenarioKind::FxLava,
        ScenarioKind::FxScan,
        ScenarioKind::FxPixels,
        ScenarioKind::FxFire,
        ScenarioKind::TnRings,
        ScenarioKind::TnWarp,
        ScenarioKind::TnHelix,
        ScenarioKind::TnVortex,
        ScenarioKind::TnShock,
        ScenarioKind::TnSound,
        ScenarioKind::TnGate,
        ScenarioKind::TnScan,
        ScenarioKind::TnChecker,
        ScenarioKind::TnFill,
        ScenarioKind::TnTide,
        ScenarioKind::TnVolley,
    ];

    /// Effets pensés pour un tunnel : ils se jouent dans la profondeur de l'installation et
    /// autour des arches, d'après la place réelle des LEDs (pas d'après les groupes).
    pub fn tunnel(self) -> bool {
        use ScenarioKind as K;
        matches!(
            self,
            K::TnRings | K::TnWarp | K::TnHelix | K::TnVortex | K::TnShock | K::TnSound | K::TnGate | K::TnScan | K::TnChecker | K::TnFill | K::TnTide | K::TnVolley
        )
    }

    /// Effets qui clignotent fort : jamais tirés au hasard par l'enchaînement.
    pub fn harsh(self) -> bool {
        matches!(self, ScenarioKind::Strobe | ScenarioKind::Lightning | ScenarioKind::StrobeMega | ScenarioKind::Police | ScenarioKind::FxStrobe)
    }

    pub fn name(self) -> &'static str {
        match self {
            ScenarioKind::Sequence => "Allumage (l'un après l'autre)",
            ScenarioKind::HeartBeat => "Battement de cœur",
            ScenarioKind::Wave => "Vague",
            ScenarioKind::WaveColors => "Vague de couleurs",
            ScenarioKind::Rainbow => "Arc-en-ciel",
            ScenarioKind::Comets => "Comètes (de bandeau en bandeau)",
            ScenarioKind::Sparkles => "Étincelles",
            ScenarioKind::Sound => "Vumètre (son)",
            ScenarioKind::Fire => "Feu",
            ScenarioKind::Meteor => "Météore",
            ScenarioKind::Twinkle => "Scintillement",
            ScenarioKind::Breathe => "Respiration",
            ScenarioKind::Scanner => "Scanner (va-et-vient)",
            ScenarioKind::TheaterChase => "Chenillard théâtre",
            ScenarioKind::Ripple => "Ondes",
            ScenarioKind::Plasma => "Plasma",
            ScenarioKind::Gradient => "Dégradé défilant",
            ScenarioKind::Bounce => "Balles rebondissantes",
            ScenarioKind::Rain => "Pluie",
            ScenarioKind::Lightning => "Éclairs",
            ScenarioKind::Strobe => "Stroboscope (sur les temps)",
            ScenarioKind::Pulse => "Pulsation (son)",
            ScenarioKind::Stars => "Ciel étoilé",
            ScenarioKind::Wipe => "Balayage de couleur",
            ScenarioKind::Dissolve => "Dissolution",
            ScenarioKind::Running => "Lumières qui courent",
            ScenarioKind::Saw => "Dents de scie",
            ScenarioKind::Chase => "Poursuite",
            ScenarioKind::Colorloop => "Roue des couleurs",
            ScenarioKind::Dynamic => "Couleurs au hasard",
            ScenarioKind::Android => "Chargement",
            ScenarioKind::Aurora => "Aurore boréale",
            ScenarioKind::Pacifica => "Océan",
            ScenarioKind::Pride => "Vagues arc-en-ciel",
            ScenarioKind::Juggle => "Jonglage",
            ScenarioKind::Sinelon => "Pendule",
            ScenarioKind::Bpm => "Bandes sur le tempo",
            ScenarioKind::Fireworks => "Feux d'artifice",
            ScenarioKind::Popcorn => "Pop-corn",
            ScenarioKind::Drip => "Goutte à goutte",
            ScenarioKind::Candle => "Bougies",
            ScenarioKind::Glitter => "Paillettes",
            ScenarioKind::Police => "Gyrophare",
            ScenarioKind::Tetris => "Briques",
            ScenarioKind::Sunrise => "Lever de soleil",
            ScenarioKind::Eyes => "Yeux dans le noir",
            ScenarioKind::Flow => "Flux",
            ScenarioKind::Washer => "Machine à laver",
            ScenarioKind::Noise => "Nuages de couleur",
            ScenarioKind::Spots => "Points qui respirent",
            ScenarioKind::Matrix => "Matrice",
            ScenarioKind::BeatWaves => "Ondes de rythme",
            ScenarioKind::Spotlights => "Projecteurs",
            ScenarioKind::Railway => "Passage à niveau",
            ScenarioKind::TriChase => "Trois couleurs",
            ScenarioKind::Oscillate => "Oscillation",
            ScenarioKind::StrobeMega => "Stroboscope en rafale",
            ScenarioKind::Tv => "Télévision",
            ScenarioKind::FxEnergy => "Énergie",
            ScenarioKind::FxPower => "Puissance",
            ScenarioKind::FxMagnitude => "Magnitude",
            ScenarioKind::FxWavelength => "Longueur d'onde",
            ScenarioKind::FxSpectrum => "Spectre",
            ScenarioKind::FxScroll => "Défilement du son",
            ScenarioKind::FxEqualizer => "Égaliseur",
            ScenarioKind::FxBlocks => "Blocs",
            ScenarioKind::FxBar => "Barre sur le tempo",
            ScenarioKind::FxMultiBar => "Barres multicolores",
            ScenarioKind::FxRain => "Pluie sonore",
            ScenarioKind::FxStrobe => "Stroboscope sonore",
            ScenarioKind::FxMarching => "Marche",
            ScenarioKind::FxMelt => "Fonte",
            ScenarioKind::FxLava => "Lampe à lave",
            ScenarioKind::FxScan => "Scanner sonore",
            ScenarioKind::FxPixels => "Pixels",
            ScenarioKind::FxFire => "Feu sonore",
            ScenarioKind::TnRings => "Anneaux en enfilade",
            ScenarioKind::TnWarp => "Hyperespace",
            ScenarioKind::TnHelix => "Vrille",
            ScenarioKind::TnVortex => "Spirale de couleurs",
            ScenarioKind::TnShock => "Onde de choc",
            ScenarioKind::TnSound => "Tunnel sonore",
            ScenarioKind::TnGate => "Voûtes qui se ferment",
            ScenarioKind::TnScan => "Aller-retour",
            ScenarioKind::TnChecker => "Damier",
            ScenarioKind::TnFill => "Remplissage",
            ScenarioKind::TnTide => "Marée",
            ScenarioKind::TnVolley => "Rafale d'arches",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "ScenarioFile")]
pub struct ScenarioSettings {
    pub kind: ScenarioKind,
    /// Calé sur le tempo de l'onglet Rythme (sinon : 120 BPM).
    pub sync: bool,
    /// Enchaîne les scénarios au hasard, avec un fondu de `chain_fade` secondes, toutes les
    /// `chain_secs` secondes.
    pub chain: bool,
    pub chain_secs: f32,
    pub chain_fade: f32,
    /// Enchaînement au hasard calé sur le tempo : un effet toutes les `chain_bars` mesures de
    /// 4 temps, changé pile sur la mesure (0 : toutes les `chain_secs` secondes).
    pub chain_bars: u32,
    /// Scénario musical : les effets suivent les moments du morceau (break, montée, drop).
    pub show: crate::show::Show,
    /// Palette de couleurs des scénarios.
    pub palette: Palette,
    /// Réglages de l'effet général.
    pub tune: Tune,
}

impl ScenarioSettings {
    /// Ce que joue le lecteur calé sur la musique : le scénario musical, l'enchaînement au
    /// hasard s'il est calé sur les mesures, ou rien (un seul effet, hasard à la seconde).
    pub fn program(&self) -> crate::show::Program<'_> {
        use crate::show::Program;
        if self.show.on {
            Program::Show(&self.show)
        } else if self.chain && self.chain_bars > 0 {
            Program::Random { bars: self.chain_bars, fade: self.chain_fade }
        } else {
            Program::Off
        }
    }
}

/// Scénario tel qu'il est écrit dans un fichier : avant les réglages par effet, `speed` et
/// `comets` étaient à côté de `kind` ; ils sont repris dans `tune`.
#[derive(Deserialize)]
#[serde(default)]
struct ScenarioFile {
    kind: ScenarioKind,
    sync: bool,
    chain: bool,
    chain_secs: f32,
    chain_fade: f32,
    chain_bars: u32,
    show: crate::show::Show,
    palette: Palette,
    tune: Tune,
    /// Anciens fichiers seulement (absents : NaN et 0). Pas d'`Option` : en RON, le format de
    /// la session, une valeur nue ne se relit pas dans une `Option`.
    speed: f32,
    comets: u32,
}

impl Default for ScenarioFile {
    fn default() -> Self {
        let d = ScenarioSettings::default();
        Self {
            kind: d.kind,
            sync: d.sync,
            chain: d.chain,
            chain_secs: d.chain_secs,
            chain_fade: d.chain_fade,
            chain_bars: d.chain_bars,
            show: d.show,
            palette: d.palette,
            tune: d.tune,
            speed: f32::NAN,
            comets: 0,
        }
    }
}

impl From<ScenarioFile> for ScenarioSettings {
    fn from(f: ScenarioFile) -> Self {
        let mut tune = f.tune;
        if !f.speed.is_nan() {
            tune.speed = f.speed;
        }
        if f.comets > 0 {
            tune.comets = f.comets;
        }
        let mut show = f.show;
        show.sanitize();
        Self { kind: f.kind, sync: f.sync, chain: f.chain, chain_secs: f.chain_secs, chain_fade: f.chain_fade, chain_bars: f.chain_bars.min(64), show, palette: f.palette, tune }
    }
}

impl Default for ScenarioSettings {
    fn default() -> Self {
        Self {
            kind: ScenarioKind::Sequence,
            sync: true,
            chain: false,
            chain_secs: 30.0,
            chain_fade: 1.0,
            chain_bars: 0,
            show: crate::show::Show::default(),
            palette: Palette::Auto,
            tune: Tune::default(),
        }
    }
}

/// Miroirs des effets LED (plusieurs à la fois si on veut).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LedMirror {
    /// Chaque bandeau joue l'effet en symétrie autour de son milieu.
    pub strip: bool,
    /// Les groupes jouent en symétrie : le premier avec le dernier, et ainsi de suite.
    pub groups: bool,
    /// Symétrie gauche ↔ droite, haut ↔ bas (image de la sortie, arc-en-ciel, balayages).
    pub x: bool,
    pub y: bool,
}

/// Réglages d'un effet LED : ceux de l'effet général, ou ceux d'un groupe qui a son effet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tune {
    /// Vitesse (1 : normale).
    pub speed: f32,
    /// Comètes en même temps.
    pub comets: u32,
    /// Taille du motif (1 : normale) : longueur des comètes, largeur du scanner, étirement de
    /// l'arc-en-ciel… selon l'effet (voir `Source::knobs`).
    pub size: f32,
    /// Quantité (1 : normale) : étincelles, gouttes, balles, éclairs… selon l'effet.
    pub density: f32,
    /// Décalage des couleurs (0-1 : un tour de la roue des teintes) et sa rotation par seconde.
    pub hue: f32,
    pub color_speed: f32,
    /// Saturation (0 : blanc et gris, 1 : couleurs de l'effet, 2 : plus vives).
    pub saturation: f32,
    /// Sens inversé le long des bandeaux.
    pub reverse: bool,
    pub mirror: LedMirror,
    /// Décalage des bandeaux d'un même groupe (0 : ils jouent ensemble, 1 : étalés jusqu'au
    /// groupe suivant, chacun avec son propre hasard).
    pub spread: f32,
}

impl Default for Tune {
    fn default() -> Self {
        Self { speed: 1.0, comets: 4, size: 1.0, density: 1.0, hue: 0.0, color_speed: 0.0, saturation: 1.0, reverse: false, mirror: LedMirror::default(), spread: 0.0 }
    }
}

impl Tune {
    /// Couleur après le décalage de teinte et la saturation (`secs` : temps réel).
    fn recolor(&self, c: [f32; 3], secs: f32) -> [f32; 3] {
        let turn = self.hue + self.color_speed * secs;
        let mut c = c;
        if turn != 0.0 {
            // Rotation autour de l'axe des gris : le blanc reste blanc.
            let (s, k) = (turn * std::f32::consts::TAU).sin_cos();
            let (a, b) = ((1.0 - k) / 3.0, s / 3f32.sqrt());
            let [r, g, bl] = c;
            c = [
                r * (k + a) + g * (a - b) + bl * (a + b),
                r * (a + b) + g * (k + a) + bl * (a - b),
                r * (a - b) + g * (a + b) + bl * (k + a),
            ];
        }
        if self.saturation != 1.0 {
            let l = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
            c = c.map(|v| l + (v - l) * self.saturation.clamp(0.0, 3.0));
        }
        c.map(|v| v.clamp(0.0, 255.0))
    }

    fn recolors(&self) -> bool {
        self.hue != 0.0 || self.color_speed != 0.0 || self.saturation != 1.0
    }
}

/// Réglages qu'un effet utilise : l'interface ne montre que ceux-là, avec leur nom pour cet effet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Knobs {
    pub speed: bool,
    pub size: Option<&'static str>,
    pub density: Option<&'static str>,
    pub comets: bool,
    /// L'effet prend ses couleurs dans la palette.
    pub palette: bool,
    /// L'effet suit le sens des bandeaux (sens inversé, miroir le long des bandeaux).
    pub along: bool,
    /// L'effet dépend de la place dans la salle (miroirs gauche ↔ droite, haut ↔ bas).
    pub spatial: bool,
    /// L'effet joue d'un groupe à l'autre (miroir entre les groupes).
    pub groups: bool,
    /// L'effet se joue dans la profondeur d'un tunnel (sens du fond vers l'entrée, miroirs
    /// entrée ↔ fond et gauche ↔ droite).
    pub tunnel: bool,
}

impl Source {
    /// Réglages utiles à cet effet (`kind` : le scénario, si c'en est un).
    pub fn knobs(self, kind: ScenarioKind) -> Knobs {
        use ScenarioKind as K;
        let k = Knobs::default();
        match self {
            Source::Video => Knobs { spatial: true, ..k },
            Source::Rainbow => Knobs { speed: true, size: Some("Étirement"), spatial: true, ..k },
            Source::Chase => Knobs { speed: true, size: Some("Longueur de la traîne"), along: true, ..k },
            Source::SweepX | Source::SweepY | Source::SweepZ => Knobs { speed: true, size: Some("Largeur du plan"), spatial: true, ..k },
            Source::Scenario => {
                let k = Knobs { speed: true, palette: true, along: true, groups: true, ..k };
                match kind {
                    K::Sequence => Knobs { size: Some("Traîne"), along: false, ..k },
                    K::HeartBeat | K::Breathe | K::Pulse => Knobs { along: false, ..k },
                    K::Wave | K::WaveColors => Knobs { size: Some("Longueur de la vague"), along: false, ..k },
                    K::Rainbow | K::Gradient => Knobs { size: Some("Étirement"), ..k },
                    K::Comets => Knobs { size: Some("Longueur des comètes"), comets: true, ..k },
                    K::Sparkles => Knobs { density: Some("Quantité d'étincelles"), ..k },
                    K::Sound => Knobs { size: Some("Hauteur"), ..k },
                    K::Fire => Knobs { size: Some("Hauteur des flammes"), ..k },
                    K::Meteor => Knobs { size: Some("Longueur de la traîne"), ..k },
                    K::Twinkle => Knobs { density: Some("Quantité de LEDs allumées"), ..k },
                    K::Scanner => Knobs { size: Some("Largeur du point"), ..k },
                    K::TheaterChase => Knobs { size: Some("Écart entre les LEDs"), ..k },
                    K::Ripple => Knobs { size: Some("Épaisseur des ondes"), ..k },
                    K::Plasma => Knobs { size: Some("Taille du motif"), ..k },
                    K::Bounce => Knobs { size: Some("Taille des balles"), density: Some("Nombre de balles"), ..k },
                    K::Rain => Knobs { size: Some("Longueur des gouttes"), density: Some("Nombre de gouttes"), ..k },
                    K::Lightning => Knobs { density: Some("Fréquence des éclairs"), along: false, ..k },
                    K::Strobe => Knobs { size: Some("Durée du flash"), along: false, ..k },
                    K::Stars => Knobs { density: Some("Quantité d'étoiles"), along: false, groups: false, ..k },
                    K::Wipe => Knobs { ..k },
                    K::Dissolve => Knobs { density: Some("Part des LEDs allumées"), ..k },
                    K::Running => Knobs { size: Some("Longueur des vagues"), ..k },
                    K::Saw => Knobs { size: Some("Longueur des dents"), ..k },
                    K::Chase => Knobs { size: Some("Longueur du bloc"), ..k },
                    K::Colorloop => Knobs { along: false, ..k },
                    K::Dynamic => Knobs { ..k },
                    K::Android => Knobs { size: Some("Longueur du segment"), ..k },
                    K::Aurora => Knobs { size: Some("Largeur des voiles"), ..k },
                    K::Pacifica => Knobs { size: Some("Longueur de la houle"), ..k },
                    K::Pride => Knobs { size: Some("Étirement"), ..k },
                    K::Juggle => Knobs { size: Some("Taille des points"), density: Some("Nombre de points"), ..k },
                    K::Sinelon => Knobs { size: Some("Taille du point"), ..k },
                    K::Bpm => Knobs { size: Some("Étirement"), ..k },
                    K::Fireworks => Knobs { size: Some("Taille des gerbes"), density: Some("Nombre de gerbes"), ..k },
                    K::Popcorn => Knobs { size: Some("Taille des grains"), density: Some("Nombre de grains"), ..k },
                    K::Drip => Knobs { size: Some("Taille des gouttes"), ..k },
                    K::Candle => Knobs { along: false, ..k },
                    K::Glitter => Knobs { size: Some("Étirement"), density: Some("Quantité de paillettes"), ..k },
                    K::Police => Knobs { size: Some("Largeur des feux"), ..k },
                    K::Tetris => Knobs { size: Some("Taille des briques"), ..k },
                    K::Sunrise => Knobs { ..k },
                    K::Eyes => Knobs { size: Some("Taille des yeux"), density: Some("Fréquence"), ..k },
                    K::Flow => Knobs { size: Some("Largeur des zones"), ..k },
                    K::Washer => Knobs { size: Some("Étirement"), ..k },
                    K::Noise => Knobs { size: Some("Taille des nuages"), ..k },
                    K::Spots => Knobs { size: Some("Taille des points"), density: Some("Nombre de points"), ..k },
                    K::Matrix => Knobs { size: Some("Longueur des traînes"), density: Some("Nombre de filets"), ..k },
                    K::BeatWaves => Knobs { size: Some("Longueur des ondes"), ..k },
                    K::Spotlights => Knobs { size: Some("Largeur des taches"), density: Some("Nombre de taches"), ..k },
                    K::Railway => Knobs { size: Some("Taille des blocs"), ..k },
                    K::TriChase => Knobs { size: Some("Longueur des blocs"), ..k },
                    K::Oscillate => Knobs { size: Some("Largeur des barres"), ..k },
                    K::StrobeMega => Knobs { along: false, ..k },
                    K::Tv => Knobs { along: false, ..k },
                    K::FxEnergy => Knobs { size: Some("Longueur"), ..k },
                    K::FxPower => Knobs { size: Some("Hauteur"), density: Some("Éclats des aigus"), ..k },
                    K::FxMagnitude => Knobs { along: false, ..k },
                    K::FxWavelength => Knobs { size: Some("Étirement"), ..k },
                    K::FxSpectrum => Knobs { along: false, ..k },
                    K::FxScroll => Knobs { size: Some("Durée visible"), ..k },
                    K::FxEqualizer => Knobs { size: Some("Hauteur"), ..k },
                    K::FxBlocks => Knobs { density: Some("Nombre de blocs"), ..k },
                    K::FxBar => Knobs { ..k },
                    K::FxMultiBar => Knobs { ..k },
                    K::FxRain => Knobs { size: Some("Longueur des gouttes"), density: Some("Nombre de gouttes"), ..k },
                    K::FxStrobe => Knobs { density: Some("Crépitement des aigus"), along: false, ..k },
                    K::FxMarching => Knobs { size: Some("Étirement"), ..k },
                    K::FxMelt => Knobs { size: Some("Étirement"), ..k },
                    K::FxLava => Knobs { size: Some("Taille des bulles"), ..k },
                    K::FxScan => Knobs { size: Some("Taille du point"), ..k },
                    K::FxPixels => Knobs { density: Some("Part des LEDs allumées"), ..k },
                    K::FxFire => Knobs { size: Some("Hauteur des flammes"), ..k },
                    _ => {
                        let k = Knobs { along: false, groups: false, tunnel: true, ..k };
                        match kind {
                            K::TnRings => Knobs { size: Some("Épaisseur des anneaux"), density: Some("Nombre d'anneaux"), ..k },
                            K::TnWarp => Knobs { size: Some("Longueur des traits"), density: Some("Nombre de traits"), ..k },
                            K::TnHelix => Knobs { size: Some("Largeur des bras"), density: Some("Nombre de bras"), ..k },
                            K::TnVortex => Knobs { size: Some("Étirement"), ..k },
                            K::TnShock => Knobs { size: Some("Épaisseur de l'onde"), ..k },
                            K::TnSound => Knobs { size: Some("Durée visible"), ..k },
                            K::TnGate => Knobs { size: Some("Décalage entre les arches"), ..k },
                            K::TnScan => Knobs { size: Some("Épaisseur du mur"), ..k },
                            K::TnChecker => Knobs { size: Some("Taille des cases"), ..k },
                            K::TnTide => Knobs { size: Some("Longueur de la houle"), ..k },
                            K::TnVolley => Knobs { size: Some("Durée des éclats"), ..k },
                            _ => k,
                        }
                    }
                }
            }
            Source::VideoAverage | Source::Solid | Source::Identify | Source::Off => k,
        }
    }
}

/// Ordre des groupes automatiques.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupOrder {
    /// Paires symétriques gauche/droite, du centre vers les bords.
    CenterOut,
    LeftRight,
    /// De l'avant de la salle vers le fond (un tunnel).
    FrontBack,
}

/// Tunnel d'arches LED : des arches identiques, l'une derrière l'autre, et des bandes au sol.
#[derive(Clone, Debug, PartialEq)]
pub struct Tunnel {
    pub arches: u32,
    /// Profondeur de la première arche, écart entre deux arches (m).
    pub start: f32,
    pub spacing: f32,
    /// Largeur, hauteur des murs (départ de la voûte), hauteur totale (m).
    pub width: f32,
    pub wall: f32,
    pub height: f32,
    /// Voûte arrondie (sinon à pans, comme une cave).
    pub round: bool,
    /// Bandes au sol le long du tunnel, de chaque côté.
    pub floor: bool,
    /// LEDs par mètre.
    pub density: f32,
}

impl Default for Tunnel {
    fn default() -> Self {
        Self { arches: 5, start: 1.5, spacing: 1.2, width: 3.6, wall: 1.6, height: 2.6, round: false, floor: true, density: 60.0 }
    }
}

impl Tunnel {
    /// Tracés (nom, points) : chaque arche part du sol à gauche et finit au sol à droite.
    pub fn paths(&self) -> Vec<(String, Vec<[f32; 3]>)> {
        let n = self.arches.clamp(1, 50);
        let (hw, wall, top) = (self.width / 2.0, self.wall.min(self.height), self.height.max(self.wall));
        let mut out = Vec::new();
        for k in 0..n {
            let z = self.start + k as f32 * self.spacing;
            let profile: Vec<[f32; 2]> = if self.round {
                // Mur, puis demi-ellipse jusqu'au sommet.
                let mut p = vec![[-hw, 0.0]];
                for i in 0..=16 {
                    let a = std::f32::consts::PI * (1.0 - i as f32 / 16.0);
                    p.push([hw * a.cos(), wall + (top - wall) * a.sin()]);
                }
                p.push([hw, 0.0]);
                p
            } else {
                // Voûte à pans : murs droits, deux pans, plafond plat.
                vec![[-hw, 0.0], [-hw, wall], [-hw * 0.45, top], [hw * 0.45, top], [hw, wall], [hw, 0.0]]
            };
            out.push((format!("Arche {}", k + 1), profile.into_iter().map(|[x, y]| [x, y, z]).collect()));
        }
        if self.floor {
            let z1 = self.start + (n - 1) as f32 * self.spacing;
            for (side, name) in [(-1.0, "Sol gauche"), (1.0, "Sol droite")] {
                let x = side * hw * 0.92;
                out.push((name.to_owned(), vec![[x, 0.02, self.start - 0.5], [x, 0.02, z1]]));
            }
        }
        out
    }
}

/// Couleurs des groupes, du centre vers l'extérieur (celles d'organic_tears_drops).
const GROUP_COLORS: [[u8; 3]; 26] = [
    [255, 255, 175],
    [255, 255, 102],
    [255, 204, 0],
    [255, 153, 0],
    [255, 102, 0],
    [255, 51, 0],
    [255, 0, 0],
    [255, 0, 51],
    [255, 0, 102],
    [255, 0, 153],
    [255, 0, 204],
    [255, 0, 255],
    [204, 0, 255],
    [153, 0, 255],
    [102, 0, 255],
    [51, 0, 255],
    [0, 0, 255],
    [0, 51, 255],
    [0, 102, 255],
    [0, 153, 255],
    [0, 204, 255],
    [0, 255, 255],
    [0, 255, 204],
    [0, 255, 153],
    [0, 255, 102],
    [0, 255, 51],
];

/// Images des sorties lues pour les LEDs : image (par sortie) et couleur dominante lissée.
#[derive(Default)]
pub struct VideoIn<'a> {
    pub frames: HashMap<usize, &'a Frame>,
    pub avg: HashMap<usize, [f32; 3]>,
    /// Sortie suivie par défaut.
    pub main: usize,
}

impl VideoIn<'_> {
    fn sample(&self, out: usize, uv: [f32; 2]) -> [f32; 3] {
        self.frames.get(&out).map_or([0.0; 3], |f| f.sample(uv))
    }

    fn average(&self, out: usize) -> [f32; 3] {
        self.avg.get(&out).copied().unwrap_or([0.0; 3])
    }
}

/// Musique au moment de l'image : numéro du temps (fractionnaire) et niveau du son (0-1).
#[derive(Clone, Copy, Default)]
pub struct Music {
    pub beat: f32,
    pub level: f32,
    /// Enveloppe du dernier temps (1 au temps, retombe vers 0), et celle du dernier coup de
    /// grosse caisse.
    pub env: f32,
    pub kick: f32,
    /// Niveau des graves, des médiums et des aigus (0-1).
    pub bands: [f32; 3],
    /// Ces niveaux aux instants passés, du plus récent au plus ancien, `HIST_RATE` fois par seconde.
    pub hist: [[f32; 3]; HIST],
    /// Chemin parcouru par le son : avance avec le volume, s'arrête dans le silence.
    pub flow: f32,
    /// Consigne de l'enchaînement calé sur la musique (voir `show`), quand il joue.
    pub cue: crate::show::Cue,
}

/// Longueur et cadence de l'historique du son (un peu plus d'une seconde).
pub const HIST: usize = 32;
pub const HIST_RATE: f64 = 24.0;

/// Suit le son d'une image à l'autre pour les effets qui en ont besoin (historique, chemin parcouru).
#[derive(Default)]
pub struct MusicTrack {
    hist: [[f32; 3]; HIST],
    flow: f32,
    last: Option<f64>,
    hist_at: f64,
}

impl MusicTrack {
    /// Musique de cette image : niveaux du moment, complétés par l'historique et le chemin parcouru.
    pub fn step(&mut self, now: f64, mut m: Music) -> Music {
        let dt = self.last.map_or(0.0, |l| (now - l).clamp(0.0, 0.25)) as f32;
        self.last = Some(now);
        self.flow = (self.flow + m.level.clamp(0.0, 1.0) * dt).rem_euclid(4096.0);
        if now - self.hist_at >= 1.0 / HIST_RATE {
            // Pas de rattrapage après une pause : un seul cran.
            self.hist_at = now;
            self.hist.rotate_right(1);
            self.hist[0] = m.bands;
        }
        m.hist = self.hist;
        m.flow = self.flow;
        m
    }
}

/// Couleur d'une LED dans un scénario : groupe `g` sur `n`, position `u` (0-1) le long de son
/// bandeau, numéro de LED `id` (pour le hasard), temps `t` (en temps musicaux), heure `secs`.
/// Couleur d'une LED dans un scénario. `g` : rang du groupe sur `n` ; `u` : position le long
/// du bandeau (0 : début, 1 : fin) ; `id` : identifiant de la LED (élément << 16 | rang) ;
/// `t` : temps en battements (vitesse comprise) ; `secs` : temps réel ; `level` : niveau du son.
#[allow(clippy::too_many_arguments)]
fn scenario_color(
    sc: &Tune,
    kind: ScenarioKind,
    palette: Palette,
    g: usize,
    n: usize,
    u: f32,
    id: u32,
    t: f32,
    secs: f32,
    m: &Music,
    // Bandeau : son numéro (pour son hasard à lui), sa place parmi ceux de son groupe (0-1),
    // son nombre de LEDs.
    (strip, sf, len): (u32, f32, usize),
    // Tunnel : profondeur (0 : l'entrée, 1 : le fond), tour de l'arche (0 : au sol à gauche,
    // 0,5 : au sommet, 1 : au sol à droite), écart entre deux arches (en profondeur).
    [depth, around, step]: [f32; 3],
) -> [f32; 3] {
    use std::f32::consts::{PI, TAU};
    let level = m.level;
    // Bandeaux d'un groupe décalés : chacun avance un peu sur le suivant, et a son hasard.
    let spread = sc.spread.clamp(0.0, 1.0);
    let gf = g as f32 + spread * sf;
    let gs = if spread > 0.0 { strip.wrapping_add(7919) } else { g as u32 };
    // Position en LEDs, et couleur tirée au hasard (teinte, ou point de la palette).
    let px = u * len.max(2).saturating_sub(1) as f32;
    let rc = |k: u32| if palette == Palette::Auto { hue(hash01(k, 1, 41)) } else { palette.at(hash01(k, 1, 41)) };
    let gauss = |d: f32, w: f32| (-(d / w.max(1e-4)).powi(2)).exp();
    let tri = |x: f32| 1.0 - (2.0 * x.rem_euclid(1.0) - 1.0).abs();
    let lit = |a: [f32; 3], b: [f32; 3]| [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])];
    let add = |a: [f32; 3], b: [f32; 3]| [(a[0] + b[0]).min(255.0), (a[1] + b[1]).min(255.0), (a[2] + b[2]).min(255.0)];
    let mix = |a: [f32; 3], b: [f32; 3], f: f32| [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f];
    let cyc = |x: f32| (x.floor() as i64).rem_euclid(1 << 20) as u32;
    // Graves, médiums et aigus il y a `age` crans d'historique (0 : maintenant). Sans son écouté
    // (tempo tapé), le tempo en tient lieu : graves sur le temps, médiums à contretemps, aigus en croches.
    let heard = m.bands[1] > 0.005 || m.bands[2] > 0.005 || m.hist.iter().any(|b| b[1] > 0.005 || b[2] > 0.005);
    let spec = |age: f32| -> [f32; 3] {
        if heard {
            let a = age.clamp(0.0, (HIST - 1) as f32);
            let (i, f) = (a as usize, a.fract());
            let (x, y) = (if a < 1.0 { m.bands } else { m.hist[i] }, m.hist[(i + 1).min(HIST - 1)]);
            [x[0] + (y[0] - x[0]) * f, x[1] + (y[1] - x[1]) * f, x[2] + (y[2] - x[2]) * f]
        } else {
            let tb = t - age / HIST_RATE as f32 * 2.0;
            [(-tb.rem_euclid(1.0) * 4.0).exp(), 0.6 * (-(tb + 0.5).rem_euclid(1.0) * 5.0).exp(), 0.45 * (-(tb * 2.0).rem_euclid(1.0) * 6.0).exp()]
        }
    };
    let now3 = spec(0.0);
    // Force du son à la place `x` du spectre (0 : graves, 1 : aigus).
    let band_at = |b: [f32; 3], x: f32| {
        let x = x.clamp(0.0, 1.0) * 2.0;
        if x < 1.0 { b[0] + (b[1] - b[0]) * x } else { b[1] + (b[2] - b[1]) * (x - 1.0) }
    };
    // Couleurs des graves, des médiums et des aigus.
    let tones: [[f32; 3]; 3] = if palette == Palette::Auto { [[255.0, 30.0, 0.0], [0.0, 255.0, 60.0], [20.0, 60.0, 255.0]] } else { [palette.at(0.0), palette.at(0.5), palette.at(1.0)] };
    let nf = n.max(1) as f32;
    let auto = palette == Palette::Auto;
    // Couleur du groupe : la sienne, ou sa place dans le dégradé de la palette.
    let pal = if auto { GROUP_COLORS[g % GROUP_COLORS.len()].map(f32::from) } else { palette.at(if n > 1 { gf / (nf - 1.0) } else { 0.5 }) };
    // Couleur qui défile (arc-en-ciel, ou la palette en aller-retour).
    let col = |x: f32| if auto { hue(x) } else { palette.cycle(x * 2.0) };
    let scale = |c: [f32; 3], b: f32| c.map(|v| v * b.clamp(0.0, 1.0));
    let spd = sc.speed.max(0.05);
    // Taille du motif et quantité (1 : comme prévu par l'effet).
    let sz = sc.size.clamp(0.1, 8.0);
    let dn = sc.density.clamp(0.0, 8.0);
    let count = |base: f32| (base * dn).round().clamp(1.0, 16.0) as u32;
    // Bruit lisse dans le temps, propre à chaque LED (0-1).
    let smooth = |seed: u32, x: f32| {
        let (k, f) = (x.floor(), x.fract());
        let (a, b) = (hash01(seed, k as u32, 11), hash01(seed, k as u32 + 1, 11));
        let f = f * f * (3.0 - 2.0 * f);
        a + (b - a) * f
    };
    let idx = id & 0xFFFF;
    // Tunnel : hauteur sur l'arche (0 aux pieds, 1 au sommet), et demi-largeur d'une onde qui
    // traverse la profondeur (jamais plus fine que l'écart entre deux arches ne le permet).
    let up = 1.0 - (2.0 * around - 1.0).abs();
    let ring_w = (step * 0.7).clamp(0.04, 0.3);
    // Couleur du `k`-ième tour : chacune loin de la précédente (pas du nombre d'or).
    let next = |k: u32| {
        let x = (k % 4096) as f32 * 0.381_966;
        if auto { hue(x) } else { palette.at(x.fract()) }
    };
    // Bruit lisse à deux dimensions : le long du bandeau, et dans le temps.
    let cloud = |x: f32, y: f32, seed: u32| {
        let (xi, xf) = (x.floor(), x - x.floor());
        let xf = xf * xf * (3.0 - 2.0 * xf);
        let row = |k: f32| smooth(seed.wrapping_add((xi + k) as i32 as u32).wrapping_mul(2_654_435_761), y);
        row(0.0) + (row(1.0) - row(0.0)) * xf
    };
    // Éclat bref : montée rapide juste avant `c`, puis retombée.
    let pulse = |x: f32, c: f32, a: f32| {
        if x >= c {
            a * (-(x - c) * 5.0).exp()
        } else if x > c - 0.06 {
            a * (x - (c - 0.06)) / 0.06
        } else {
            0.0
        }
    };
    match kind {
        ScenarioKind::Sequence => {
            // Deux groupes par temps ; chacun s'éteint doucement derrière le suivant.
            let phase = (t * 2.0 - gf).rem_euclid(nf);
            let b = if phase < 1.0 { 1.0 } else { (1.0 - (phase - 1.0) / (2.0 * sz)).max(0.0).powi(2) };
            scale(pal, b)
        }
        ScenarioKind::HeartBeat => {
            // « Boum-boum » sur deux temps ; un cycle sur quatre, la vague passe de groupe en groupe.
            let cycle = (t / 2.0).floor() as i64;
            let x = t.rem_euclid(2.0);
            let b = if cycle.rem_euclid(4) == 3 {
                pulse(x, gf / nf * 1.6, 1.0).max(0.05)
            } else {
                pulse(x, 0.0, 1.0).max(pulse(x, 0.45, 0.75)).max(0.08)
            };
            scale(pal, b)
        }
        ScenarioKind::Wave => {
            let b = (0.5 + 0.5 * ((t * 0.5 - gf / nf / sz) * TAU).sin()).powf(1.5);
            scale(pal, b)
        }
        ScenarioKind::WaveColors => {
            let b = (0.5 + 0.5 * ((t * 0.5 - gf / nf / sz) * TAU).sin()).powf(1.5);
            scale(col(gf / nf * 0.4 + t * 0.05), b)
        }
        ScenarioKind::Rainbow => col((u * 0.5 + gf * 0.07) / sz - t * 0.25),
        ScenarioKind::Comets => {
            // Chaque comète parcourt les groupes dans l'ordre, un bandeau dans un sens, le suivant dans l'autre.
            let k_n = sc.comets.clamp(1, 32);
            let mut best = [0.0f32; 3];
            for k in 0..k_n {
                let pos = (t * 0.35 / nf * 4.0 + k as f32 / k_n as f32).rem_euclid(1.0) * nf;
                let cg = pos.floor() as usize;
                if cg != g {
                    continue;
                }
                let cu = if cg % 2 == 1 { 1.0 - pos.fract() } else { pos.fract() };
                let b = (-((u - cu) / (0.035 * sz)).powi(2)).exp();
                let c = scale(col(k as f32 / k_n as f32), b);
                for i in 0..3 {
                    best[i] = best[i].max(c[i]);
                }
            }
            best
        }
        ScenarioKind::Sparkles => {
            let frame = (secs * 20.0 * sc.speed.max(0.1)) as u32;
            if hash01(id, frame, 77) < 0.08 * dn {
                if auto { [255.0; 3] } else { palette.at(hash01(id, frame, 78)) }
            } else {
                [0.0; 3]
            }
        }
        ScenarioKind::Sound => {
            // Sans son, le tempo donne le niveau.
            let lv = level.max((-(t.fract()) * 4.0).exp() * 0.8);
            let h = lv * (0.4 + 0.6 * (gf + 1.0) / nf) * sz;
            let d = (u - 0.5).abs() * 2.0;
            if d <= h { col(d * 0.6 + secs * 0.1) } else { [0.0; 3] }
        }
        ScenarioKind::Fire => {
            // Chaleur forte en bas, qui faiblit en montant et vacille.
            let flicker = smooth(id, secs * 7.0 * spd) - 0.5;
            let rise = smooth(g as u32 + 1000, secs * 2.0 * spd) * 0.25;
            let heat = ((1.0 - u / sz) * 1.05 + rise - 0.15 + flicker * 0.55).clamp(0.0, 1.0);
            let c = if auto { Palette::Fire.at(heat) } else { palette.at(heat) };
            scale(c, heat.powf(0.6))
        }
        ScenarioKind::Meteor => {
            // Tête qui descend le bandeau, traîne qui s'effiloche au hasard.
            let head = (t * 0.25 + gf * 0.137).fract() * 1.4 - 0.2;
            let d = head - u;
            let trail = 0.4 * sz;
            if !(0.0..trail).contains(&d) {
                return [0.0; 3];
            }
            if d < 0.025 {
                return [255.0, 245.0, 230.0];
            }
            let decay = (1.0 - d / trail).powi(2) * (0.55 + 0.45 * hash01(id, (secs * 12.0) as u32, 5));
            scale(col(gf / nf + secs * 0.03), decay)
        }
        ScenarioKind::Twinkle => {
            // Chaque LED a son cycle ; une sur trois environ s'allume à chaque cycle.
            let period = 2.5 / spd;
            let x = secs / period + hash01(id, 1, 5);
            let cycle = x.floor() as u32;
            if hash01(id, cycle, 6) > 0.35 * dn {
                return [0.0; 3];
            }
            let b = (x.fract() * PI).sin().powi(2);
            let c = if auto { hue(hash01(id, cycle, 7)) } else { palette.at(hash01(id, cycle, 7)) };
            scale(c, b)
        }
        ScenarioKind::Breathe => {
            // Inspiration et expiration sur quatre temps.
            let b = 0.12 + 0.88 * (0.5 - 0.5 * (t / 4.0 * TAU).cos());
            scale(pal, b)
        }
        ScenarioKind::Scanner => {
            // Aller-retour, décalé d'un groupe à l'autre.
            let x = (t * 0.5 + gf * 0.12).rem_euclid(2.0);
            let pos = if x > 1.0 { 2.0 - x } else { x };
            let b = (-((u - pos) / (0.06 * sz)).powi(2)).exp();
            scale(pal, b)
        }
        ScenarioKind::TheaterChase => {
            // Une LED sur trois, qui avance de une à chaque quart de temps.
            let step = (t * 4.0).floor() as i64;
            let gap = ((3.0 * sz).round() as i64).max(2);
            if (idx as i64 + step).rem_euclid(gap) == 0 { col(gf / nf + t * 0.02) } else { [0.0; 3] }
        }
        ScenarioKind::Ripple => {
            // Une onde par groupe et par paire de temps, depuis un point au hasard.
            let cycle = (t / 2.0).floor() as u32;
            let age = (t / 2.0).fract();
            let centre = hash01(gs, cycle, 4);
            let ring = ((u - centre).abs() - age * 0.8) / (0.045 * sz);
            let b = (-ring * ring).exp() * (1.0 - age);
            scale(col(hash01(gs, cycle, 8)), b)
        }
        ScenarioKind::Plasma => {
            let s = secs * spd;
            let v = (u * 6.0 / sz + s).sin() + (gf * 1.3 / sz + s * 0.7).sin() + ((u + gf * 0.2) * 4.0 / sz - s * 1.3).sin();
            col(v / 6.0 + 0.5)
        }
        ScenarioKind::Gradient => col((u * 0.7 + gf / nf * 0.3) / sz - t * 0.1),
        ScenarioKind::Bounce => {
            // Trois balles par groupe, chacune à sa cadence ; `u` est la hauteur.
            let mut best = [0.0f32; 3];
            let balls = count(3.0);
            for k in 0..balls {
                let period = (1.1 + 0.35 * k as f32) / spd;
                let ph = (secs / period + hash01(gs, k, 2)).fract();
                let h = 4.0 * ph * (1.0 - ph);
                let b = (-((u - h) / (0.035 * sz)).powi(2)).exp();
                let c = scale(col(k as f32 / balls as f32 + gf * 0.1), b);
                for i in 0..3 {
                    best[i] = best[i].max(c[i]);
                }
            }
            best
        }
        ScenarioKind::Rain => {
            // Gouttes qui tombent, avec une courte traîne au-dessus.
            let mut best = 0.0f32;
            let len = 0.15 * sz;
            for k in 0..count(3.0) {
                let pos = 1.0 - (secs * 0.6 * spd + hash01(gs, k, 3)).fract() * 1.2;
                let d = u - pos;
                if (0.0..len).contains(&d) {
                    best = best.max((1.0 - d / len).powi(2));
                }
            }
            let c = if auto { [70.0, 150.0, 255.0] } else { pal };
            scale(c, best)
        }
        ScenarioKind::Lightning => {
            // De temps en temps, un groupe s'éclaire en quelques coups rapides.
            let slot = (secs * 1.5 * spd).floor() as u32;
            let inside = (secs * 1.5 * spd).fract();
            if hash01(gs, slot, 9) > 0.3 * dn || inside > 0.35 {
                return [0.0; 3];
            }
            let strike = hash01(gs, (secs * 25.0) as u32, 10) < 0.55;
            if strike { if auto { [210.0, 220.0, 255.0] } else { pal } } else { [0.0; 3] }
        }
        ScenarioKind::Strobe => {
            if t.fract() < (0.1 * sz).min(0.9) { if auto { [255.0; 3] } else { pal } } else { [0.0; 3] }
        }
        ScenarioKind::Pulse => {
            // Sans son, le tempo donne la pulsation.
            let lv = level.max((-(t.fract()) * 5.0).exp() * 0.9);
            scale(col(gf / nf + secs * 0.05 + lv * 0.2), lv.powf(0.8))
        }
        ScenarioKind::Stars => {
            // Sept étoiles sur dix allumées ; peu de très brillantes, beaucoup de discrètes.
            if hash01(id, 3, 31) > 0.7 * dn {
                return [0.0; 3];
            }
            let mag = 0.12 + 0.88 * hash01(id, 4, 31).powi(3);
            let twinkle = 0.55 + 0.45 * smooth(id ^ 0x5EED, secs * spd * (0.6 + 1.8 * hash01(id, 5, 31)));
            let tint = hash01(id, 6, 31);
            let c = if !auto {
                palette.at(tint)
            } else if tint < 0.25 {
                [255.0, 214.0, 170.0]
            } else if tint > 0.8 {
                [190.0, 215.0, 255.0]
            } else {
                [255.0, 250.0, 240.0]
            };
            scale(c, mag * twinkle)
        }
        ScenarioKind::Wipe => {
            let x = t * 0.5 - gf / nf * 0.5;
            let k = cyc(x);
            if u <= x.rem_euclid(1.0) * 1.05 { rc(k) } else { rc(k.wrapping_sub(1)) }
        }
        ScenarioKind::Dissolve => {
            let x = t * 0.25 - gf / nf * 0.25;
            let (k, f) = (cyc(x), x.rem_euclid(1.0));
            let thr = hash01(id, k, 42);
            // Première moitié : de plus en plus de LEDs ; seconde : elles s'éteignent.
            let limit = if f < 0.5 { f * 2.0 } else { 2.0 - f * 2.0 } * dn.min(1.5);
            scale(col(hash01(id, k, 43) * 0.25 + k as f32 * 0.13), (limit - thr) * 8.0)
        }
        ScenarioKind::Running => {
            let b = (0.5 + 0.5 * ((px / (8.0 * sz) - t * 0.5 + gf * 0.25) * TAU).sin()).powi(2);
            scale(col(gf / nf * 0.5 + t * 0.02), b)
        }
        ScenarioKind::Saw => {
            let x = (px / (12.0 * sz) - t * 0.5 + gf * 0.3).rem_euclid(1.0);
            scale(col(gf / nf * 0.5 + t * 0.02), x * x)
        }
        ScenarioKind::Chase => {
            let back = scale(col(u * 0.3 + gf * 0.1 + t * 0.02), 0.22);
            let d = (t * 0.25 + gf * 0.21 - u).rem_euclid(1.0);
            let w = (0.15 * sz).min(0.9);
            if d < 0.012 {
                [255.0; 3]
            } else if d < w {
                scale(col(t * 0.05 + 0.5 + gf * 0.1), 1.0 - d / w * 0.6)
            } else {
                back
            }
        }
        ScenarioKind::Colorloop => col(t * 0.05 + gf / nf * 0.15),
        ScenarioKind::Dynamic => {
            let x = t * 0.5 + hash01(id, 2, 44) * 0.5;
            let (k, f) = (cyc(x), x.rem_euclid(1.0));
            let seed = id.wrapping_mul(31);
            mix(rc(seed.wrapping_add(k)), rc(seed.wrapping_add(k + 1)), ((f - 0.6) / 0.4).clamp(0.0, 1.0))
        }
        ScenarioKind::Android => {
            let start = t * 0.25 + gf * 0.1;
            let length = ((0.15 + 0.55 * tri(t * 0.125)) * sz).min(0.95);
            let d = (u - start).rem_euclid(1.0);
            scale(col(gf / nf * 0.5 + t * 0.02), ((length - d) * 40.0).min(d * 40.0 + 0.2))
        }
        ScenarioKind::Aurora => {
            let s = secs * spd;
            let veils: [[f32; 3]; 3] = [[30.0, 255.0, 110.0], [0.0, 190.0, 200.0], [150.0, 60.0, 255.0]];
            let mut out = [0.0f32; 3];
            for (k, veil) in veils.iter().enumerate() {
                let kf = k as f32;
                let centre = 0.5 + 0.45 * (s * (0.11 + 0.07 * kf) + kf * 2.1 + gs as f32 * 1.7 + gf * 0.6).sin();
                let amp = 0.55 + 0.45 * (s * 0.3 + kf * 1.9 + gf).sin();
                let c = if auto { *veil } else { palette.at(kf / 2.0) };
                out = add(out, scale(c, gauss(u - centre, (0.18 + 0.08 * kf) * sz) * amp));
            }
            out
        }
        ScenarioKind::Pacifica => {
            let s = secs * spd;
            let x = u / sz;
            let v = ((x * 5.0 + s * 0.6 + gf * 0.7).sin() + (x * 9.0 - s * 0.9 + gf * 1.3).sin() + (x * 14.0 + s * 1.4).sin() + (x * 2.5 - s * 0.35 + gf).sin())
                / 8.0
                + 0.5;
            let water = if auto { mix([0.0, 14.0, 70.0], [0.0, 170.0, 175.0], v) } else { palette.at(v) };
            // Écume sur les crêtes.
            add(water, [255.0 * ((v - 0.8) * 5.0).clamp(0.0, 1.0); 3].map(|w| w * 0.7))
        }
        ScenarioKind::Pride => {
            let s = secs * spd;
            let h = u * 0.6 / sz + gf * 0.1 + (s * 0.4).sin() * 0.3 + s * 0.05;
            let b = 0.3 + 0.7 * (0.5 + 0.5 * (u * 12.0 / sz - s * 2.3 + (s * 0.7).sin() * 3.0 + gf).sin()).powi(2);
            scale(col(h), b)
        }
        ScenarioKind::Juggle => {
            let dots = count(6.0);
            let mut out = [0.0f32; 3];
            for k in 0..dots {
                let kf = k as f32;
                let pos = 0.5 + 0.5 * (t * (0.35 + 0.11 * kf) + kf * 1.3 + gf * 0.4).sin();
                out = lit(out, scale(col(kf / dots as f32 + t * 0.01), gauss(u - pos, 0.03 * sz)));
            }
            out
        }
        ScenarioKind::Sinelon => {
            // Le point et ses positions d'un instant plus tôt : la traîne.
            let mut b = 0.0f32;
            for j in 0..8 {
                let pos = 0.5 + 0.5 * ((t - j as f32 * 0.045) * 0.8 + gf * 0.5).sin();
                b = b.max(gauss(u - pos, 0.025 * sz) * (1.0 - j as f32 / 8.0).powi(2));
            }
            scale(col(t * 0.06 + gf / nf * 0.5), b)
        }
        ScenarioKind::Bpm => {
            let beat = (-(t - gf * 0.25).rem_euclid(1.0) * 3.0).exp();
            scale(col(u * 0.6 / sz + gf * 0.1 + t * 0.03), 0.22 + 0.78 * beat)
        }
        ScenarioKind::Fireworks => {
            let mut out = [0.0f32; 3];
            for k in 0..count(2.0) {
                let x = t * 0.5 + hash01(strip, k, 50) * 7.0;
                let (c, f) = (cyc(x), x.rem_euclid(1.0));
                let centre = 0.15 + 0.7 * hash01(strip.wrapping_mul(77).wrapping_add(k), c, 51);
                let d = (u - centre).abs();
                let radius = (1.0 - (1.0 - f).powi(3)) * 0.25 * sz;
                // Éclair au départ, puis les étincelles s'écartent et crépitent en s'éteignant.
                let sparks = if d < radius { 0.35 + 0.65 * hash01(id, (secs * 20.0) as u32, 52 + k) } else { 0.0 };
                let flash = if f < 0.07 { gauss(d, 0.03 * sz) } else { 0.0 };
                let colour = rc(strip.wrapping_mul(13).wrapping_add(c * 7 + k));
                out = lit(out, lit(scale(colour, sparks * (1.0 - f).powi(2)), [255.0 * flash; 3]));
            }
            out
        }
        ScenarioKind::Popcorn => {
            let mut out = [0.0f32; 3];
            for k in 0..count(3.0) {
                let x = secs * spd / (1.4 + 0.5 * hash01(strip, k, 53)) + hash01(strip, k, 54);
                let (c, f) = (cyc(x), x.rem_euclid(1.0));
                let top = 0.3 + 0.7 * hash01(strip.wrapping_add(k * 97), c, 55);
                out = lit(out, scale(rc(strip.wrapping_mul(5).wrapping_add(c * 3 + k)), gauss(u - top * 4.0 * f * (1.0 - f), 0.03 * sz)));
            }
            out
        }
        ScenarioKind::Drip => {
            let x = t * 0.25 + hash01(strip, 0, 56) * 5.0;
            let f = x.rem_euclid(1.0);
            let water = if auto { [70.0, 160.0, 255.0] } else { pal };
            let b = if f < 0.4 {
                // La goutte gonfle en haut.
                gauss(u - 1.0, 0.05 * sz * (f / 0.4)) * (f / 0.4)
            } else if f < 0.8 {
                // Elle tombe de plus en plus vite, une petite traîne au-dessus.
                let pos = 1.0 - ((f - 0.4) / 0.4).powi(2);
                let d = u - pos;
                if d >= 0.0 { gauss(d, 0.07 * sz) } else { gauss(d, 0.025 * sz) }
            } else {
                // Éclaboussure en bas.
                let a = (f - 0.8) / 0.2;
                gauss(u, (0.03 + 0.12 * a) * sz) * (1.0 - a)
            };
            scale(water, b)
        }
        ScenarioKind::Candle => {
            let s = secs * spd;
            let flame = 0.45 + 0.55 * smooth(strip.wrapping_add(7), s * 6.0) * (0.5 + 0.5 * smooth(strip.wrapping_add(9), s * 2.3));
            let flicker = 0.85 + 0.15 * smooth(id, s * 9.0);
            scale(if auto { [255.0, 147.0, 41.0] } else { pal }, flame * flicker)
        }
        ScenarioKind::Glitter => {
            if hash01(id, (secs * 30.0) as u32, 57) < 0.03 * dn {
                [255.0; 3]
            } else {
                scale(col(u * 0.5 / sz + gf * 0.1 - t * 0.1), 0.75)
            }
        }
        ScenarioKind::Police => {
            let d = (u - t * 0.5 + gf * 0.5).rem_euclid(1.0);
            let w = (0.25 * sz).min(0.5);
            let on = (t * 4.0).rem_euclid(1.0) < 0.6;
            let (a, b) = if auto { ([255.0, 0.0, 0.0], [0.0, 30.0, 255.0]) } else { (palette.at(0.0), palette.at(1.0)) };
            if !on {
                [0.0; 3]
            } else if d < w {
                a
            } else if (0.5..0.5 + w).contains(&d) {
                b
            } else {
                [0.0; 3]
            }
        }
        ScenarioKind::Tetris => {
            let bricks = ((6.0 / sz).round() as u32).clamp(2, 24);
            let bf = bricks as f32;
            let x = t * 0.5 + hash01(strip, 0, 58) * (bf + 2.0);
            let (round, y) = (cyc(x / (bf + 2.0)), x.rem_euclid(bf + 2.0));
            let (falling, f) = (y.floor() as u32, y.fract());
            let brick = ((u * bf) as u32).min(bricks - 1);
            let colour = |b: u32| rc(strip.wrapping_mul(17).wrapping_add(round * 31 + b));
            if falling >= bricks {
                // Tout est empilé : la pile s'efface.
                scale(colour(brick), 1.0 - (y - bf) / 2.0)
            } else if brick < falling {
                colour(brick)
            } else {
                // La brique qui tombe, du haut jusqu'au sommet de la pile.
                let bottom = 1.0 - f * (1.0 - falling as f32 / bf);
                if u >= bottom && u < bottom + 1.0 / bf { colour(falling) } else { [0.0; 3] }
            }
        }
        ScenarioKind::Sunrise => {
            let heat = (tri(t / 32.0 - gf / nf * 0.05) * 1.9 - u).clamp(0.0, 1.0);
            let c = if auto { Palette::Fire.at(heat) } else { palette.at(heat) };
            scale(c, heat.powf(0.7))
        }
        ScenarioKind::Eyes => {
            let x = secs * spd * 0.25 + hash01(strip, 0, 59);
            let (c, f) = (cyc(x), x.rem_euclid(1.0));
            if hash01(strip, c, 60) > 0.6 * dn {
                return [0.0; 3];
            }
            let centre = 0.1 + 0.8 * hash01(strip, c, 61);
            let eyes = gauss(u - centre - 0.03 * sz, 0.012 * sz).max(gauss(u - centre + 0.03 * sz, 0.012 * sz));
            // Apparition, un clignement au milieu, disparition.
            let blink = if (0.48..0.53).contains(&f) { 0.0 } else { 1.0 };
            let fade = (f / 0.1).min((1.0 - f) / 0.15).clamp(0.0, 1.0);
            scale(if auto { [255.0, 25.0, 0.0] } else { pal }, eyes * blink * fade)
        }
        ScenarioKind::Flow => {
            let v = (u - 0.5).abs() * 6.0 / sz - t * 0.2 + gf * 0.2;
            let (zone, f) = (cyc(v + 4096.0), v.rem_euclid(1.0));
            // Bord fondu entre deux zones.
            mix(col((zone.wrapping_sub(1)) as f32 * 0.19), col(zone as f32 * 0.19), (f / 0.15).min(1.0))
        }
        ScenarioKind::Washer => {
            let turn = (t * 0.125 * TAU).sin() * 2.0;
            let b = 0.3 + 0.7 * (0.5 + 0.5 * ((u * 3.0 / sz + turn * 1.5 + gf * 0.2) * TAU).sin());
            scale(col(u * 0.4 / sz + turn * 0.3 + gf * 0.1), b)
        }
        ScenarioKind::Noise => {
            let s = secs * spd;
            let x = u * 4.0 / sz + gf * 1.7;
            scale(col(cloud(x, s * 0.5, 62) * 1.2 + s * 0.02), 0.35 + 0.65 * cloud(x * 1.5 + 30.0, s * 0.8, 63))
        }
        ScenarioKind::Spots => {
            let spots = count(4.0) as f32;
            let d = ((u * spots).rem_euclid(1.0) - 0.5).abs();
            let w = (0.05 + 0.2 * (0.5 + 0.5 * ((t * 0.5 + gf * 0.25) * TAU).sin())) * sz;
            scale(pal, gauss(d, w))
        }
        ScenarioKind::Matrix => {
            let code = if auto { [0.0, 255.0, 70.0] } else { pal };
            let trail = 0.35 * sz;
            let mut out = [0.0f32; 3];
            for k in 0..count(3.0) {
                let pos = 1.0 - (secs * spd * (0.3 + 0.5 * hash01(strip, k, 64)) + hash01(strip, k, 65)).rem_euclid(1.0) * (1.0 + trail);
                let d = u - pos;
                if (0.0..0.02).contains(&d) {
                    out = lit(out, mix(code, [255.0; 3], 0.7));
                } else if (0.0..trail).contains(&d) {
                    out = lit(out, scale(code, (1.0 - d / trail).powi(2) * (0.55 + 0.45 * hash01(id, (secs * 10.0) as u32, 66))));
                }
            }
            out
        }
        ScenarioKind::BeatWaves => {
            let d = (u - 0.5).abs() * 2.0;
            // Une onde par temps, partie du milieu ; le son gonfle le cœur.
            let wave = (-(t - d * 0.9 / sz - gf * 0.1).rem_euclid(1.0) * 4.0).exp();
            scale(col(d * 0.4 + t * 0.03 + gf / nf * 0.2), wave.max(level * (1.0 - d)))
        }
        ScenarioKind::Spotlights => {
            let mut out = [0.0f32; 3];
            for k in 0..count(4.0) {
                let pos = tri(hash01(strip, k, 67) + secs * spd * (hash01(strip, k, 68) - 0.5) * 0.3);
                let w = (0.05 + 0.12 * hash01(strip, k, 69)) * sz;
                let b = ((w - (u - pos).abs()) / (w * 0.3)).clamp(0.0, 1.0);
                out = add(out, scale(col(hash01(strip, k, 70) + gf * 0.1), b * 0.8));
            }
            out
        }
        ScenarioKind::Railway => {
            let x = tri(t * 0.5 + gf * 0.1);
            let x = x * x * (3.0 - 2.0 * x);
            let block = (idx / ((2.0 * sz).round() as u32).max(1)) % 2;
            let (a, b) = if auto { ([255.0, 0.0, 0.0], [255.0, 150.0, 0.0]) } else { (palette.at(0.1), palette.at(0.9)) };
            if block == 0 { scale(a, x) } else { scale(b, 1.0 - x) }
        }
        ScenarioKind::TriChase => {
            let x = (u / (0.12 * sz) - t * 0.5 + gf * 0.3).rem_euclid(3.0);
            col(x.floor() / 3.0 + t * 0.01)
        }
        ScenarioKind::Oscillate => {
            let mut out = [0.0f32; 3];
            for k in 0..3 {
                let kf = k as f32;
                let pos = 0.5 + 0.4 * (t * (0.3 + 0.15 * kf) * PI + kf * 2.0 + gf * 0.3).sin();
                if (u - pos).abs() < 0.08 * sz {
                    out = add(out, col(kf / 3.0));
                }
            }
            out
        }
        ScenarioKind::StrobeMega => {
            let f = t.rem_euclid(1.0);
            if f < 0.4 && (f * 10.0).rem_euclid(1.0) < 0.5 {
                if auto { [255.0; 3] } else { col(cyc(t) as f32 * 0.17) }
            } else {
                [0.0; 3]
            }
        }
        ScenarioKind::Tv => {
            // Un plan par tranche de temps, de durée inégale : la même lueur partout.
            let x = secs * spd * 0.7;
            let k = cyc(x + smooth(3, x * 0.5) * 2.0);
            let b = (0.35 + 0.65 * hash01(k, 2, 71)) * (0.88 + 0.12 * smooth(5, secs * 9.0));
            scale(mix(rc(k), [255.0; 3], 0.35), b)
        }
        ScenarioKind::FxEnergy => {
            let mut out = [0.0f32; 3];
            for k in 0..3 {
                // Bord fondu au bout de chaque bande.
                let reach = now3[k] * sz;
                out = add(out, scale(tones[k], ((reach - u) * 25.0).clamp(0.0, 1.0)));
            }
            out
        }
        ScenarioKind::FxPower => {
            let h = now3[0] * sz;
            let bar = if u <= h { scale(col(u * 0.5 + gf / nf * 0.3), 0.35 + 0.65 * (u / h.max(0.01))) } else { [0.0; 3] };
            let spark = hash01(id, (secs * 24.0) as u32, 80) < now3[2] * 0.25 * dn;
            if spark { [255.0; 3] } else { bar }
        }
        ScenarioKind::FxMagnitude => {
            let v = band_at(now3, if n > 1 { gf / (nf - 1.0) } else { 0.5 });
            scale(col(gf / nf * 0.6 + v * 0.25), v.powf(0.7))
        }
        ScenarioKind::FxWavelength => scale(col(u * 0.7 / sz + gf * 0.05), band_at(now3, u).powf(0.8)),
        ScenarioKind::FxSpectrum => {
            let mut out = [0.0f32; 3];
            for k in 0..3 {
                out = add(out, scale(tones[k], now3[k]));
            }
            out
        }
        ScenarioKind::FxScroll => {
            let b = spec((u - 0.5).abs() * 2.0 * (HIST - 1) as f32 * sz.min(1.0) + gf * 0.5);
            let mut out = [0.0f32; 3];
            for k in 0..3 {
                out = add(out, scale(tones[k], b[k].powf(1.3)));
            }
            out
        }
        ScenarioKind::FxEqualizer => {
            let v = band_at(now3, if n > 1 { gf / (nf - 1.0) } else { u }) * sz;
            if n <= 1 {
                // Un seul groupe : le bandeau lui-même montre le spectre.
                scale(col(u * 0.7), v)
            } else if (u - v).abs() < 0.02 && v > 0.05 {
                [255.0; 3]
            } else if u < v {
                col(gf / nf * 0.7 + u * 0.15)
            } else {
                [0.0; 3]
            }
        }
        ScenarioKind::FxBlocks => {
            let blocks = count(6.0);
            let j = ((u * blocks as f32) as u32).min(blocks - 1);
            scale(col(j as f32 / blocks as f32 + gf * 0.1), now3[((j + g as u32) % 3) as usize].powf(0.8))
        }
        ScenarioKind::FxBar => {
            let x = t - gf / nf * 0.25;
            let (k, f) = (cyc(x), x.rem_euclid(1.0));
            let e = f * f * (3.0 - 2.0 * f);
            // Aller sur un temps, retour sur le suivant.
            let on = if k % 2 == 0 { u <= e } else { u >= e };
            if on { rc(k / 2) } else { [0.0; 3] }
        }
        ScenarioKind::FxMultiBar => {
            let x = t - gf / nf * 0.25;
            let (k, f) = (cyc(x), x.rem_euclid(1.0));
            let e = (f * 2.0).min(1.0);
            let e = e * e * (3.0 - 2.0 * e);
            let covered = if k % 2 == 0 { u <= e } else { u >= 1.0 - e };
            if covered { rc(k) } else { rc(k.wrapping_sub(1)) }
        }
        ScenarioKind::FxRain => {
            let len = 0.12 * sz;
            let mut out = [0.0f32; 3];
            for k in 0..count(4.0) {
                let band = (k % 3) as usize;
                let pos = 1.0 - (secs * spd * (0.35 + 0.2 * band as f32) + hash01(strip, k, 81)).rem_euclid(1.0) * (1.0 + len);
                let d = u - pos;
                if (0.0..len).contains(&d) {
                    out = lit(out, scale(tones[band], (1.0 - d / len).powi(2) * (0.12 + 0.88 * now3[band])));
                }
            }
            out
        }
        ScenarioKind::FxStrobe => {
            let kick = if heard { m.kick } else { now3[0] };
            if kick > 0.75 {
                if auto { [255.0; 3] } else { pal }
            } else if hash01(id, (secs * 30.0) as u32, 82) < now3[2] * 0.15 * dn {
                tones[2]
            } else {
                [0.0; 3]
            }
        }
        ScenarioKind::FxMarching => {
            let walk = if heard { m.flow } else { t * 0.25 };
            let b = 0.3 + 0.7 * (0.5 + 0.5 * ((u * 4.0 / sz - walk * 2.0 * spd + gf * 0.3) * TAU).sin());
            scale(col(u * 0.5 / sz - walk * 0.6 * spd + gf * 0.1), b)
        }
        ScenarioKind::FxMelt => {
            let walk = if heard { m.flow } else { t * 0.25 };
            scale(col((u - 0.5).abs() * 2.0 / sz - walk * 0.8 * spd + gf * 0.1), 0.3 + 0.7 * now3[0].max(level))
        }
        ScenarioKind::FxLava => {
            let walk = if heard { m.flow } else { t * 0.25 };
            let y = walk * 0.6 * spd + secs * 0.05;
            let v = cloud(u * 3.0 / sz + gf * 1.7, y, 83);
            let blob = ((v - 0.35) * 3.0).clamp(0.0, 1.0);
            scale(if auto { mix([255.0, 30.0, 0.0], [255.0, 190.0, 0.0], v) } else { palette.at(v) }, 0.12 + 0.88 * blob)
        }
        ScenarioKind::FxScan => {
            let walk = if heard { m.flow } else { t * 0.25 };
            let pos = tri(walk * 0.5 * spd + gf * 0.13);
            let c = add(scale(tones[1], 0.4 + 0.6 * now3[1]), scale(tones[2], now3[2]));
            scale(add(c, scale(tones[0], now3[0])), gauss(u - pos, (0.03 + 0.12 * now3[0]) * sz))
        }
        ScenarioKind::FxPixels => {
            let k = cyc(t);
            if hash01(id, k, 84) > 0.15 * dn {
                return [0.0; 3];
            }
            scale(rc(id.wrapping_mul(7).wrapping_add(k)), now3[0].max(level * 0.6))
        }
        ScenarioKind::FxFire => {
            let flicker = smooth(id, secs * 7.0 * spd) - 0.5;
            let heat = ((0.25 + 0.95 * now3[0]) * sz - u + flicker * 0.45).clamp(0.0, 1.0);
            scale(if auto { Palette::Fire.at(heat) } else { palette.at(heat) }, heat.powf(0.6))
        }
        // ---- Tunnel : `depth` (0 : l'entrée, 1 : le fond), `around` (le tour de l'arche),
        // `up` (0 aux pieds, 1 au sommet). Les largeurs suivent l'écart entre deux arches : une
        // onde qui passe entre deux arches les éclaire toutes les deux, jamais le noir.
        ScenarioKind::TnRings => {
            // Un anneau entre à chaque temps ; il traverse en autant de temps qu'il y a d'anneaux.
            let rings = count(2.0) as f32;
            let x = depth * rings - t;
            let k = x.floor();
            let d = (x - k - 0.5).abs() / rings;
            let b = gauss(d, ring_w * 0.85 * sz);
            scale(col(-k * 0.19), b)
        }
        ScenarioKind::TnWarp => {
            // Chaque couloir (une place sur l'arche) a ses traits, chacun à sa vitesse ; ils
            // accélèrent en s'enfonçant, comme vus de l'intérieur.
            let lanes = (12.0 * dn).round().clamp(2.0, 48.0);
            let lane = (around * (lanes - 1.0)).round();
            let across = gauss(around * (lanes - 1.0) - lane, 0.4);
            let seed = lane as u32 * 31 + 5;
            let mut best = 0.0f32;
            for k in 0..2u32 {
                let p = (secs * (0.3 + 0.45 * hash01(seed, k, 3)) * spd + hash01(seed, k, 4)).fract();
                let head = p * (0.4 + p) * 1.1 - 0.1;
                let trail = (0.12 + 0.3 * p) * sz + ring_w;
                let d = head - depth;
                if (0.0..trail).contains(&d) {
                    best = best.max((1.0 - d / trail).powi(2));
                }
            }
            let c = if auto { mix([90.0, 150.0, 255.0], [255.0; 3], best * best) } else { palette.at(hash01(seed, 2, 9)) };
            scale(c, best * across)
        }
        ScenarioKind::TnHelix => {
            // Les bras tournent autour des arches ; un tour de décalage de l'entrée au fond.
            let arms = count(2.0).min(8) as f32;
            let x = (around + depth - t * 0.25) * arms;
            let k = x.round();
            let b = gauss((x - k) / arms, 0.07 * sz);
            scale(col(k.rem_euclid(arms) / arms + depth * 0.15), b)
        }
        ScenarioKind::TnVortex => {
            let turn = around * 0.5 / sz + depth * 0.5 - t * 0.125;
            let b = 0.4 + 0.6 * (0.5 + 0.5 * ((around * 2.0 + depth * 1.5 - t * 0.25) * TAU).sin());
            scale(col(turn), b)
        }
        ScenarioKind::TnShock => {
            // L'onde part sur le temps, arrive au fond avant le suivant, et laisse un sillage.
            let age = t.rem_euclid(1.0);
            let w = ring_w * sz;
            let pos = age * (1.0 + 3.0 * w) / 0.85 - w;
            let ring = gauss(depth - pos, w) * (1.0 - 0.5 * age);
            let wake = if depth < pos { 0.45 * (-(pos - depth) / 0.35).exp() * (1.0 - age) } else { 0.0 };
            let c = next(cyc(t));
            lit(scale(c, ring + wake), scale([255.0; 3], ring * ring * 0.6))
        }
        ScenarioKind::TnSound => {
            // L'entrée montre le son de l'instant, le fond celui d'il y a une seconde.
            let s = spec(depth * (HIST - 1) as f32 * sz.min(1.0));
            let v = band_at(s, up);
            let c = if up < 0.5 { mix(tones[0], tones[1], up * 2.0) } else { mix(tones[1], tones[2], up * 2.0 - 1.0) };
            scale(c, (v * 1.8).min(1.0).powf(1.2))
        }
        ScenarioKind::TnGate => {
            // La lumière monte des deux pieds et se rejoint au sommet ; chaque arche en retard
            // sur la précédente.
            let fill = tri(t * 0.25 - depth * 0.5 * sz) * 1.2 - 0.05;
            let edge = gauss(up - fill, 0.06);
            let body = if up <= fill { 0.3 + 0.5 * fill.min(1.0) } else { 0.0 };
            lit(scale(col(depth * 0.3 + t * 0.03), body), scale([255.0, 245.0, 230.0], edge))
        }
        ScenarioKind::TnScan => {
            // Quatre temps dans un sens, quatre dans l'autre ; la traîne reste derrière le mur.
            let x = (t * 0.25).rem_euclid(2.0);
            let (pos, dir) = if x > 1.0 { (2.0 - x, -1.0) } else { (x, 1.0) };
            let d = (pos - depth) * dir;
            let w = ring_w * 0.85 * sz;
            let head = gauss(d, w);
            let b = if d > 0.0 { head.max(0.55 * (-d / 0.22).exp()) } else { head };
            lit(scale(col(t * 0.03), b), scale([255.0; 3], head * head * 0.5))
        }
        ScenarioKind::TnChecker => {
            let cells = (4.0 / sz).round().clamp(1.0, 24.0);
            let row = (depth / step.max(1e-3) + 0.5).floor();
            let cell = (around * cells).floor().min(cells - 1.0);
            let beat = t.floor();
            let on = ((row + cell + beat) as i64).rem_euclid(2) == 0;
            let hit = 0.4 + 0.6 * (-t.rem_euclid(1.0) * 2.5).exp();
            if on { scale(col(beat * 0.07), hit) } else { scale(col(beat * 0.07 + 0.5), 0.1) }
        }
        ScenarioKind::TnFill => {
            // Quatre temps par couleur : le front arrive au fond aux quatre cinquièmes.
            let cycle = t / 4.0;
            let w = ring_w * 0.6;
            let front = cycle.rem_euclid(1.0) * 1.25 * (1.0 + 2.0 * w) - w;
            let c = if depth <= front { next(cyc(cycle)) } else { next(cyc(cycle - 1.0)) };
            lit(scale(c, 0.8), scale([255.0; 3], gauss(depth - front, w) * 0.9))
        }
        ScenarioKind::TnTide => {
            let s = secs * spd * 0.25;
            let swell = 0.5 + 0.5 * ((depth * 1.5 / sz - s) * TAU).sin();
            let ripple = 0.5 + 0.5 * ((depth * 0.7 + up * 0.5 + s * 0.6) * TAU).sin();
            scale(col(depth * 0.35 / sz + up * 0.1 - s * 0.2), 0.25 + 0.55 * swell + 0.2 * ripple)
        }
        ScenarioKind::TnVolley => {
            // L'arche du fond claque un demi-temps après celle de l'entrée.
            let d = t.rem_euclid(1.0) - depth * 0.5;
            let b = if d >= 0.0 { (-d * 9.0 / sz).exp() } else { 0.0 };
            let c = col(cyc(t) as f32 * 0.11 + depth * 0.15);
            scale(mix(c, [255.0; 3], b * b), b)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Projection {
    /// Vue de face : X → largeur de l'image, Y → hauteur.
    #[default]
    Front,
    /// Vue de dessus : X → largeur, Z → hauteur (le fond de la salle en haut).
    Top,
    /// Vue de côté : Z → largeur, Y → hauteur.
    Side,
}

impl Projection {
    pub const ALL: [Projection; 3] = [Projection::Front, Projection::Top, Projection::Side];

    pub fn name(self) -> &'static str {
        match self {
            Projection::Front => "De face",
            Projection::Top => "De dessus",
            Projection::Side => "De côté",
        }
    }

    /// Point de l'image (x vers la droite, y vers le haut) où tombe un point de la salle.
    fn flatten(self, p: [f32; 3]) -> [f32; 2] {
        match self {
            Projection::Front => [p[0], p[1]],
            Projection::Top => [p[0], p[2]],
            Projection::Side => [p[2], p[1]],
        }
    }
}

/// Une LED de l'installation, prête à être affichée et envoyée.
#[derive(Clone, Debug)]
pub struct Led {
    pub pos: [f32; 3],
    /// Point de l'image de sortie (0-1, y vers le bas) dont elle prend la couleur.
    pub uv: [f32; 2],
    /// Élément (index dans `fixtures`) et rang de la LED dans l'élément.
    pub fixture: usize,
    pub index: usize,
    /// Contrôleur (index dans `controllers`) et adresse de la LED chez lui.
    pub controller: Option<usize>,
    pub address: usize,
    /// Place dans le tunnel que forme l'installation (voir `tunnel_coords`) : profondeur (0 :
    /// l'entrée, 1 : le fond) et tour de l'arche (0 : au sol à gauche, 0,5 : au sommet, 1 : au
    /// sol à droite).
    pub tunnel: [f32; 2],
}

/// Repère « tunnel » des LEDs, pour les effets qui courent dans la profondeur d'une enfilade
/// d'arches. L'axe du tunnel est perpendiculaire aux arches : chaque élément vote pour la
/// direction horizontale à laquelle son plan fait face (ou, s'il est droit, pour la sienne :
/// une bande au sol longe le tunnel), au poids de ses LEDs. Sans vote (des colonnes) : la
/// direction où les éléments s'étalent le plus ; à défaut, la profondeur de la salle.
/// Tout vient de la position réelle des LEDs : arches en deux moitiés, câblées dans un sens ou
/// l'autre, bandes au sol, tunnel tourné dans la salle… jouent ensemble sans réglage.
fn tunnel_coords(leds: &mut [Led]) {
    if leds.is_empty() {
        return;
    }
    // Plages des éléments (leurs LEDs se suivent) et leurs centres.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (i, l) in leds.iter().enumerate() {
        match spans.last_mut() {
            Some(s) if leds[s.0].fixture == l.fixture => s.1 = i + 1,
            _ => spans.push((i, i + 1)),
        }
    }
    let centres: Vec<[f32; 3]> = spans
        .iter()
        .map(|&(a, b)| {
            let n = (b - a) as f32;
            [0, 1, 2].map(|k| leds[a..b].iter().map(|l| l.pos[k]).sum::<f32>() / n)
        })
        .collect();
    // Votes, en angle doublé : une direction et son opposée disent le même axe.
    let (mut vx, mut vz) = (0.0f32, 0.0f32);
    for &(a, b) in &spans {
        let n = b - a;
        if n < 3 {
            continue;
        }
        let (p0, p1, p2, p3) = (leds[a].pos, leds[a + n / 3].pos, leds[a + 2 * n / 3].pos, leds[b - 1].pos);
        let sub = |u: [f32; 3], v: [f32; 3]| [u[0] - v[0], u[1] - v[1], u[2] - v[2]];
        let normal = cross3(sub(p1, p0), sub(p2, p0));
        let along = sub(p3, p0);
        let len = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        // Élément plan (arche, anneau, matrice) : la normale de son plan ; droit : sa direction.
        let dir = if len(normal) > 0.05 * len(sub(p1, p0)) * len(sub(p2, p0)) { normal } else { along };
        let h = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt();
        // Presque vertical (une colonne, une arche couchée) : pas d'avis.
        if h < 0.5 * len(dir) || h < 1e-6 {
            continue;
        }
        let ang = dir[2].atan2(dir[0]) * 2.0;
        vx += ang.cos() * n as f32;
        vz += ang.sin() * n as f32;
    }
    let nc = centres.len() as f32;
    let mid = [0, 2].map(|k| centres.iter().map(|c| c[k]).sum::<f32>() / nc);
    let mut axis = if vx.hypot(vz) > 1e-3 {
        let a = vz.atan2(vx) * 0.5;
        [a.cos(), a.sin()]
    } else {
        // Étalement des centres : l'axe s'il est net, sinon la profondeur de la salle.
        let (mut sxx, mut szz, mut sxz) = (0.0f32, 0.0f32, 0.0f32);
        for c in &centres {
            let (x, z) = (c[0] - mid[0], c[2] - mid[1]);
            sxx += x * x;
            szz += z * z;
            sxz += x * z;
        }
        let a = 0.5 * (2.0 * sxz).atan2(sxx - szz);
        let (major, minor) = {
            let (c, s) = (a.cos(), a.sin());
            (sxx * c * c + 2.0 * sxz * c * s + szz * s * s, sxx * s * s - 2.0 * sxz * c * s + szz * c * c)
        };
        if major > 1e-4 && major > minor * 1.3 { [a.cos(), a.sin()] } else { [0.0, 1.0] }
    };
    // Sens : de l'avant de la salle vers le fond ; en travers, de gauche à droite.
    if axis[1] < -0.2 || (axis[1].abs() <= 0.2 && axis[0] < 0.0) {
        axis = [-axis[0], -axis[1]];
    }
    let floor = leds.iter().map(|l| l.pos[1]).fold(f32::MAX, f32::min);
    let top = leds.iter().map(|l| l.pos[1]).fold(f32::MIN, f32::max);
    // À droite de l'axe quand on regarde vers le fond : positif.
    let side_of = |l: &Led| (l.pos[0] - mid[0]) * axis[1] - (l.pos[2] - mid[1]) * axis[0];
    // Tout dans l'axe (une rangée de colonnes) : pas de tour d'arche, la hauteur en tient lieu.
    let wide = leds.iter().map(|l| side_of(l).abs()).fold(0.0f32, f32::max);
    let flat = wide < 0.25 * (top - floor);
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for l in leds.iter_mut() {
        let (x, z) = (l.pos[0] - mid[0], l.pos[2] - mid[1]);
        let depth = x * axis[0] + z * axis[1];
        let (side, h) = (side_of(l), (l.pos[1] - floor).max(0.0));
        lo = lo.min(depth);
        hi = hi.max(depth);
        let around = if flat { 0.5 * h / (top - floor).max(1e-3) } else { h.atan2(-side) / std::f32::consts::PI };
        l.tunnel = [depth, around.clamp(0.0, 1.0)];
    }
    let span = hi - lo;
    for l in leds.iter_mut() {
        l.tunnel[0] = if span > 1e-3 { (l.tunnel[0] - lo) / span } else { 0.5 };
    }
}

/// Écart entre deux arches, en profondeur de tunnel (0-1) : celui des éléments qui tiennent
/// chacun à une seule profondeur (arches, colonnes), pas des bandes qui longent le tunnel.
/// Sans au moins deux profondeurs : un huitième.
fn tunnel_step(leds: &[Led]) -> f32 {
    let mut depths: Vec<f32> = Vec::new();
    let mut i = 0;
    while i < leds.len() {
        let fixture = leds[i].fixture;
        let (mut lo, mut hi, mut j) = (f32::MAX, f32::MIN, i);
        while j < leds.len() && leds[j].fixture == fixture {
            lo = lo.min(leds[j].tunnel[0]);
            hi = hi.max(leds[j].tunnel[0]);
            j += 1;
        }
        if hi - lo < 0.03 {
            depths.push((lo + hi) * 0.5);
        }
        i = j;
    }
    depths.sort_by(f32::total_cmp);
    depths.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    match depths.len() {
        0 | 1 => 0.125,
        n => ((depths[n - 1] - depths[0]) / (n - 1) as f32).clamp(0.01, 1.0),
    }
}

/// Sorties d'un contrôleur, au sens de WLED : (sortie, première LED, nombre de LEDs).
#[derive(Clone, Debug, Default)]
pub struct ControllerLayout {
    pub outputs: Vec<(usize, usize, usize)>,
    pub total: usize,
    /// Plage d'adresses de chaque élément branché : (élément, début, nombre).
    pub fixtures: Vec<(usize, usize, usize)>,
}

impl LedSetup {
    pub fn sanitize(&mut self) {
        let mut seen = std::collections::HashSet::new();
        for c in &mut self.controllers {
            while !seen.insert(c.id) {
                c.id += 1;
            }
            c.order = c.order.min(ORDERS.len() - 1);
            if c.pins.is_empty() {
                c.pins.push(None);
            }
            c.lens.truncate(c.pins.len());
        }
        let mut seen = std::collections::HashSet::new();
        for f in &mut self.fixtures {
            while !seen.insert(f.id) {
                f.id += 1;
            }
            f.count = f.count.clamp(1, MAX_COUNT);
        }
        let mut seen = std::collections::HashSet::new();
        for s in &mut self.surfaces {
            while !seen.insert(s.id) {
                s.id += 1;
            }
            s.size = s.size.map(|v| v.max(0.01));
            s.crop = s.crop.map(|v| v.clamp(0.0, 1.0));
        }
        self.brightness = self.brightness.clamp(0.0, 1.0);
        self.fps = self.fps.clamp(5, 60);
        for c in &mut self.controllers {
            // Art-Net : univers sur 15 bits ; sACN : de 1 à 63999.
            let max = if c.protocol == Protocol::Sacn { 63_999 } else { 32_767 };
            c.universe = c.universe.clamp(c.protocol.first_universe(), max);
        }
    }

    pub fn controller_index(&self, id: u32) -> Option<usize> {
        self.controllers.iter().position(|c| c.id == id)
    }

    pub fn next_fixture_id(&self) -> u32 {
        self.fixtures.iter().map(|f| f.id).max().unwrap_or(0) + 1
    }

    /// Ajoute à cette scène une partie de la scène d'un autre projet (« un bout de projet dans
    /// un projet global »). Les identifiants sont renumérotés ; un contrôleur de même adresse
    /// (ou de même nom, sans adresse) et un groupe de bandeaux de même nom sont repris tels
    /// quels, les autres sont ajoutés ; les groupes d'objets suivent leurs membres.
    pub fn import_from(&mut self, other: &LedSetup, parts: ImportParts) -> Imported {
        let mut out = Imported::default();
        let mut sets: HashMap<u32, u32> = HashMap::new();
        let mut ctrls: HashMap<u32, u32> = HashMap::new();
        let mut groups: HashMap<u32, u32> = HashMap::new();
        if parts.fixtures {
            for f in &other.fixtures {
                let mut f = f.clone();
                f.id = self.next_fixture_id();
                f.controller = self.import_controller(other, f.controller, &mut ctrls, &mut out);
                f.group = self.import_group(other, f.group, &mut groups);
                f.set = self.import_set(other, f.set, &mut sets);
                out.fixtures.push(f.id);
                self.fixtures.push(f);
            }
        }
        if parts.decor {
            for s in &other.surfaces {
                let mut s = s.clone();
                s.id = self.next_surface_id();
                s.set = self.import_set(other, s.set, &mut sets);
                self.surfaces.push(s);
                out.surfaces += 1;
            }
        }
        if parts.dmx {
            for d in &other.dmx {
                let mut d = d.clone();
                d.id = self.next_dmx_id();
                d.set = self.import_set(other, d.set, &mut sets);
                self.dmx.push(d);
                out.dmx += 1;
            }
        }
        if parts.lasers {
            for l in &other.lasers {
                let mut l = l.clone();
                l.id = self.lasers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
                l.set = self.import_set(other, l.set, &mut sets);
                self.lasers.push(l);
                out.lasers += 1;
            }
        }
        out
    }

    fn import_set(&mut self, other: &LedSetup, id: u32, map: &mut HashMap<u32, u32>) -> u32 {
        let Some(g) = other.sets.iter().find(|g| g.id == id) else { return 0 };
        if let Some(&n) = map.get(&id) {
            return n;
        }
        let n = self.next_set_id();
        self.sets.push(LedGroup { id: n, ..g.clone() });
        map.insert(id, n);
        n
    }

    fn import_group(&mut self, other: &LedSetup, id: u32, map: &mut HashMap<u32, u32>) -> u32 {
        let Some(g) = other.groups.iter().find(|g| g.id == id) else { return 0 };
        if let Some(&n) = map.get(&id) {
            return n;
        }
        let n = match self.groups.iter().find(|h| h.name.trim().eq_ignore_ascii_case(g.name.trim())) {
            Some(h) => h.id,
            None => {
                let n = self.next_group_id();
                self.groups.push(LedGroup { id: n, ..g.clone() });
                n
            }
        };
        map.insert(id, n);
        n
    }

    fn import_controller(&mut self, other: &LedSetup, id: u32, map: &mut HashMap<u32, u32>, out: &mut Imported) -> u32 {
        let Some(c) = other.controllers.iter().find(|c| c.id == id) else { return 0 };
        if let Some(&n) = map.get(&id) {
            return n;
        }
        let host = c.host.trim();
        let same = self.controllers.iter().find(|h| {
            if host.is_empty() { h.host.trim().is_empty() && h.name.trim() == c.name.trim() } else { h.host.trim() == host }
        });
        let n = match same {
            Some(h) => h.id,
            None => {
                let n = self.next_controller_id();
                self.controllers.push(Controller { id: n, ..c.clone() });
                out.controllers += 1;
                n
            }
        };
        map.insert(id, n);
        n
    }

    /// Le contrôleur `c` reçoit les couleurs en direct : son interrupteur est sur ON, ou c'est
    /// le seul contrôleur (son interrupteur n'est alors pas affiché : il ne peut pas rester éteint).
    pub fn receives(&self, c: &Controller) -> bool {
        c.enabled || self.controllers.len() == 1
    }

    /// Range les éléments selon leur nom, en ordre naturel (« Colonne 2 » avant « Colonne 10 »).
    /// Le tri est stable : des noms identiques gardent leur ordre. Renvoie vrai si l'ordre a changé.
    pub fn sort_fixtures_by_name(&mut self) -> bool {
        let before: Vec<u32> = self.fixtures.iter().map(|f| f.id).collect();
        self.fixtures.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        self.fixtures.iter().map(|f| f.id).ne(before)
    }

    pub fn next_set_id(&self) -> u32 {
        self.sets.iter().map(|g| g.id).max().unwrap_or(0) + 1
    }

    /// Membres d'un groupe d'objets : éléments LED et objets du décor (index).
    pub fn set_members(&self, id: u32) -> (Vec<usize>, Vec<usize>) {
        let f = (0..self.fixtures.len()).filter(|&i| id != 0 && self.fixtures[i].set == id).collect();
        let s = (0..self.surfaces.len()).filter(|&i| id != 0 && self.surfaces[i].set == id).collect();
        (f, s)
    }

    /// Pivot d'un groupe : milieu en largeur et profondeur, au niveau de son point le plus bas.
    pub fn set_pivot(&self, id: u32) -> [f32; 3] {
        let (fs, ss) = self.set_members(id);
        let pts: Vec<[f32; 3]> = fs
            .iter()
            .map(|&i| self.fixtures[i].pos)
            .chain(ss.iter().map(|&i| self.surfaces[i].pos))
            .chain(self.dmx.iter().filter(|d| id != 0 && d.set == id).map(|d| d.pos))
            .chain(self.lasers.iter().filter(|l| id != 0 && l.set == id).map(|l| l.pos))
            .collect();
        if pts.is_empty() {
            return [0.0; 3];
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &pts {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        [(lo[0] + hi[0]) / 2.0, lo[1], (lo[2] + hi[2]) / 2.0]
    }

    /// Déplace tout le groupe.
    pub fn move_set(&mut self, id: u32, d: [f32; 3]) {
        let (fs, ss) = self.set_members(id);
        for i in fs {
            let p = &mut self.fixtures[i].pos;
            *p = [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
        }
        for i in ss {
            let p = &mut self.surfaces[i].pos;
            *p = [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
        }
        for x in self.dmx.iter_mut().filter(|x| id != 0 && x.set == id) {
            x.pos = [x.pos[0] + d[0], x.pos[1] + d[1], x.pos[2] + d[2]];
        }
        for x in self.lasers.iter_mut().filter(|x| id != 0 && x.set == id) {
            x.pos = [x.pos[0] + d[0], x.pos[1] + d[1], x.pos[2] + d[2]];
        }
    }

    /// Tourne tout le groupe autour de la verticale passant par son pivot.
    pub fn rotate_set(&mut self, id: u32, deg: f32) {
        let c = self.set_pivot(id);
        let a = deg.to_radians();
        let (sa, ca) = (a.sin(), a.cos());
        // Même sens que la rotation « cap » des objets (autour de Y).
        let turn = |p: &mut [f32; 3]| {
            let (dx, dz) = (p[0] - c[0], p[2] - c[2]);
            p[0] = c[0] + ca * dx + sa * dz;
            p[2] = c[2] - sa * dx + ca * dz;
        };
        let (fs, ss) = self.set_members(id);
        for i in fs {
            let f = &mut self.fixtures[i];
            turn(&mut f.pos);
            f.rot[0] = (f.rot[0] + deg).rem_euclid(360.0);
        }
        for i in ss {
            let s = &mut self.surfaces[i];
            turn(&mut s.pos);
            s.rot[0] = (s.rot[0] + deg).rem_euclid(360.0);
        }
        for x in self.dmx.iter_mut().filter(|x| id != 0 && x.set == id) {
            turn(&mut x.pos);
            x.rot[0] = (x.rot[0] + deg).rem_euclid(360.0);
        }
        for x in self.lasers.iter_mut().filter(|x| id != 0 && x.set == id) {
            turn(&mut x.pos);
            x.rot[0] = (x.rot[0] + deg).rem_euclid(360.0);
        }
    }

    /// Agrandit ou rétrécit tout le groupe (facteur `k`) autour de son pivot, le bas restant en place.
    /// Le nombre de LEDs ne change pas.
    pub fn scale_set(&mut self, id: u32, k: f32) {
        let k = k.clamp(0.05, 20.0);
        let c = self.set_pivot(id);
        let sc = |p: &mut [f32; 3]| {
            for i in 0..3 {
                p[i] = c[i] + (p[i] - c[i]) * k;
            }
        };
        let (fs, ss) = self.set_members(id);
        for i in fs {
            let f = &mut self.fixtures[i];
            sc(&mut f.pos);
            f.size = f.size.map(|v| v * k);
            for p in &mut f.points {
                *p = p.map(|v| v * k);
            }
        }
        for i in ss {
            let s = &mut self.surfaces[i];
            sc(&mut s.pos);
            s.size = s.size.map(|v| v * k);
            s.panels.gap *= k;
            s.panels.wave *= k;
            s.panels.sun *= k;
        }
        for x in self.dmx.iter_mut().filter(|x| id != 0 && x.set == id) {
            sc(&mut x.pos);
        }
        for x in self.lasers.iter_mut().filter(|x| id != 0 && x.set == id) {
            sc(&mut x.pos);
        }
    }

    /// Retire les groupes d'objets vides ou réduits à un seul membre.
    pub fn prune_sets(&mut self) {
        let keep: Vec<u32> = self
            .sets
            .iter()
            .map(|g| g.id)
            .filter(|&id| {
                let (f, s) = self.set_members(id);
                f.len() + s.len() + self.dmx.iter().filter(|d| d.set == id).count() + self.lasers.iter().filter(|l| l.set == id).count() > 1
            })
            .collect();
        self.sets.retain(|g| keep.contains(&g.id));
        for f in &mut self.fixtures {
            if !keep.contains(&f.set) {
                f.set = 0;
            }
        }
        for s in &mut self.surfaces {
            if !keep.contains(&s.set) {
                s.set = 0;
            }
        }
        for d in &mut self.dmx {
            if !keep.contains(&d.set) {
                d.set = 0;
            }
        }
        for l in &mut self.lasers {
            if !keep.contains(&l.set) {
                l.set = 0;
            }
        }
    }

    pub fn next_group_id(&self) -> u32 {
        self.groups.iter().map(|g| g.id).max().unwrap_or(0) + 1
    }

    /// Groupes automatiques : un groupe par élément (ou par paire symétrique, ou par rangée),
    /// dans l'ordre demandé ; des éléments à moins de 10 cm l'un de l'autre (selon cet ordre)
    /// forment un même groupe, sauf de gauche à droite.
    pub fn auto_groups(&mut self, order: GroupOrder) {
        let all = self.leds();
        let centers: Vec<[f32; 3]> = (0..self.fixtures.len())
            .map(|fi| {
                let p: Vec<[f32; 3]> = all.iter().filter(|l| l.fixture == fi).map(|l| l.pos).collect();
                let n = p.len().max(1) as f32;
                [0, 1, 2].map(|k| p.iter().map(|q| q[k]).sum::<f32>() / n)
            })
            .collect();
        let mid = if centers.is_empty() {
            0.0
        } else {
            let (lo, hi) = centers.iter().fold((f32::MAX, f32::MIN), |(a, b), c| (a.min(c[0]), b.max(c[0])));
            (lo + hi) / 2.0
        };
        // Clé de tri de chaque élément.
        let key = |c: [f32; 3]| match order {
            GroupOrder::CenterOut => (c[0] - mid).abs(),
            GroupOrder::LeftRight => c[0],
            GroupOrder::FrontBack => c[2],
        };
        let merge = order != GroupOrder::LeftRight;
        let mut idx: Vec<usize> = (0..self.fixtures.len()).collect();
        idx.sort_by(|&a, &b| key(centers[a]).total_cmp(&key(centers[b])));
        self.groups.clear();
        let mut last: Option<f32> = None;
        for i in idx {
            let k = key(centers[i]);
            if !merge || last.is_none_or(|l| (k - l).abs() > 0.1) {
                let id = self.next_group_id();
                self.groups.push(LedGroup { id, name: format!("Groupe {id}"), effect: None });
            }
            last = Some(k);
            self.fixtures[i].group = self.groups.last().unwrap().id;
        }
    }

    pub fn next_dmx_id(&self) -> u32 {
        self.dmx.iter().map(|d| d.id).max().unwrap_or(0) + 1
    }

    /// Première adresse libre de l'univers 0 pour `n` canaux.
    pub fn next_dmx_address(&self, n: usize) -> u16 {
        let end = self.dmx.iter().filter(|d| d.universe == 0).map(|d| d.last_address()).max().unwrap_or(0);
        if end as usize + n <= 512 { end + 1 } else { 1 }
    }

    pub fn next_surface_id(&self) -> u32 {
        self.surfaces.iter().map(|s| s.id).max().unwrap_or(0) + 1
    }

    pub fn next_controller_id(&self) -> u32 {
        self.controllers.iter().map(|c| c.id).max().unwrap_or(0) + 1
    }

    /// Répartition des LEDs d'un contrôleur (comme WLED : sortie après sortie).
    pub fn layout(&self, ctrl: usize) -> ControllerLayout {
        let Some(c) = self.controllers.get(ctrl) else {
            return ControllerLayout::default();
        };
        let mut l = ControllerLayout::default();
        // Un élément branché sur une sortie qui n'existe plus est rangé sur la dernière.
        let last = c.pins.len().max(1) - 1;
        for o in 0..=last {
            let start = l.total;
            for (i, f) in self.fixtures.iter().enumerate() {
                if f.controller == c.id && f.output.min(last) == o {
                    l.total += f.gap.min(MAX_COUNT) as usize;
                    let n = f.led_count();
                    l.fixtures.push((i, l.total, n));
                    l.total += n;
                }
            }
            // LEDs réservées (lues sur le contrôleur) : la sortie suivante commence après elles.
            l.total = l.total.max(start + c.reserved(o));
            if l.total > start {
                l.outputs.push((o, start, l.total - start));
            }
        }
        l
    }

    /// Toutes les LEDs, élément par élément, avec leur point dans l'image et leur adresse.
    pub fn leds(&self) -> Vec<Led> {
        let mut addr: HashMap<usize, (usize, usize)> = HashMap::new();
        for ci in 0..self.controllers.len() {
            for (fi, start, _) in self.layout(ci).fixtures {
                addr.insert(fi, (ci, start));
            }
        }
        let mut leds = Vec::new();
        for (fi, f) in self.fixtures.iter().enumerate() {
            let a = addr.get(&fi).copied();
            for (i, pos) in f.positions().into_iter().enumerate() {
                leds.push(Led {
                    pos,
                    uv: [0.5, 0.5],
                    fixture: fi,
                    index: i,
                    controller: a.map(|a| a.0),
                    address: a.map_or(0, |a| a.1 + i),
                    tunnel: [0.5, 0.5],
                });
            }
        }
        tunnel_coords(&mut leds);
        // Image calée sur un écran : chaque LED prend le point de l'écran qui lui fait face.
        if let Some(screen) = self.image_on.and_then(|id| self.surfaces.iter().find(|s| s.id == id)) {
            for led in &mut leds {
                led.uv = screen.image_uv(led.pos);
            }
            return leds;
        }
        // L'image couvre l'installation vue selon la projection choisie.
        let flat: Vec<[f32; 2]> = leds.iter().map(|l| self.projection.flatten(l.pos)).collect();
        if !flat.is_empty() {
            let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
            for p in &flat {
                for k in 0..2 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            let mut size = [(hi[0] - lo[0]).max(1e-3), (hi[1] - lo[1]).max(1e-3)];
            let mut center = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
            if !self.stretch {
                // Proportions gardées (image en 16:9 environ) : la plus grande dimension remplit l'image.
                let aspect = 16.0 / 9.0;
                if size[0] / size[1] > aspect {
                    size[1] = size[0] / aspect;
                } else {
                    size[0] = size[1] * aspect;
                }
            }
            // Une installation plate (une seule colonne vue de face…) prend une bande centrale.
            for k in 0..2 {
                if hi[k] - lo[k] < 1e-3 {
                    center[k] = lo[k];
                }
            }
            for (led, p) in leds.iter_mut().zip(flat) {
                let u = (p[0] - center[0]) / size[0] + 0.5;
                let v = 0.5 - (p[1] - center[1]) / size[1];
                led.uv = [u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)];
            }
        }
        leds
    }

    /// Exemple d'installation : deux rangées de quatre colonnes, de part et d'autre de la salle.
    pub fn columns_example(&mut self) {
        let ctrl = self.controllers.first().map_or(1, |c| c.id);
        let depth = self.room[1];
        self.fixtures = (0..8)
            .map(|i| {
                let left = i < 4;
                Fixture {
                    id: i as u32 + 1,
                    name: format!("{}{}", if left { "G" } else { "D" }, i % 4 + 1),
                    pos: [
                        if left { -0.37 } else { 0.37 } * self.room[0],
                        0.0,
                        (1.0 + 2.0 * (i % 4) as f32).min(depth - 0.5),
                    ],
                    controller: ctrl,
                    output: i,
                    ..Fixture::default()
                }
            })
            .collect();
    }
}

// ---------------------------------------------------------------- couleurs

/// Image de la sortie lue sur le GPU pour les LEDs (RGBA, lignes du bas vers le haut).
#[derive(Default)]
pub struct Frame {
    pub pixels: Vec<u8>,
    pub size: (u32, u32),
    /// Numéro de l'image (change à chaque lecture).
    pub serial: u64,
}

impl Frame {
    /// Couleur moyenne de toute l'image (un pixel sur 4 dans chaque sens), plus vive : les zones
    /// sombres comptent moins, pour garder la teinte dominante plutôt qu'un gris.
    pub fn average(&self) -> [f32; 3] {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        if w == 0 || h == 0 || self.pixels.len() < w * h * 4 {
            return [0.0; 3];
        }
        let (mut acc, mut wsum) = ([0.0f32; 3], 0.0f32);
        for y in (0..h).step_by(4) {
            for x in (0..w).step_by(4) {
                let i = (y * w + x) * 4;
                let p = [0, 1, 2].map(|k| f32::from(self.pixels[i + k]));
                let weight = 0.05 + p.iter().copied().fold(0.0, f32::max) / 255.0;
                for k in 0..3 {
                    acc[k] += p[k] * weight;
                }
                wsum += weight;
            }
        }
        acc.map(|v| v / wsum.max(1e-6))
    }

    /// Couleur moyenne autour d'un point (u, v : 0-1, v vers le bas).
    fn sample(&self, uv: [f32; 2]) -> [f32; 3] {
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        if w == 0 || h == 0 || self.pixels.len() < (w * h * 4) as usize {
            return [0.0; 3];
        }
        let x = (uv[0] * w as f32) as i32;
        // Les lignes lues sur le GPU commencent en bas.
        let y = ((1.0 - uv[1]) * h as f32) as i32;
        let mut acc = [0.0f32; 3];
        let mut n = 0.0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (px, py) = ((x + dx).clamp(0, w - 1), (y + dy).clamp(0, h - 1));
                let i = ((py * w + px) * 4) as usize;
                for k in 0..3 {
                    acc[k] += self.pixels[i + k] as f32;
                }
                n += 1.0;
            }
        }
        acc.map(|c| c / n)
    }
}

/// Teinte (0-1) → couleur pure.
pub fn hue(h: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    [r * 255.0, g * 255.0, b * 255.0]
}

/// Courbe des luminosités envoyées aux LEDs. Une LED à moitié de sa puissance paraît encore
/// presque aussi vive qu'à fond : envoyé tel quel, un curseur de luminosité ne semblait rien
/// faire jusqu'à ses derniers pour cent, puis tout s'éteignait d'un coup. Avec cette courbe,
/// 50 % paraît deux fois moins lumineux que 100 %, comme sur l'écran.
pub const DIM_GAMMA: f32 = 2.2;

/// Part de puissance à envoyer pour qu'une luminosité `x` (0-1) paraisse telle à l'œil.
pub fn dim_curve(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x >= 0.999 { 1.0 } else { x.powf(DIM_GAMMA) }
}

/// Ce que le simulateur montre de la luminosité générale : il baisse à peine, pour qu'on voie
/// toujours l'effet qui part aux LEDs, et ne s'éteint qu'à zéro.
pub fn sim_level(brightness: f32) -> f32 {
    brightness.clamp(0.0, 1.0).powf(0.25)
}

/// Couleurs d'une image, dans l'ordre de `leds`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rendered {
    /// Ce qui part aux contrôleurs.
    pub sent: Vec<[u8; 3]>,
    /// Ce que montre le simulateur : le même effet, presque sans la luminosité générale.
    pub shown: Vec<[u8; 3]>,
}

/// Couleur de chaque LED (même ordre que `leds`), telle qu'elle part aux contrôleurs.
#[cfg(test)]
pub fn colors(
    setup: &LedSetup,
    leds: &[Led],
    video: &VideoIn,
    time: f32,
    level: f32,
    flash: Option<(usize, f32)>,
    music: Music,
) -> Vec<[u8; 3]> {
    render(setup, leds, video, time, level, flash, music, &[]).sent
}

/// Couleurs de l'image. `group_cues` : la consigne du lecteur de chaque groupe qui a son propre
/// enchaînement ou son propre scénario musical (identifiant du groupe, consigne).
#[allow(clippy::too_many_arguments)]
pub fn render(
    setup: &LedSetup,
    leds: &[Led],
    video: &VideoIn,
    time: f32,
    level: f32,
    flash: Option<(usize, f32)>,
    music: Music,
    group_cues: &[(u32, crate::show::Cue)],
) -> Rendered {
    // Scénarios : rang du groupe de chaque élément.
    let (slots, n_groups) = scenario_slots(setup);
    let group_of: Vec<Option<usize>> = slots.into_iter().map(Some).collect();
    let inner = inner_slots(setup);
    let sc = &setup.scenario;
    // Temps des scénarios, avant la vitesse propre à chaque effet.
    let t_base = if sc.sync { music.beat } else { time * 2.0 };
    // Enchaînement : un scénario tiré au hasard par tranche de temps, avec un fondu.
    // (Calé sur les mesures, ou scénario musical : c'est la consigne `cue` qui dit quoi jouer.)
    let cue = music.cue;
    let (kind, fade) = if sc.chain && !cue.on {
        let secs = sc.chain_secs.max(3.0);
        let block = (time / secs).floor() as u32;
        // Les effets qui clignotent fort ne sont jamais tirés au hasard.
        let pool: Vec<ScenarioKind> = ScenarioKind::ALL.into_iter().filter(|k| !k.harsh()).collect();
        let k = pool[(hash01(block, 3, 9) * pool.len() as f32) as usize % pool.len()];
        let tin = time - block as f32 * secs;
        (k, (tin.min(secs - tin) / sc.chain_fade.max(0.01)).clamp(0.0, 1.0))
    } else {
        (sc.kind, 1.0)
    };
    // Boîte de l'installation, pour les balayages.
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for l in leds {
        for k in 0..3 {
            lo[k] = lo[k].min(l.pos[k]);
            hi[k] = hi[k].max(l.pos[k]);
        }
    }
    // Moitié repliée sur l'autre (miroir) : 0 aux deux bords, 1 au milieu.
    let fold = |x: f32| 1.0 - (2.0 * x - 1.0).abs();
    let sweep = |l: &Led, k: usize, tn: &Tune| {
        let span = (hi[k] - lo[k]).max(0.05);
        let mut x = (l.pos[k] - lo[k]) / span;
        if (k == 0 && tn.mirror.x) || (k == 1 && tn.mirror.y) {
            x = fold(x);
        }
        let front = (time * 0.4 * tn.speed).rem_euclid(1.3) - 0.15;
        let d = ((x - front) / (0.08 * tn.size.clamp(0.1, 8.0))).abs();
        let a = (1.0 - d).max(0.0);
        [a * 255.0, a * 255.0, a * 255.0]
    };
    let n_fix = setup.fixtures.len().max(1);
    let sound = setup.sound.factor(&music);
    let step = tunnel_step(leds);
    // Effet propre à chaque groupe de bandeaux (s'il en a un).
    let effect_of: Vec<Option<&GroupEffect>> = setup
        .fixtures
        .iter()
        .map(|f| setup.groups.iter().find(|g| g.id == f.group).and_then(|g| g.effect.as_ref()))
        .collect();
    // Consigne à suivre par chaque élément : celle de son groupe s'il a son propre effet,
    // sinon celle de l'effet général.
    let cue_of: Vec<Option<crate::show::Cue>> = setup
        .fixtures
        .iter()
        .enumerate()
        .map(|(k, f)| match effect_of[k] {
            Some(_) => group_cues.iter().find(|(id, _)| *id == f.group).map(|(_, c)| *c),
            None => Some(cue),
        })
        .map(|c| c.filter(|c| c.on))
        .collect();
    // Luminosité générale : sa part de puissance pour les LEDs, à peine marquée au simulateur.
    let (master_sent, master_shown) = (dim_curve(setup.brightness), sim_level(setup.brightness));
    let mut out = Rendered { sent: Vec::with_capacity(leds.len()), shown: Vec::with_capacity(leds.len()) };
    for l in leds {
        {
            let fx = effect_of.get(l.fixture).copied().flatten();
            // Luminosités propres à l'effet (fondus, consigne du scénario, jeux du drop).
            let mut lit = 1.0f32;
            let source = fx.map_or(setup.source, |e| e.source);
            // Réglages de l'effet : ceux du groupe s'il a le sien, sinon ceux de l'effet général.
            let tn = fx.map_or(&sc.tune, |e| &e.tune);
            let mir = tn.mirror;
            // Place dans l'image, repliée par les miroirs gauche ↔ droite et haut ↔ bas.
            let uv = [if mir.x { fold(l.uv[0]) * 0.5 } else { l.uv[0] }, if mir.y { fold(l.uv[1]) * 0.5 } else { l.uv[1] }];
            // Rang le long du bandeau : sens inversé, puis miroir autour du milieu.
            let len = setup.fixtures.get(l.fixture).map_or(1, Fixture::led_count).max(1);
            let mut index = l.index.min(len - 1);
            if tn.reverse {
                index = len - 1 - index;
            }
            let mut u = if len > 1 { index as f32 / (len - 1) as f32 } else { 0.5 };
            let mut span = len;
            if mir.strip {
                // Calculé depuis le rang replié : les deux moitiés donnent exactement la même valeur.
                index = index.min(len - 1 - index);
                u = if len > 1 { (index as f32 * 2.0 / (len - 1) as f32).min(1.0) } else { 0.5 };
                span = len.div_ceil(2);
            }
            let c = match source {
                Source::Video => video.sample(fx.and_then(|e| e.output).unwrap_or(video.main), uv),
                Source::VideoAverage => video.average(fx.and_then(|e| e.output).unwrap_or(video.main)),
                Source::Scenario => match group_of.get(l.fixture).copied().flatten() {
                    Some(g) => {
                        // Effet propre à un groupe : il se joue entre les bandeaux du groupe.
                        let (g, n_groups) = match (fx, inner.get(l.fixture)) {
                            (Some(_), Some(&slot)) => slot,
                            _ => (g, n_groups),
                        };
                        // Miroir entre les groupes : le premier joue avec le dernier.
                        let (g, n) = if mir.groups { (g.min(n_groups.saturating_sub(1 + g)), n_groups.div_ceil(2)) } else { (g, n_groups) };
                        let id = (l.fixture as u32) << 16 | index as u32;
                        // Un groupe qui a son scénario ne suit pas l'enchaînement général.
                        let (k, f) = fx.map_or((kind, fade), |e| (e.scenario, 1.0));
                        // Palette du groupe, sinon celle de l'effet général.
                        let p = fx.map(|e| e.palette).filter(|&p| p != Palette::Auto).unwrap_or(sc.palette);
                        // Place du bandeau parmi ceux de son groupe (les bandeaux décalés).
                        let sf = inner.get(l.fixture).map_or(0.0, |&(r, m)| r as f32 / m.max(1) as f32);
                        let spot = (l.fixture as u32, if fx.is_some() { 0.0 } else { sf }, span);
                        // Tunnel : du fond vers l'entrée, puis les miroirs entrée ↔ fond et gauche ↔ droite.
                        let mut tun = [l.tunnel[0], l.tunnel[1], step];
                        if tn.reverse {
                            tun[0] = 1.0 - tun[0];
                        }
                        if mir.groups {
                            tun[0] = fold(tun[0]);
                            tun[2] *= 2.0;
                        }
                        if mir.x {
                            tun[1] = fold(tun[1]) * 0.5;
                        }
                        if let Some(cue) = cue_of.get(l.fixture).copied().flatten() {
                            // Enchaînement calé sur la musique : l'effet du moment, fondu avec celui
                            // qu'il remplace ; paillettes de la montée, éclair du drop.
                            let own = |q: Palette| if q == Palette::Auto { p } else { q };
                            let mut c = scenario_color(tn, cue.kind, own(cue.palette), g, n, u, id, cue.t * tn.speed, time, &music, spot, tun);
                            if cue.mix < 1.0 {
                                let old = scenario_color(tn, cue.prev, own(cue.prev_palette), g, n, u, id, cue.prev_t * tn.speed, time, &music, spot, tun);
                                c = [0, 1, 2].map(|i| old[i] + (c[i] - old[i]) * cue.mix);
                            }
                            if cue.sparkle > 0.0 && hash01(id, (time * 30.0) as u32, 91) < cue.sparkle * 0.1 {
                                c = [255.0; 3];
                            }
                            // Jeu de luminosité du drop : le long des groupes, ou du tunnel s'il n'y en a qu'un.
                            let place = if n > 1 { g as f32 / (n - 1) as f32 } else { tun[0] };
                            lit = cue.brightness * cue.dim.at(place, g % 2 == 1);
                            c.map(|v| v + (255.0 - v) * cue.flash)
                        } else {
                            lit = f;
                            scenario_color(tn, k, p, g, n, u, id, t_base * tn.speed, time, &music, spot, tun)
                        }
                    }
                    None => [0.0; 3],
                },
                Source::Solid => fx.map_or(setup.test_color, |e| e.color).map(f32::from),
                Source::Rainbow => hue((uv[0] * 0.8 + uv[1] * 0.3) / tn.size.clamp(0.1, 8.0) - time * 0.25 * tn.speed),
                Source::Chase => {
                    let n = span as f32;
                    // Un tour en 3 s quelle que soit la longueur, avec une traîne.
                    let head = (time * tn.speed / 3.0).rem_euclid(1.0) * n;
                    let behind = (head - index as f32).rem_euclid(n);
                    let a = if behind < 1.0 { 1.0 } else { (1.0 - behind / (n * 0.15 * tn.size.clamp(0.1, 8.0)).max(3.0)).max(0.0) * 0.6 };
                    let h = hue(l.fixture as f32 / n_fix as f32);
                    if behind < 1.0 { [255.0; 3] } else { h.map(|v| v * a) }
                }
                Source::SweepX => sweep(l, 0, tn),
                Source::SweepY => sweep(l, 1, tn),
                Source::SweepZ => sweep(l, 2, tn),
                Source::Identify => {
                    if l.index == 0 {
                        [255.0; 3]
                    } else {
                        hue(l.fixture as f32 / n_fix as f32).map(|v| v * 0.7)
                    }
                }
                Source::Off => [0.0; 3],
            };
            // Couleurs décalées ou désaturées (pas le repérage, qui garde ses couleurs).
            let c = if tn.recolors() && source != Source::Identify { tn.recolor(c, time) } else { c };
            let byte = |v: f32| v.round().clamp(0.0, 255.0) as u8;
            // Élément qui clignote (repérage) : blanc / noir, les autres éteints.
            match flash {
                Some((f, t)) => {
                    let c = if f == l.fixture && (t * 4.0).fract() < 0.5 { [200u8; 3] } else { [0u8; 3] };
                    out.sent.push(c);
                    out.shown.push(c);
                }
                None => {
                    // Son : un groupe qui a son effet peut ne pas y réagir.
                    let react = if fx.is_none_or(|e| e.sound) { sound } else { 1.0 };
                    // Tout ce qui baisse la lumière passe par la courbe avant de partir aux LEDs :
                    // un creux à 40 % y paraît alors à 40 %, comme au simulateur.
                    let lit = (lit * level * react * fx.map_or(1.0, |e| e.brightness)).clamp(0.0, 1.0);
                    let (sent, shown) = (dim_curve(lit) * master_sent, lit * master_shown);
                    out.sent.push(c.map(|v| byte(v * sent)));
                    out.shown.push(c.map(|v| byte(v * shown)));
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- envoi DDP

/// Paquets DDP (en-tête de 10 octets) pour une image RGB complète.
pub fn ddp_packets(rgb: &[u8], seq: u8) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let chunks: Vec<&[u8]> = if rgb.is_empty() { vec![&[][..]] } else { rgb.chunks(DDP_CHUNK).collect() };
    let last = chunks.len() - 1;
    for (i, chunk) in chunks.into_iter().enumerate() {
        let mut p = Vec::with_capacity(10 + chunk.len());
        // Version 1, « push » sur le dernier paquet : WLED affiche l'image complète.
        p.push(if i == last { 0x41 } else { 0x40 });
        p.push(seq & 0x0F);
        p.push(0x0B); // RGB, 8 bits par canal
        p.push(0x01); // sortie par défaut
        p.extend_from_slice(&((i * DDP_CHUNK) as u32).to_be_bytes());
        p.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
        p.extend_from_slice(chunk);
        out.push(p);
    }
    out
}

/// Paquets Art-Net ou sACN pour une image RGB complète : 170 LEDs par univers, à partir de
/// l'univers `first`. Le dernier univers est complété par du noir.
pub fn universe_packets(rgb: &[u8], protocol: Protocol, first: u16, seq: u8) -> Vec<Vec<u8>> {
    rgb.chunks(PIXELS_PER_UNIVERSE * 3)
        .enumerate()
        .filter_map(|(i, chunk)| {
            let universe = u16::try_from(usize::from(first) + i).ok()?;
            let mut data = [0u8; 512];
            data[..chunk.len()].copy_from_slice(chunk);
            Some(match protocol {
                // Art-Net : le numéro de séquence 0 veut dire « sans séquence ».
                Protocol::Sacn => crate::dmx::sacn_packet(universe, seq, &data, b"OZ-Mapping-LEDs!"),
                _ => crate::dmx::artnet_packet(universe, seq % 255 + 1, &data),
            })
        })
        .collect()
}

/// Image à envoyer à un contrôleur.
struct Packet {
    host: String,
    protocol: Protocol,
    universe: u16,
    rgb: Vec<u8>,
}

/// Envoi en arrière-plan : la résolution des noms et l'UDP ne bloquent jamais l'interface.
pub struct Sender {
    tx: SyncSender<Packet>,
    /// Dernier état de chaque contrôleur (adresse) : Ok(heure du dernier envoi) ou erreur.
    pub status: Arc<Mutex<HashMap<String, Result<Instant, String>>>>,
}

impl Default for Sender {
    fn default() -> Self {
        Self::new()
    }
}

impl Sender {
    pub fn new() -> Self {
        // Assez de place pour une image de chaque contrôleur, même nombreux.
        let (tx, rx) = mpsc::sync_channel::<Packet>(64);
        let status = Arc::new(Mutex::new(HashMap::new()));
        let st = status.clone();
        std::thread::spawn(move || send_loop(rx, st));
        Self { tx, status }
    }

    /// Envoie une image (RGB) à un contrôleur ; perdue si l'envoi a du retard.
    pub fn send(&mut self, c: &Controller, rgb: Vec<u8>) {
        let _ = self.tx.try_send(Packet { host: c.host.trim().to_owned(), protocol: c.protocol, universe: c.universe, rgb });
    }
}

/// Adresse d'un contrôleur : résolue (ou non) à tel moment, résolution en cours.
#[derive(Clone, Copy)]
struct Resolved {
    addr: Option<SocketAddr>,
    at: Instant,
    busy: bool,
}

fn send_loop(rx: Receiver<Packet>, status: Arc<Mutex<HashMap<String, Result<Instant, String>>>>) {
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(e) => {
            status.lock().unwrap().insert(String::new(), Err(format!("socket UDP : {e}")));
            return;
        }
    };
    // Les noms se résolvent à part (un « .local » ou un contrôleur éteint peut prendre des
    // secondes) : les autres contrôleurs continuent de recevoir pendant ce temps.
    let addrs: Arc<Mutex<HashMap<String, Resolved>>> = Arc::new(Mutex::new(HashMap::new()));
    // Numéro de l'image, compté pour chaque contrôleur : un contrôleur écarte les images dont le
    // numéro lui semble en retard, et un compteur commun à tous lui faisait voir des trous
    // (assez grands, à onze contrôleurs ou plus, pour qu'il jette des images).
    let mut counts: HashMap<String, u32> = HashMap::new();
    for p in rx {
        if p.host.is_empty() || p.rgb.is_empty() {
            continue;
        }
        let count = counts.entry(p.host.clone()).or_insert(0);
        *count = count.wrapping_add(1);
        let count = *count;
        let entry = addrs.lock().unwrap().get(&p.host).copied();
        let addr = match entry {
            Some(r) if r.addr.is_some() => r.addr,
            Some(r) if r.busy || r.at.elapsed() < Duration::from_secs(5) => None,
            _ => {
                addrs.lock().unwrap().insert(p.host.clone(), Resolved { addr: None, at: Instant::now(), busy: true });
                let (addrs, status, host) = (addrs.clone(), status.clone(), p.host.clone());
                std::thread::spawn(move || {
                    let a = resolve(&host, DDP_PORT);
                    if let Err(e) = &a {
                        status.lock().unwrap().insert(host.clone(), Err(e.to_string()));
                    }
                    addrs.lock().unwrap().insert(host, Resolved { addr: a.ok(), at: Instant::now(), busy: false });
                });
                None
            }
        };
        let Some(mut addr) = addr else { continue };
        // Le port suit le protocole, sauf s'il est écrit dans l'adresse (« hôte:port »).
        if !p.host.contains(':') {
            addr.set_port(p.protocol.port());
        }
        let packets = match p.protocol {
            Protocol::Ddp => ddp_packets(&p.rgb, (count % 15 + 1) as u8),
            proto => universe_packets(&p.rgb, proto, p.universe, (count % 256) as u8),
        };
        let mut res = Ok(Instant::now());
        for pkt in packets {
            if let Err(e) = socket.send_to(&pkt, addr) {
                res = Err(format!("envoi : {e}"));
                break;
            }
        }
        status.lock().unwrap().insert(p.host, res);
    }
}

/// « 192.168.1.20 », « wled.local » ou « hôte:port » → adresse (port par défaut `port`).
fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    let with_port = if host.contains(':') { host.to_owned() } else { format!("{host}:{port}") };
    with_port
        .to_socket_addrs()
        .with_context(|| format!("adresse {host} introuvable"))?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| anyhow!("adresse {host} introuvable"))
}

// ---------------------------------------------------------------- API JSON de WLED

/// Requête HTTP vers WLED (GET sans corps, POST avec), réponse JSON.
pub fn http_json(host: &str, path: &str, body: Option<&Value>, timeout: Duration) -> Result<Value> {
    let host = host.trim().trim_start_matches("http://").trim_end_matches('/');
    if host.is_empty() {
        bail!("adresse du contrôleur non renseignée");
    }
    let addr = resolve(host, 80)?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).with_context(|| format!("{host} ne répond pas"))?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let req = format!(
        "{} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nAccept: application/json\r\n{}\r\n",
        if body.is_some() { "POST" } else { "GET" },
        if body.is_some() {
            format!("Content-Type: application/json\r\nContent-Length: {}\r\n", payload.len())
        } else {
            String::new()
        }
    );
    s.write_all(req.as_bytes())?;
    s.write_all(payload.as_bytes())?;
    let raw = read_http_response(&mut s).with_context(|| format!("réponse de {host}"))?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| anyhow!("réponse invalide"))?;
    let head = String::from_utf8_lossy(&raw[..split]).to_lowercase();
    let mut body = raw[split + 4..].to_vec();
    let status = head.split_whitespace().nth(1).unwrap_or("");
    if status == "401" || status == "403" {
        // WLED verrouillé : réglages protégés par un code PIN (Security & Updates > Settings PIN).
        bail!("{host} refuse l'accès à {path} : ses réglages sont protégés par un code PIN. Ouvrez l'interface de WLED, saisissez le code (ou retirez-le dans Config > Security), puis réessayez");
    }
    if !status.starts_with('2') {
        bail!("{host} : erreur HTTP {status} sur {path}");
    }
    if head.contains("transfer-encoding: chunked") {
        body = dechunk(&body);
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&body).context("réponse JSON invalide")
}

/// Lit une réponse HTTP entière sans attendre que le serveur ferme la connexion : WLED 16
/// garde la connexion ouverte malgré « Connection: close », et attendre la fin du flux faisait
/// échouer chaque lecture au bout du délai. On s'arrête dès que le corps annoncé est arrivé
/// (Content-Length, ou dernier bloc d'une réponse « chunked »), sinon à la fermeture.
fn read_http_response(s: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..split]).to_lowercase();
            let body = &raw[split + 4..];
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok());
            let done = match length {
                Some(n) => body.len() >= n,
                None if head.contains("transfer-encoding: chunked") => body.ends_with(b"0\r\n\r\n"),
                None => false,
            };
            if done {
                return Ok(raw);
            }
        }
        match s.read(&mut buf) {
            Ok(0) => return Ok(raw),
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(eol) = b.windows(2).position(|w| w == b"\r\n") else { break };
        let len = std::str::from_utf8(&b[..eol])
            .ok()
            .and_then(|l| usize::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).ok())
            .unwrap_or(0);
        b = &b[eol + 2..];
        if len == 0 || b.len() < len {
            break;
        }
        out.extend_from_slice(&b[..len]);
        b = b.get(len + 2..).unwrap_or(&[]);
    }
    out
}

/// Une sortie LED configurée dans WLED (un « bus »).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WledBus {
    /// Pin de données (aucune : sortie réseau, ou pins illisibles).
    pub pin: Option<u8>,
    /// Première LED et nombre de LEDs, dans la numérotation du contrôleur.
    pub start: usize,
    pub len: usize,
    /// Ordre des couleurs (index dans `ORDERS`), s'il est de ceux qu'on connaît.
    pub order: Option<usize>,
    /// Type de LED au sens de WLED (22 : WS2812, 30 : SK6812 RGBW, 80 et plus : sortie réseau…).
    pub kind: u8,
}

/// Un segment de WLED : une plage de LEDs, nommée ou non.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WledSegment {
    pub id: u32,
    pub start: usize,
    pub stop: usize,
    /// Nom donné dans WLED (vide : aucun).
    pub name: String,
    /// Joué depuis l'autre bout.
    pub rev: bool,
}

/// Un élément LED à créer, ou à mettre à jour, pour reproduire ce qui est configuré dans un
/// contrôleur : un segment, ou la part d'un segment qui tient sur une sortie.
#[derive(Clone, Debug, PartialEq)]
pub struct WledItem {
    pub name: String,
    /// Le nom vient de WLED (sinon : « Segment 3 », fabriqué ici).
    pub named: bool,
    /// Sortie (rang dans `WledInfo::buses`).
    pub bus: usize,
    /// LEDs laissées noires avant lui sur sa sortie, et son nombre de LEDs.
    pub gap: usize,
    pub len: usize,
    pub reverse: bool,
}

/// Ce que dit un contrôleur WLED de lui-même.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WledInfo {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub leds: u64,
    /// Sorties configurées, dans l'ordre des adresses.
    pub buses: Vec<WledBus>,
    /// Segments actifs, dans l'ordre des adresses.
    pub segments: Vec<WledSegment>,
    pub order: Option<usize>,
    /// Fabricant annoncé (« WLED », ou la marque d'un contrôleur vendu avec WLED) et produit.
    pub brand: String,
    pub product: String,
    /// Les sorties n'ont pas pu être lues (le contrôleur répond, mais pas sa configuration) : pourquoi.
    pub cfg_error: Option<String>,
    /// Les segments n'ont pas pu être lus : pourquoi.
    pub seg_error: Option<String>,
    /// Matrice 2D (largeur, hauteur) : ses segments sont des rectangles, pas des plages de LEDs.
    pub matrix: Option<(u32, u32)>,
    /// Réglages de WLED qui déplacent les couleurs reçues en direct : affichage sur le seul
    /// segment principal, et décalage de la première LED.
    pub main_only: bool,
    pub offset: i64,
}

impl WledInfo {
    pub fn summary(&self) -> String {
        let base = format!("{} · WLED {} · {} · {} LEDs sur {} sortie(s)", self.name, self.version, self.arch, self.leds, self.buses.len());
        match &self.cfg_error {
            Some(e) => format!("{base} — sorties et pins non lues : {e}"),
            None if self.segments.is_empty() => base,
            None => format!("{base} · {} segment(s)", self.segments.len()),
        }
    }

    /// Déchiffre `/json/info`, `/json/cfg` et `/json/state` (les deux derniers peuvent manquer).
    pub fn parse(info: &Value, cfg: &Value, state: &Value) -> Self {
        let num = |v: &Value| v.as_u64().map_or(0, |n| n as usize);
        let mut buses: Vec<WledBus> = cfg["hw"]["led"]["ins"]
            .as_array()
            .map(|ins| {
                ins.iter()
                    .map(|b| {
                        let kind = b["type"].as_u64().unwrap_or(22).min(255) as u8;
                        WledBus {
                            // Sortie réseau : ses « pins » sont les octets d'une adresse IP.
                            pin: if kind >= 80 { None } else { b["pin"][0].as_u64().and_then(|p| u8::try_from(p).ok()) },
                            start: num(&b["start"]),
                            len: num(&b["len"]),
                            // Les quatre bits du haut : échange du canal blanc.
                            order: b["order"].as_u64().map(|o| (o & 15) as usize).filter(|o| *o < ORDERS.len()),
                            kind,
                        }
                    })
                    .filter(|b| b.len > 0)
                    .collect()
            })
            .unwrap_or_default();
        buses.sort_by_key(|b| b.start);
        let mut segments: Vec<WledSegment> = state["seg"]
            .as_array()
            .map(|segs| {
                segs.iter()
                    .enumerate()
                    .map(|(k, g)| WledSegment {
                        id: g["id"].as_u64().map_or(k as u32, |v| v as u32),
                        start: num(&g["start"]),
                        stop: num(&g["stop"]),
                        name: g["n"].as_str().unwrap_or("").trim().to_owned(),
                        rev: g["rev"].as_bool().unwrap_or(false),
                    })
                    .filter(|g| g.stop > g.start)
                    .collect()
            })
            .unwrap_or_default();
        segments.sort_by_key(|g| (g.start, g.id));
        let m = &info["leds"]["matrix"];
        let live = &cfg["if"]["live"];
        Self {
            name: info["name"].as_str().unwrap_or("WLED").to_owned(),
            version: info["ver"].as_str().unwrap_or("?").to_owned(),
            arch: info["arch"].as_str().unwrap_or("?").to_owned(),
            leds: info["leds"]["count"].as_u64().unwrap_or(0),
            order: buses.first().and_then(|b| b.order),
            buses,
            segments,
            brand: info["brand"].as_str().unwrap_or("WLED").to_owned(),
            product: info["product"].as_str().unwrap_or("").to_owned(),
            cfg_error: None,
            seg_error: None,
            matrix: m["w"].as_u64().zip(m["h"].as_u64()).map(|(w, h)| (w as u32, h as u32)).filter(|&(w, h)| w > 0 && h > 1),
            main_only: live["mso"].as_bool().unwrap_or(false),
            offset: live["offset"].as_i64().unwrap_or(0),
        }
    }

    /// Les éléments LED que décrit cette configuration, dans l'ordre des adresses : un par
    /// segment et par sortie qu'il occupe (un segment à cheval sur deux sorties donne deux
    /// éléments : un élément n'est branché que sur une sortie). Sans segment lisible, ou sur une
    /// matrice : un élément par sortie. Les LEDs qu'aucun segment n'utilise restent noires
    /// (`gap`), celles qu'un segment reprend à un autre ne sont comptées qu'une fois.
    pub fn items(&self) -> Vec<WledItem> {
        let whole = self.segments.is_empty() || self.matrix.is_some();
        let mut out = Vec::new();
        for (b, bus) in self.buses.iter().enumerate() {
            let (lo, hi) = (bus.start, bus.start + bus.len);
            if whole {
                out.push(WledItem { name: format!("Sortie {}", b + 1), named: false, bus: b, gap: 0, len: bus.len, reverse: false });
                continue;
            }
            let mut cursor = lo;
            for g in &self.segments {
                let (a, z) = (g.start.max(lo).max(cursor), g.stop.min(hi));
                if z <= a {
                    continue;
                }
                // Segment à cheval sur plusieurs sorties : la sortie est dite dans le nom.
                let split = g.start < lo || g.stop > hi;
                let base = if g.name.is_empty() { format!("Segment {}", g.id) } else { g.name.clone() };
                out.push(WledItem {
                    name: if split { format!("{base} · S{}", b + 1) } else { base },
                    named: !g.name.is_empty(),
                    bus: b,
                    gap: a - cursor,
                    len: z - a,
                    reverse: g.rev,
                });
                cursor = z;
            }
        }
        out
    }

    /// Ce qui, dans les réglages du contrôleur, empêche les couleurs envoyées d'arriver à la
    /// bonne LED (à corriger dans WLED : Config > Sync Interfaces > Realtime).
    pub fn warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        if self.main_only {
            w.push("WLED n'affiche les couleurs reçues que sur son segment principal (« Use main segment only ») : décochez cette option dans Config > Sync Interfaces > Realtime.".to_owned());
        }
        if self.offset != 0 {
            w.push(format!("WLED décale les couleurs reçues de {} LED(s) (« Realtime LED offset ») : remettez 0 dans Config > Sync Interfaces > Realtime.", self.offset));
        }
        if let Some((w2, h)) = self.matrix {
            w.push(format!("Matrice {w2} × {h} : ses segments sont des rectangles, l'import crée un élément par sortie."));
        }
        w
    }
}

pub fn read_controller(host: &str) -> Result<WledInfo> {
    let t = Duration::from_secs(4);
    let info = http_json(host, "/json/info", None, t)?;
    read_controller_with(host, &info)
}

/// Suite de la lecture, une fois `/json/info` reçu.
fn read_controller_with(host: &str, info: &Value) -> Result<WledInfo> {
    let t = Duration::from_secs(4);
    let (cfg, cfg_error) = match http_json(host, "/json/cfg", None, t) {
        Ok(v) if v["hw"]["led"]["ins"].is_array() => (v, None),
        Ok(v) => (v, Some("la configuration reçue ne contient pas de sorties LED".to_owned())),
        Err(e) => (Value::Null, Some(format!("{e:#}"))),
    };
    let (state, seg_error) = match http_json(host, "/json/state", None, t) {
        Ok(v) if v["seg"].is_array() => (v, None),
        Ok(_) => (Value::Null, Some("l'état reçu ne contient pas de segments".to_owned())),
        Err(e) => (Value::Null, Some(format!("{e:#}"))),
    };
    Ok(WledInfo { cfg_error, seg_error, ..WledInfo::parse(info, &cfg, &state) })
}

/// Bilan d'un import depuis un contrôleur : éléments créés (id), mis à jour, débranchés.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WledImport {
    pub created: Vec<u32>,
    pub updated: usize,
    pub unplugged: usize,
    /// Le rangement par nom a été coupé : l'ordre des éléments suit celui du fil.
    pub sort_off: bool,
    /// Pour chaque segment importé, dans l'ordre : l'élément de la scène qu'il met à jour
    /// (son nom et son nombre de LEDs d'avant), ou rien s'il en crée un.
    pub matched: Vec<Option<(String, u32)>>,
}

impl LedSetup {
    /// Reporte sur le contrôleur `id` ce qui vient d'être lu : pins, ordre des couleurs et LEDs
    /// réservées de chaque sortie. Les éléments déjà branchés gardent leur pin : avant, les pins
    /// lues remplaçaient la liste telle quelle, et les éléments branchés sur une sortie que le
    /// contrôleur n'avait pas se retrouvaient tous sur la dernière.
    /// Renvoie, pour chaque sortie lue (dans l'ordre des adresses), son rang chez nous.
    pub fn apply_wled(&mut self, id: u32, info: &WledInfo) -> Vec<usize> {
        let Some(ci) = self.controller_index(id) else { return Vec::new() };
        if let Some(o) = info.order {
            self.controllers[ci].order = o;
        }
        if info.buses.is_empty() {
            return Vec::new();
        }
        let old = self.controllers[ci].pins.clone();
        let place = |pin: Option<u8>| pin.and_then(|p| old.iter().position(|q| *q == Some(p)));
        // Les sorties lues se retrouvent dans notre liste, dans le même ordre : la liste (celle
        // d'un modèle, dans l'ordre de son bornier) est gardée, seules les longueurs changent.
        let found: Vec<Option<usize>> = info.buses.iter().map(|b| place(b.pin)).collect();
        let kept = found.iter().all(Option::is_some) && found.windows(2).all(|w| w[0] < w[1]);
        let c = &mut self.controllers[ci];
        if kept {
            c.lens = vec![0; old.len()];
            let map: Vec<usize> = found.into_iter().flatten().collect();
            for (b, &o) in info.buses.iter().zip(&map) {
                c.lens[o] = b.len as u32;
            }
            return map;
        }
        // Sinon notre liste n'était pas celle de ce contrôleur (autre modèle, pins inconnues) :
        // elle devient la sienne, dans l'ordre de ses adresses. Chaque ancienne sortie va là où
        // est sa pin ; sinon elle garde son rang, s'il est libre (la deuxième reste la deuxième).
        let n = info.buses.len();
        let mut pins: Vec<Option<u8>> = info.buses.iter().map(|b| b.pin).collect();
        let mut lens: Vec<u32> = info.buses.iter().map(|b| b.len as u32).collect();
        let by_pin: Vec<Option<usize>> = old.iter().map(|pin| pin.and_then(|p| pins[..n].iter().position(|q| *q == Some(p)))).collect();
        let mut moved: Vec<usize> = Vec::with_capacity(old.len());
        for (o, pin) in old.iter().enumerate() {
            let at = match by_pin[o] {
                Some(k) => k,
                None if o < n && !by_pin.contains(&Some(o)) => o,
                // Sortie que le contrôleur n'a pas : gardée au bout si des éléments y sont branchés.
                None if self.fixtures.iter().any(|f| f.controller == id && f.output.min(old.len() - 1) == o) => {
                    pins.push(*pin);
                    lens.push(0);
                    pins.len() - 1
                }
                None => usize::MAX,
            };
            moved.push(at);
        }
        for f in self.fixtures.iter_mut().filter(|f| f.controller == id) {
            let to = moved[f.output.min(old.len() - 1)];
            if to != usize::MAX {
                f.output = to;
            }
        }
        let c = &mut self.controllers[ci];
        c.pins = pins;
        c.lens = lens;
        // La liste n'est plus celle du modèle choisi (sauf un modèle aux pins « à lire », qui
        // vient justement de les recevoir).
        if !MODELS.iter().any(|(name, p)| *name == c.model && p.len() == c.pins.len() && p.iter().all(Option::is_none)) {
            c.model.clear();
        }
        (0..n).collect()
    }

    /// Reproduit dans la scène ce qui est configuré dans le contrôleur `id` : un élément LED par
    /// segment (voir `WledInfo::items`), branché à la bonne sortie, dans l'ordre du fil. Un
    /// élément déjà branché au même rang de la même sortie (ou de même nom) est mis à jour : il
    /// garde sa forme et sa place dans la scène. Les nouveaux sont des colonnes posées côte à
    /// côte à partir de `at`. Les éléments en trop sont débranchés, pas supprimés.
    pub fn import_wled(&mut self, id: u32, info: &WledInfo, at: [f32; 3]) -> WledImport {
        let outs = self.apply_wled(id, info);
        let mut res = WledImport::default();
        let Some(ci) = self.controller_index(id) else { return res };
        if outs.is_empty() {
            return res;
        }
        let items = info.items();
        // Éléments déjà branchés, dans l'ordre du fil (identifiants), sortie par sortie.
        let mut free: Vec<(usize, u32)> = self.layout(ci).fixtures.iter().map(|&(fi, _, _)| (self.fixtures[fi].output, self.fixtures[fi].id)).collect();
        let mut order: Vec<u32> = Vec::with_capacity(items.len());
        let mut spot = 0;
        for it in &items {
            let out = outs[it.bus];
            let same_name = |fid: u32| self.fixtures.iter().any(|f| f.id == fid && f.name.trim().eq_ignore_ascii_case(it.name.trim()));
            // Même nom d'abord ; sinon le premier encore libre de cette sortie.
            let hit = free.iter().position(|&(_, fid)| same_name(fid)).or_else(|| free.iter().position(|&(o, _)| o == out));
            let fid = match hit {
                Some(k) => {
                    res.updated += 1;
                    let fid = free.remove(k).1;
                    res.matched.push(self.fixtures.iter().find(|f| f.id == fid).map(|f| (f.name.clone(), f.led_count() as u32)));
                    fid
                }
                None => {
                    res.matched.push(None);
                    let fid = self.next_fixture_id();
                    let mut f = Fixture::new(FixtureKind::Column, fid, it.name.clone());
                    f.pos = [at[0] + 0.5 * spot as f32, at[1], at[2]];
                    // Hauteur à 30 LEDs par mètre, faute de mieux : on la règle ensuite.
                    f.size[0] = (it.len as f32 / 30.0).clamp(0.5, 3.0);
                    spot += 1;
                    self.fixtures.push(f);
                    res.created.push(fid);
                    fid
                }
            };
            let f = self.fixtures.iter_mut().find(|f| f.id == fid).unwrap();
            // Un nom donné dans WLED remplace le nôtre ; « Segment 3 » ne remplace rien.
            if it.named {
                f.name = it.name.clone();
            }
            f.controller = id;
            f.output = out;
            f.gap = it.gap as u32;
            f.reverse = it.reverse;
            match f.kind {
                // Matrice : ses lignes suivent si la largeur tombe juste ; sinon c'est une bande.
                FixtureKind::Matrix if it.len as u32 % f.cols.max(1) == 0 => f.rows = it.len as u32 / f.cols.max(1),
                FixtureKind::Matrix => {
                    f.kind = FixtureKind::Strip;
                    f.count = (it.len as u32).clamp(1, MAX_COUNT);
                }
                _ => f.count = (it.len as u32).clamp(1, MAX_COUNT),
            }
            order.push(fid);
        }
        // Éléments en trop : débranchés (ils restent dans la scène).
        for (_, fid) in free {
            if let Some(f) = self.fixtures.iter_mut().find(|f| f.id == fid) {
                f.controller = 0;
                res.unplugged += 1;
            }
        }
        // L'ordre de la liste est l'ordre sur le fil : les éléments du contrôleur se suivent
        // comme dans le contrôleur, à la place du premier d'entre eux.
        let first = self.fixtures.iter().position(|f| order.contains(&f.id)).unwrap_or(0);
        let before = self.fixtures[..first].len();
        let mut taken: Vec<Fixture> = Vec::with_capacity(order.len());
        for fid in &order {
            if let Some(k) = self.fixtures.iter().position(|f| f.id == *fid) {
                taken.push(self.fixtures.remove(k));
            }
        }
        let at_rank = before.min(self.fixtures.len());
        self.fixtures.splice(at_rank..at_rank, taken);
        // Un rangement par nom déferait cet ordre au premier renommage.
        if self.auto_sort {
            let mut sorted = self.clone();
            if sorted.sort_fixtures_by_name() && sorted.layout(ci).fixtures.iter().map(|x| sorted.fixtures[x.0].id).ne(self.layout(ci).fixtures.iter().map(|x| self.fixtures[x.0].id)) {
                self.auto_sort = false;
                res.sort_off = true;
            }
        }
        res
    }

    /// Écarts entre notre répartition des LEDs du contrôleur `ci` et celle lue sur lui : tant
    /// qu'il y en a, les couleurs n'arrivent pas aux bonnes LEDs. Vide : tout concorde.
    pub fn wled_gaps(&self, ci: usize, info: &WledInfo) -> Vec<String> {
        let Some(c) = self.controllers.get(ci) else { return Vec::new() };
        if info.buses.is_empty() {
            return Vec::new();
        }
        let ours = self.layout(ci).outputs;
        let mut out = Vec::new();
        for (o, start, len) in &ours {
            let pin = c.pins.get(*o).copied().flatten();
            match info.buses.iter().find(|b| pin.is_some() && b.pin == pin).or_else(|| info.buses.iter().find(|b| pin.is_none() && b.start == *start)) {
                Some(b) if b.start == *start && b.len == *len => {}
                Some(b) => out.push(format!("S{} : LEDs {}–{} ici, {}–{} dans le contrôleur", o + 1, start, start + len - 1, b.start, b.start + b.len - 1)),
                None => out.push(format!("S{} ({} LEDs) n'est pas configurée dans le contrôleur", o + 1, len)),
            }
        }
        for b in &info.buses {
            let used = ours.iter().any(|(o, _, _)| match (b.pin, c.pins.get(*o).copied().flatten()) {
                (Some(p), Some(q)) => p == q,
                _ => false,
            }) || ours.iter().any(|(_, start, _)| *start == b.start);
            if !used {
                out.push(format!("le contrôleur a une sortie de {} LEDs{} qui n'est pas utilisée ici", b.len, b.pin.map_or(String::new(), |p| format!(" (pin {p})"))));
            }
        }
        out
    }
}

// ---------------------------------------------------------------- recherche sur le réseau

/// Recherche des contrôleurs WLED (ESP32, Gledopto…) du réseau local : avancement et trouvailles.
#[derive(Default)]
pub struct Scan {
    pub running: bool,
    /// Adresses essayées, sur combien.
    pub done: usize,
    pub total: usize,
    /// Contrôleurs trouvés : adresse IP et ce qu'ils disent d'eux.
    pub found: Vec<(Ipv4Addr, WledInfo)>,
    /// Réseau parcouru (« 192.168.1.x »), ou ce qui a empêché la recherche.
    pub note: String,
}

/// Les 254 adresses du réseau de `ip` (masque /24, celui des box), sans `ip` elle-même.
pub fn subnet_hosts(ip: Ipv4Addr) -> Vec<Ipv4Addr> {
    let [a, b, c, own] = ip.octets();
    (1..=254).filter(|d| *d != own).map(|d| Ipv4Addr::new(a, b, c, d)).collect()
}

/// `/json/info` est-il celui d'un WLED ? (Un Gledopto est un ESP32 livré avec WLED.)
fn is_wled(info: &Value) -> bool {
    info["ver"].is_string() && info["leds"].is_object()
}

/// Essaie une adresse : un WLED y répond-il ? Rapide quand il n'y a personne.
fn probe_wled(ip: Ipv4Addr, port: u16) -> Option<WledInfo> {
    let host = format!("{ip}:{port}");
    TcpStream::connect_timeout(&SocketAddr::from((ip, port)), Duration::from_millis(600)).ok()?;
    let info = http_json(&host, "/json/info", None, Duration::from_millis(2500)).ok()?;
    if !is_wled(&info) {
        return None;
    }
    read_controller_with(&host, &info).ok()
}

/// Parcourt `hosts` (toutes les adresses à la fois, par paquets) et range les WLED trouvés
/// dans `scan`, au fur et à mesure. Bloque jusqu'à la fin : à lancer dans un fil.
pub fn scan_wled(hosts: Vec<Ipv4Addr>, port: u16, scan: &Arc<Mutex<Scan>>) {
    {
        let mut s = scan.lock().unwrap();
        s.running = true;
        s.done = 0;
        s.total = hosts.len();
        s.found.clear();
    }
    let queue = Arc::new(Mutex::new(hosts));
    let workers: Vec<_> = (0..64)
        .map(|_| {
            let (queue, scan) = (queue.clone(), scan.clone());
            std::thread::spawn(move || loop {
                let Some(ip) = queue.lock().unwrap().pop() else { break };
                let hit = probe_wled(ip, port);
                let mut s = scan.lock().unwrap();
                s.done += 1;
                if let Some(info) = hit {
                    s.found.push((ip, info));
                    s.found.sort_by_key(|f| f.0);
                }
            })
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    scan.lock().unwrap().running = false;
}

/// Sorties à écrire dans WLED pour la répartition `layout`, à partir de celles qu'il a déjà
/// (`current`, le tableau `hw.led.ins` de sa configuration). Une sortie qui existe déjà sur la
/// même pin garde tous ses réglages (type de LED, sens, LEDs sautées, pin d'horloge, courant…) :
/// seules sa place, sa longueur et l'ordre des couleurs changent. Une sortie nouvelle reprend
/// ceux de la première. Les pins sont connues (vérifié par `push_config`).
fn wled_outputs(current: &Value, ctrl: &Controller, layout: &ControllerLayout) -> Vec<Value> {
    let known = current.as_array().cloned().unwrap_or_default();
    let fresh = known.first().filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({"type": 22, "skip": 0, "ref": false}));
    layout
        .outputs
        .iter()
        .filter_map(|&(o, start, len)| {
            let pin = ctrl.pins.get(o).copied().flatten()?;
            let mut e = match known.iter().find(|b| b["pin"][0].as_u64() == Some(u64::from(pin))) {
                Some(b) => b.clone(),
                None => {
                    let mut e = fresh.clone();
                    e["pin"] = json!([pin]);
                    e["rev"] = json!(false);
                    e
                }
            };
            e["start"] = json!(start);
            e["len"] = json!(len);
            // Les quatre bits du haut (échange du canal blanc) sont gardés.
            e["order"] = json!(e["order"].as_u64().unwrap_or(0) & !15 | ctrl.order as u64);
            if e.get("type").is_none() {
                e["type"] = json!(22);
            }
            Some(e)
        })
        .collect()
}

/// Écrit les sorties dans WLED, redémarre le contrôleur, puis crée un segment par élément.
/// `progress` reçoit l'étape en cours.
pub fn push_config(
    host: &str,
    ctrl: &Controller,
    layout: &ControllerLayout,
    names: &[(String, bool)],
    progress: &dyn Fn(String),
) -> Result<String> {
    let t = Duration::from_secs(5);
    if layout.outputs.is_empty() {
        bail!("aucun élément n'est branché sur ce contrôleur");
    }
    for (o, _, _) in &layout.outputs {
        if ctrl.pins.get(*o).copied().flatten().is_none() {
            bail!("pin de la sortie {} inconnue : « Lire le contrôleur » ou saisissez-la", o + 1);
        }
    }
    progress("Lecture de la configuration actuelle…".into());
    let cur = http_json(host, "/json/cfg", None, t)?;
    let ins = wled_outputs(&cur["hw"]["led"]["ins"], ctrl, layout);
    progress("Envoi des sorties LED…".into());
    http_json(host, "/json/cfg", Some(&json!({"hw": {"led": {"total": layout.total, "ins": ins}}})), t)?;
    progress("Redémarrage du contrôleur…".into());
    let _ = http_json(host, "/json/state", Some(&json!({"rb": true})), t);
    std::thread::sleep(Duration::from_secs(4));
    let mut back = false;
    for _ in 0..30 {
        if http_json(host, "/json/info", None, Duration::from_secs(2)).is_ok() {
            back = true;
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    if !back {
        bail!("le contrôleur ne répond plus après le redémarrage");
    }
    progress("Création des segments…".into());
    let mut segs: Vec<Value> = layout
        .fixtures
        .iter()
        .zip(names)
        .enumerate()
        .map(|(i, (&(_, start, n), (name, rev)))| {
            json!({"id": i, "start": start, "stop": start + n, "n": name, "rev": rev, "on": true})
        })
        .collect();
    let used = segs.len();
    segs.extend((used..16).map(|i| json!({"id": i, "stop": 0})));
    http_json(host, "/json/state", Some(&json!({"seg": segs})), t)?;
    Ok(format!("OK : {} sortie(s), {} LEDs, {} segment(s)", layout.outputs.len(), layout.total, used))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Donne ses octets puis échoue comme un délai dépassé : une connexion restée ouverte.
    struct OpenConn(std::io::Cursor<Vec<u8>>);
    impl std::io::Read for OpenConn {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(std::io::ErrorKind::TimedOut.into()),
                n => Ok(n),
            }
        }
    }

    #[test]
    fn http_response_read_without_waiting_for_close() {
        let r = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"a\":1}".to_vec();
        assert_eq!(read_http_response(&mut OpenConn(std::io::Cursor::new(r.clone()))).unwrap(), r);
        let c = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"a\":1}\r\n0\r\n\r\n".to_vec();
        assert_eq!(read_http_response(&mut OpenConn(std::io::Cursor::new(c.clone()))).unwrap(), c);
        // Sans longueur annoncée : jusqu'à la fermeture.
        let e = b"HTTP/1.1 200 OK\r\n\r\n{}".to_vec();
        assert_eq!(read_http_response(&mut std::io::Cursor::new(e.clone())).unwrap(), e);
    }

    #[test]
    fn arch_is_upper_half_ring_on_its_feet() {
        let a = Fixture { pos: [0.0, 0.0, 2.0], size: [1.0, 1.0], count: 61, ..Fixture::new(FixtureKind::Arch, 1, "A".into()) };
        let p = a.positions();
        let near = |u: [f32; 3], v: [f32; 3]| u.iter().zip(v).all(|(x, y)| (x - y).abs() < 1e-4);
        assert!(near(p[0], [-1.0, 0.0, 2.0]), "pied gauche : {:?}", p[0]);
        assert!(near(p[30], [0.0, 1.0, 2.0]), "sommet : {:?}", p[30]);
        assert!(near(p[60], [1.0, 0.0, 2.0]), "pied droit : {:?}", p[60]);
        assert!(p.iter().all(|q| q[1] >= -1e-4));
    }

    #[test]
    fn every_scenario_lights_up_with_every_palette() {
        let sc = ScenarioSettings::default();
        for kind in ScenarioKind::ALL {
            for palette in Palette::ALL {
                let mut lit = false;
                for step in 0..400 {
                    let secs = step as f32 * 0.05;
                    for g in 0..4 {
                        for i in 0..30u32 {
                            let u = i as f32 / 29.0;
                            let c = scenario_color(&sc.tune, kind, palette, g, 4, u, (g as u32) << 16 | i, secs * 2.0, secs, &Music { level: 0.5, ..Music::default() }, (g as u32, 0.0, 30), [g as f32 / 3.0, u, 1.0 / 3.0]);
                            assert!(c.iter().all(|v| v.is_finite() && (-0.01..=255.01).contains(v)), "{} / {} : {c:?}", kind.name(), palette.name());
                            lit |= c.iter().any(|&v| v > 20.0);
                        }
                    }
                }
                assert!(lit, "{} / {} n'allume rien", kind.name(), palette.name());
            }
        }
        // L'enchaînement au hasard ne tire jamais le stroboscope ni les éclairs.
        assert!(ScenarioKind::ALL.iter().filter(|k| k.harsh()).count() == 5);
    }

    #[test]
    fn scenario_plays_on_fixtures_without_group() {
        // Groupes existants mais vides, colonnes sans groupe : chacune a son rang.
        let mut s = LedSetup::default();
        s.groups.push(LedGroup { id: 1, name: "rouge".into(), effect: None });
        s.groups.push(LedGroup { id: 2, name: "vague".into(), effect: None });
        for id in 1..=3 {
            s.fixtures.push(Fixture::new(FixtureKind::Column, id, format!("C{id}")));
        }
        assert_eq!(scenario_slots(&s), (vec![0, 1, 2], 3));
        // Un groupe utilisé passe en premier ; les autres suivent.
        s.fixtures[2].group = 2;
        s.fixtures[0].group = 2;
        assert_eq!(scenario_slots(&s), (vec![0, 1, 0], 2));
        // Et les LEDs s'allument bien en scénario.
        s.source = Source::Scenario;
        s.fixtures[0].group = 0;
        s.fixtures[2].group = 0;
        let leds = s.leds();
        let lit = (0..40).any(|k| {
            let music = Music { beat: k as f32 * 0.25, level: 0.8, env: 0.5, kick: 0.8, ..Music::default() };
            colors(&s, &leds, &VideoIn::default(), k as f32 * 0.25, 1.0, None, music).iter().any(|c| c.iter().any(|&v| v > 0))
        });
        assert!(lit, "le scénario doit allumer des LEDs sans groupe");
    }

    #[test]
    fn import_merges_another_scene() {
        // Projet global : un contrôleur, un groupe « rouge », une colonne.
        let mut global = LedSetup::default();
        global.controllers[0].host = "192.168.1.99".into();
        global.groups.push(LedGroup { id: 1, name: "rouge".into(), effect: None });
        global.fixtures.push(Fixture { group: 1, ..Fixture::new(FixtureKind::Column, 1, "C1".into()) });
        // Autre projet : même contrôleur (id différent) et un second, groupe « Rouge », un objet groupé.
        let mut other = LedSetup::default();
        other.controllers = vec![
            Controller { host: "192.168.1.99".into(), ..Controller::new(7, "ESP", 0) },
            Controller { host: "192.168.1.50".into(), ..Controller::new(8, "ESP 2", 0) },
        ];
        other.groups.push(LedGroup { id: 5, name: "Rouge".into(), effect: None });
        other.sets.push(LedGroup { id: 3, name: "Rond".into(), effect: None });
        other.fixtures.push(Fixture { controller: 7, group: 5, set: 3, ..Fixture::new(FixtureKind::Column, 1, "R1".into()) });
        other.fixtures.push(Fixture { controller: 8, set: 3, ..Fixture::new(FixtureKind::Column, 2, "R2".into()) });
        other.surfaces.push(Surface { id: 1, set: 3, ..Surface::default() });
        let parts = ImportParts { fixtures: true, decor: true, dmx: true, lasers: true };
        let got = global.import_from(&other, parts);
        assert_eq!(got.fixtures, [2, 3]);
        assert_eq!((got.surfaces, got.controllers), (1, 1));
        let r1 = &global.fixtures[1];
        assert_eq!((r1.controller, r1.group), (global.controllers[0].id, 1));
        assert_eq!(global.fixtures[2].controller, global.controllers[1].id);
        assert_eq!(global.groups.len(), 1);
        assert_eq!(global.sets.len(), 1);
        let set = global.sets[0].id;
        assert!(global.fixtures[1].set == set && global.fixtures[2].set == set && global.surfaces[0].set == set);
        // Sans le décor : seuls les éléments LED arrivent.
        let mut g2 = LedSetup::default();
        let got = g2.import_from(&other, ImportParts { decor: false, ..parts });
        assert_eq!((got.fixtures.len(), g2.surfaces.len()), (2, 0));
    }

    #[test]
    fn change_spreads_to_other_selected_fixtures() {
        let before = Fixture { group: 1, pos: [1.0, 0.0, 2.0], ..Fixture::new(FixtureKind::Column, 1, "A".into()) };
        let mut other = Fixture { group: 3, pos: [4.0, 0.0, 5.0], count: 99, ..Fixture::new(FixtureKind::Column, 2, "B".into()) };
        let after = Fixture { kind: FixtureKind::Strip, group: 2, pos: [1.5, 0.0, 2.0], name: "A2".into(), ..before.clone() };
        spread_change(&before, &after, &mut other);
        assert_eq!((other.kind, other.group, other.count), (FixtureKind::Strip, 2, 99));
        assert_eq!(other.pos, [4.5, 0.0, 5.0]);
        assert_eq!(other.name, "B");
    }

    #[test]
    fn strip_mirror_is_symmetric_and_reverse_flips() {
        let mut s = LedSetup::default();
        s.fixtures.push(Fixture { count: 41, ..Fixture::new(FixtureKind::Column, 1, "C".into()) });
        s.source = Source::Scenario;
        s.scenario.sync = false;
        let leds = s.leds();
        let play = |s: &LedSetup, kind| {
            let mut s = s.clone();
            s.scenario.kind = kind;
            colors(&s, &leds, &VideoIn::default(), 1.3, 1.0, None, Music::default())
        };
        // Sans miroir, le feu n'est pas symétrique ; avec, les deux moitiés se répondent.
        let plain = play(&s, ScenarioKind::Fire);
        assert!((0..20).any(|i| plain[i] != plain[40 - i]));
        // Sens inversé : la même image, depuis l'autre bout (effet sans hasard par LED).
        let wave = play(&s, ScenarioKind::Gradient);
        s.scenario.tune.reverse = true;
        let back = play(&s, ScenarioKind::Gradient);
        assert!((0..41).all(|i| wave[i] == back[40 - i]) && wave != back);
        s.scenario.tune.reverse = false;
        s.scenario.tune.mirror.strip = true;
        // (Les effets tunnel suivent la place des LEDs dans la salle, pas le sens des bandeaux :
        // ils ont leurs propres miroirs.)
        for kind in ScenarioKind::ALL.into_iter().filter(|k| !k.tunnel()) {
            let c = play(&s, kind);
            assert!((0..20).all(|i| c[i] == c[40 - i]), "{kind:?}");
        }
    }

    #[test]
    fn old_scenario_settings_still_load() {
        // `speed` et `comets` étaient à plat dans le scénario : ils vont dans ses réglages.
        let sc: ScenarioSettings = serde_json::from_str(r#"{"kind":"Comets","speed":2.5,"sync":false,"comets":7,"palette":"Fire"}"#).unwrap();
        assert_eq!((sc.kind, sc.tune.speed, sc.tune.comets, sc.palette), (ScenarioKind::Comets, 2.5, 7, Palette::Fire));
        assert_eq!((sc.tune.size, sc.tune.saturation, sc.chain_fade), (1.0, 1.0, 1.0));
        let back: ScenarioSettings = serde_json::from_str(&serde_json::to_string(&sc).unwrap()).unwrap();
        assert_eq!(back, sc);
    }

    #[test]
    fn session_ron_loads_old_and_new_scenarios() {
        // La session de l'app est en RON : ancien scénario (vitesse à plat), puis aller-retour.
        let old: LedSetup = ron::from_str(
            "(source:Scenario,scenario:(kind:Stars,speed:2.0,comets:7),groups:[(id:2,name:\"P\",effect:Some((source:Scenario,scenario:Comets)))],\
             fixtures:[(id:3,name:\"Ciel\",kind:Sky,pos:(0.0,2.6,4.5),count:400,size:(5.6,8.6),group:2)])",
        )
        .unwrap();
        assert_eq!((old.scenario.kind, old.scenario.tune.speed, old.scenario.tune.comets), (ScenarioKind::Stars, 2.0, 7));
        // Rien de ce qui est venu depuis n'est dans ce vieux fichier : valeurs par défaut.
        assert!(!old.scenario.show.on && old.scenario.chain_bars == 0 && old.fixtures[0].gap == 0);
        let mut s = old.clone();
        s.scenario.tune.mirror.strip = true;
        s.groups[0].effect.as_mut().unwrap().tune.size = 2.0;
        // Scénario musical retouché, hasard calé sur les mesures, sorties réservées, LEDs noires.
        s.scenario.show = crate::show::Preset::Tunnel.show();
        s.scenario.show.drop.kinds.push(ScenarioKind::Strobe);
        s.scenario.show.calm.palette = Palette::Ice;
        s.scenario.show.sensitivity = 1.5;
        s.scenario.chain_bars = 8;
        s.fixtures[0].gap = 3;
        s.controllers.push(Controller { lens: vec![30, 0, 29], ..Controller::new(1, "ESP", 0) });
        let back: LedSetup = ron::from_str(&ron::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        // Valeurs hors bornes dans un fichier : ramenées dans leurs bornes à la lecture.
        let wild: LedSetup = ron::from_str("(scenario:(chain_bars:9999,show:(on:true,bars:0,flash:7.0,calm:(speed:0.3,brightness:-1.0))))").unwrap();
        let sh = &wild.scenario.show;
        assert_eq!((wild.scenario.chain_bars, sh.bars, sh.flash, sh.calm.speed, sh.calm.brightness), (64, 1, 1.0, 0.5, 0.0));
    }

    #[test]
    fn group_effect_plays_between_its_strips() {
        // Quatre colonnes dans un groupe qui a sa vague : elle passe de l'une à l'autre.
        let mut s = LedSetup::default();
        for id in 1..=4 {
            s.fixtures.push(Fixture { group: 1, count: 5, ..Fixture::new(FixtureKind::Column, id, format!("C{id}")) });
        }
        let effect = GroupEffect { source: Source::Scenario, scenario: ScenarioKind::Wave, ..GroupEffect::default() };
        s.groups.push(LedGroup { id: 1, name: "G".into(), effect: Some(effect) });
        s.scenario.sync = false;
        let c = colors(&s, &s.leds(), &VideoIn::default(), 0.7, 1.0, None, Music::default());
        let per_strip: std::collections::HashSet<[u8; 3]> = c.chunks(5).map(|k| k[0]).collect();
        assert_eq!(per_strip.len(), 4, "{per_strip:?}");
        assert_eq!(inner_slots(&s), vec![(0, 4), (1, 4), (2, 4), (3, 4)]);
    }

    #[test]
    fn scan_finds_a_wled_and_skips_other_servers() {
        // Deux serveurs sur 127.0.0.1 et 127.0.0.2 (même port) : un WLED, et une box qui répond autre chose.
        let serve = |ip: Ipv4Addr, port: u16, wled: bool| {
            let l = std::net::TcpListener::bind((ip, port)).unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for mut c in l.incoming().flatten() {
                    let mut buf = [0u8; 1024];
                    let n = c.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let body = if !wled {
                        r#"{"router":true}"#.to_owned()
                    } else if req.contains("/json/info") {
                        r#"{"ver":"0.15.0","name":"Gledopto salon","brand":"WLED","product":"FOSS","arch":"esp32","leds":{"count":120}}"#.to_owned()
                    } else if req.contains("/json/state") {
                        r#"{"on":true,"seg":[{"id":0,"start":0,"stop":60,"n":"Bar"},{"id":1,"start":60,"stop":120,"rev":true}]}"#.to_owned()
                    } else {
                        r#"{"hw":{"led":{"ins":[{"pin":[16],"len":120,"order":0}]}}}"#.to_owned()
                    };
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                }
            });
            port
        };
        let port = serve(Ipv4Addr::new(127, 0, 0, 1), 0, true);
        // macOS n'a que 127.0.0.1 en boucle locale : le second serveur est facultatif.
        let other = Ipv4Addr::new(127, 0, 0, 2);
        if std::net::TcpListener::bind((other, 0)).is_ok() {
            serve(other, port, false);
        }
        let scan = Arc::new(Mutex::new(Scan::default()));
        scan_wled(vec![Ipv4Addr::new(127, 0, 0, 1), other], port, &scan);
        let s = scan.lock().unwrap();
        assert!(!s.running && s.done == 2);
        assert_eq!(s.found.len(), 1);
        let (ip, info) = &s.found[0];
        assert_eq!((ip.to_string().as_str(), info.name.as_str(), info.leds), ("127.0.0.1", "Gledopto salon", 120));
        assert_eq!(info.buses.iter().map(|b| (b.pin, b.len)).collect::<Vec<_>>(), vec![(Some(16), 120)]);
        // Les segments sont lus avec le reste (là où la lecture s'arrêtait aux pins).
        assert_eq!(info.segments.iter().map(|g| (g.name.as_str(), g.start, g.stop, g.rev)).collect::<Vec<_>>(), vec![("Bar", 0, 60, false), ("", 60, 120, true)]);
        assert_eq!(subnet_hosts(Ipv4Addr::new(192, 168, 1, 20)).len(), 253);
    }

    #[test]
    fn sound_effects_follow_the_bands_and_their_history() {
        // Historique : un coup de graves il y a quelques crans se retrouve à sa place.
        let mut track = MusicTrack::default();
        let mut m = Music::default();
        for k in 0..20 {
            let bands = if k == 10 { [1.0, 0.2, 0.0] } else { [0.0, 0.2, 0.0] };
            // Un peu plus lent que la cadence de l'historique : chaque image y laisse un cran.
            m = track.step(1.0 + k as f64 * 1.2 / HIST_RATE, Music { level: 0.5, bands, ..Music::default() });
        }
        assert_eq!(m.hist[9], [1.0, 0.2, 0.0]);
        assert!(m.flow > 0.3 && m.flow < 0.5);
        // Énergie : des graves forts allument le bandeau en rouge, le silence l'éteint.
        let tune = Tune::default();
        let at = |m: &Music, kind, u| scenario_color(&tune, kind, Palette::Auto, 0, 3, u, 5, 0.3, 0.3, m, (0, 0.0, 30), [0.0, u, 0.5]);
        let loud = Music { level: 0.9, bands: [0.9, 0.05, 0.02], hist: [[0.9, 0.05, 0.02]; HIST], ..Music::default() };
        let quiet = Music { bands: [0.0, 0.01, 0.0], hist: [[0.0, 0.01, 0.0]; HIST], ..Music::default() };
        let c = at(&loud, ScenarioKind::FxEnergy, 0.5);
        assert!(c[0] > 200.0 && c[2] < 30.0, "{c:?}");
        assert!(at(&quiet, ScenarioKind::FxEnergy, 0.5).iter().all(|v| *v < 5.0));
        // Égaliseur : la colonne des graves (premier groupe) monte, celle des aigus reste basse.
        let col = |g| scenario_color(&tune, ScenarioKind::FxEqualizer, Palette::Auto, g, 3, 0.5, 5, 0.3, 0.3, &loud, (0, 0.0, 30), [0.0, 0.5, 0.5]);
        assert!(col(0).iter().any(|v| *v > 100.0) && col(2).iter().all(|v| *v < 5.0));
    }

    #[test]
    fn hue_shift_keeps_white_and_turns_colors() {
        let t = Tune { hue: 1.0 / 3.0, ..Tune::default() };
        let w = t.recolor([200.0; 3], 0.0);
        assert!(w.iter().all(|v| (v - 200.0).abs() < 0.5));
        // Un tiers de tour : le rouge devient vert.
        let g = t.recolor([255.0, 0.0, 0.0], 0.0);
        assert!(g[1] > 250.0 && g[0] < 5.0 && g[2] < 5.0, "{g:?}");
    }

    #[test]
    fn starry_sky_fills_its_ceiling() {
        let f = Fixture { pos: [0.0, 2.6, 3.0], size: [4.0, 6.0], count: 300, ..Fixture::new(FixtureKind::Sky, 3, "Ciel".into()) };
        let p = f.positions();
        assert_eq!(p.len(), 300);
        assert!(p.iter().all(|q| q[0].abs() <= 2.0 && (q[1] - 2.6).abs() < 1e-4 && (0.0..=6.0).contains(&q[2])));
        // Étoiles partout (les quatre quarts du plafond), et toujours au même endroit.
        for (sx, sz) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            assert!(p.iter().filter(|q| q[0] * sx > 0.0 && (q[2] - 3.0) * sz > 0.0).count() > 40);
        }
        assert_eq!(p, f.positions());
        // Fil d'une étoile à la suivante : bien plus court qu'au hasard.
        let wire: f32 = p.windows(2).map(|w| dist(w[0], w[1])).sum();
        assert!(wire < 300.0 * 0.8, "{wire}");
    }

    #[test]
    fn natural_order_of_names() {
        let mut v = vec!["Colonne 10", "colonne 2", "Colonne 1", "Bandeau", "Colonne 02b", "Colonne 2a"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["Bandeau", "Colonne 1", "colonne 2", "Colonne 2a", "Colonne 02b", "Colonne 10"]);
    }

    #[test]
    fn sort_fixtures_by_name_reports_change() {
        let mut s = LedSetup::default();
        for (id, name) in [(1, "C3"), (2, "C1"), (3, "C2")] {
            s.fixtures.push(Fixture::new(FixtureKind::Column, id, name.into()));
        }
        assert!(s.sort_fixtures_by_name());
        assert_eq!(s.fixtures.iter().map(|f| f.id).collect::<Vec<_>>(), [2, 3, 1]);
        assert!(!s.sort_fixtures_by_name());
    }

    #[test]
    fn ddp_splits_and_pushes_last() {
        let rgb = vec![7u8; 500 * 3];
        let p = ddp_packets(&rgb, 3);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0][0], 0x40);
        assert_eq!(p[1][0], 0x41);
        assert_eq!(u32::from_be_bytes(p[1][4..8].try_into().unwrap()), 1440);
        assert_eq!(u16::from_be_bytes(p[1][8..10].try_into().unwrap()), 60);
        assert_eq!(p[1].len(), 70);
    }

    #[test]
    fn pixlite_universes_hold_170_leds() {
        // 400 LEDs : deux univers pleins et un troisième de 60 LEDs, à partir de l'univers 5.
        let rgb: Vec<u8> = (0..400 * 3).map(|i| (i % 251) as u8).collect();
        let a = universe_packets(&rgb, Protocol::ArtNet, 5, 255);
        assert_eq!(a.len(), 3);
        assert_eq!(&a[0][..8], b"Art-Net\0");
        assert_eq!((a[0][14], a[2][14]), (5, 7));
        // Séquence jamais nulle en Art-Net.
        assert_eq!(a[0][12], 1);
        assert_eq!(a[1][18..18 + 510], rgb[510..1020]);
        assert_eq!(a[2][18 + 179], rgb[1020 + 179]);
        assert!(a[2][18 + 180..].iter().all(|v| *v == 0));
        let s = universe_packets(&rgb, Protocol::Sacn, 5, 9);
        assert_eq!(s.len(), 3);
        assert_eq!(u16::from_be_bytes(s[1][113..115].try_into().unwrap()), 6);
        assert_eq!(s[1][126..126 + 510], rgb[510..1020]);
    }

    #[test]
    fn pixlite_addresses_and_model() {
        let mut c = Controller::pixlite(1, "PixLite", 2);
        assert_eq!((c.pins.len(), c.protocol, c.universe), (16, Protocol::ArtNet, 1));
        assert_eq!(c.model_name(), Some("PixLite 16 sorties"));
        assert_eq!(c.dmx_address(0), (1, 1));
        assert_eq!(c.dmx_address(169), (1, 508));
        assert_eq!(c.dmx_address(170), (2, 1));
        assert_eq!(c.dmx_address(400), (3, 181));
        // Un ancien projet (sans protocole) reste un WLED.
        let old: Controller = serde_json::from_str(r#"{"id": 3, "name": "ESP", "host": "1.2.3.4"}"#).unwrap();
        assert!(!old.is_pixlite());
        c.set_wled(0);
        assert_eq!((c.protocol, c.pins.len()), (Protocol::Ddp, 8));
    }

    #[test]
    fn layout_follows_outputs() {
        let mut s = LedSetup::default();
        s.columns_example();
        // Deux éléments sur la même sortie se suivent.
        s.fixtures[1].output = 0;
        let l = s.layout(0);
        assert_eq!(l.total, 240);
        assert_eq!(l.outputs[0], (0, 0, 60));
        assert_eq!(l.fixtures[1], (1, 30, 30));
        let leds = s.leds();
        assert_eq!(leds.len(), 240);
        assert_eq!(leds[30].address, 30);
        assert!(leds.iter().all(|l| (0.0..=1.0).contains(&l.uv[0])));
    }

    #[test]
    fn column_goes_up_and_reverses() {
        let f = Fixture { count: 10, reverse: true, ..Fixture::default() };
        let p = f.positions();
        assert!(p[0][1] > p[9][1]);
        let r = Fixture { kind: FixtureKind::Strip, rot: [0.0, 0.0, 90.0], ..Fixture::default() };
        let p = r.positions();
        assert!((p.last().unwrap()[1] - r.size[0]).abs() < 1e-4);
    }

    #[test]
    fn sender_reaches_a_udp_listener() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let port = rx.local_addr().unwrap().port();
        let mut tx = Sender::new();
        // La première image lance la résolution de l'adresse ; les suivantes partent.
        let mut buf = [0u8; 64];
        rx.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut n = 0;
        for _ in 0..30 {
            tx.send(&Controller { host: format!("127.0.0.1:{port}"), ..Controller::default() }, vec![1, 2, 3, 4, 5, 6]);
            if let Ok(k) = rx.recv(&mut buf) {
                n = k;
                break;
            }
        }
        buf[1] = 1; // numéro de séquence : dépend du nombre d'essais
        assert_eq!(&buf[..n], &[0x41, 1, 0x0B, 1, 0, 0, 0, 0, 0, 6, 1, 2, 3, 4, 5, 6]);
    }

    /// Chaque contrôleur voit ses images numérotées à la suite, quel que soit le nombre des autres.
    #[test]
    fn each_controller_gets_its_own_frame_numbers() {
        let listen = || {
            let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
            rx.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            let host = format!("127.0.0.1:{}", rx.local_addr().unwrap().port());
            (rx, Controller { host, ..Controller::default() })
        };
        let (a, b, c) = (listen(), listen(), listen());
        let mut tx = Sender::new();
        let mut seen: [Vec<u8>; 3] = Default::default();
        let mut buf = [0u8; 64];
        for _ in 0..40 {
            // Le troisième ne reçoit qu'une image sur deux : les numéros des autres ne sautent pas pour autant.
            for (k, (rx, ctrl)) in [&a, &b, &c].into_iter().enumerate() {
                if k == 2 && seen[0].len() % 2 == 1 {
                    continue;
                }
                tx.send(ctrl, vec![9, 9, 9]);
                if let Ok(n) = rx.recv(&mut buf)
                    && n > 1
                {
                    seen[k].push(buf[1]);
                }
            }
        }
        for list in &seen {
            assert!(list.len() >= 10, "{list:?}");
            assert!(list.windows(2).all(|w| w[1] == w[0] % 15 + 1), "numéros qui sautent : {list:?}");
        }
    }

    #[test]
    fn screen_maps_its_corners() {
        let s = Surface { pos: [1.0, 0.5, 4.0], rot: [30.0, 0.0, 0.0], ..Surface::default() };
        let f = s.front();
        let uv = |p| s.image_uv(p);
        let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
        assert!(close(uv(f[0]), [0.0, 0.0]));
        assert!(close(uv(f[2]), [1.0, 1.0]));
    }

    #[test]
    fn path_spreads_leds_evenly() {
        let mut f = Fixture { kind: FixtureKind::Path, count: 5, ..Fixture::default() };
        f.set_path(&[[1.0, 0.0, 1.0], [3.0, 0.0, 1.0], [3.0, 2.0, 1.0]], false);
        assert!((f.path_length() - 4.0).abs() < 1e-5);
        let p = f.positions();
        assert_eq!(p[0], [1.0, 0.0, 1.0]);
        assert_eq!(p[2], [3.0, 0.0, 1.0]);
        assert_eq!(p[4], [3.0, 2.0, 1.0]);
    }

    #[test]
    fn panels_make_leds_between_layers() {
        let s = Surface { kind: SurfaceKind::Panels, pos: [0.0; 3], size: [5.5, 2.6, 0.5], ..Surface::default() };
        // 15 panneaux : 7 de chaque côté + celui du centre ; les deux du bout n'ont pas de bande.
        let paths = s.panel_led_paths();
        assert_eq!(paths.len(), 14);
        assert_eq!(paths.iter().filter(|p| p.0 < 0.0).count(), 7);
        assert!(!s.faces(0.0).is_empty());
    }

    #[test]
    fn center_out_groups_pair_left_and_right() {
        let mut s = LedSetup::default();
        s.columns_example();
        s.auto_groups(GroupOrder::CenterOut);
        // 8 colonnes face à face (x = ±2,22 m) : toutes à la même distance du centre, mais
        // en profondeur différente → un seul groupe en largeur.
        assert_eq!(s.groups.len(), 1);
        s.auto_groups(GroupOrder::LeftRight);
        assert_eq!(s.groups.len(), 8);
        let leds = s.leds();
        let c = colors(&s, &leds, &VideoIn::default(), 0.0, 1.0, None, Music::default());
        assert_eq!(c.len(), leds.len());
    }

    #[test]
    fn sets_move_turn_and_scale_together() {
        let mut s = LedSetup::default();
        s.columns_example();
        s.sets.push(LedGroup { id: 1, name: "A".into(), effect: None });
        s.fixtures[0].set = 1;
        s.fixtures[4].set = 1;
        let (a, b) = (s.fixtures[0].pos, s.fixtures[4].pos);
        s.move_set(1, [1.0, 0.0, 0.0]);
        assert_eq!(s.fixtures[0].pos[0], a[0] + 1.0);
        assert_eq!(s.fixtures[1].pos, LedSetup { ..s.clone() }.fixtures[1].pos);
        s.rotate_set(1, 180.0);
        // Un demi-tour échange les deux colonnes autour de leur milieu.
        assert!((s.fixtures[0].pos[0] - (b[0] + 1.0)).abs() < 1e-4);
        let before = s.fixtures[0].size[0];
        s.scale_set(1, 2.0);
        assert!((s.fixtures[0].size[0] - before * 2.0).abs() < 1e-5);
        s.fixtures[4].set = 0;
        s.prune_sets();
        assert!(s.sets.is_empty() && s.fixtures[0].set == 0);
    }

    #[test]
    fn move_block_keeps_order() {
        let mut v: Vec<u8> = (0..6).collect();
        // 1 et 4 glissés avant le 3.
        assert_eq!(move_block(&mut v, &[4, 1], 3), 2);
        assert_eq!(v, [0, 2, 1, 4, 3, 5]);
        let mut v: Vec<u8> = (0..4).collect();
        assert_eq!(move_block(&mut v, &[0], 4), 3);
        assert_eq!(v, [1, 2, 3, 0]);
        let mut v: Vec<u8> = (0..4).collect();
        move_block(&mut v, &[2, 3], 0);
        assert_eq!(v, [2, 3, 0, 1]);
    }

    #[test]
    fn tunnel_groups_run_front_to_back() {
        let t = Tunnel::default();
        let paths = t.paths();
        assert_eq!(paths.len(), 7);
        let mut s = LedSetup::default();
        for (k, (name, pts)) in paths.into_iter().enumerate() {
            let mut f = Fixture::new(FixtureKind::Path, k as u32 + 1, name);
            f.set_path(&pts, false);
            s.fixtures.push(f);
        }
        s.auto_groups(GroupOrder::FrontBack);
        // Arche 1 dans le premier groupe, arche 5 après l'arche 4.
        let rank = |i: usize| s.groups.iter().position(|g| g.id == s.fixtures[i].group).unwrap();
        assert_eq!(rank(0), 0);
        assert!(rank(4) > rank(3));
    }

    #[test]
    fn groups_can_have_their_own_effect() {
        let mut s = LedSetup::default();
        s.columns_example();
        s.source = Source::Off;
        s.groups.push(LedGroup {
            id: 1,
            name: "A".into(),
            effect: Some(GroupEffect { source: Source::Solid, color: [10, 20, 30], ..GroupEffect::default() }),
        });
        s.groups.push(LedGroup { id: 2, name: "B".into(), effect: None });
        s.fixtures[0].group = 1;
        s.fixtures[1].group = 2;
        let leds = s.leds();
        let c = colors(&s, &leds, &VideoIn::default(), 0.0, 1.0, None, Music::default());
        assert_eq!(c[0], [10, 20, 30]); // groupe A : sa couleur
        assert_eq!(c[30], [0, 0, 0]); // groupe B : l'effet général (noir)
        // Le groupe B suit la couleur de la sortie 2.
        let v = VideoIn { avg: [(1, [200.0, 100.0, 0.0])].into_iter().collect(), ..VideoIn::default() };
        s.groups[1].effect = Some(GroupEffect { source: Source::VideoAverage, output: Some(1), ..GroupEffect::default() });
        let c = colors(&s, &leds, &v, 0.0, 1.0, None, Music::default());
        assert_eq!(c[30], [200, 100, 0]);
    }

    /// La luminosité générale : une courbe pour les LEDs (50 % doit paraître deux fois moins
    /// lumineux, pas presque autant), et un simulateur qui reste lisible.
    #[test]
    fn brightness_is_perceptual_on_the_leds_and_barely_dims_the_simulator() {
        let mut s = LedSetup::default();
        s.fixtures.push(Fixture { count: 4, ..Fixture::new(FixtureKind::Column, 1, "C".into()) });
        s.source = Source::Solid;
        s.test_color = [255, 128, 40];
        let leds = s.leds();
        let at = |s: &LedSetup, level: f32| render(s, &leds, &VideoIn::default(), 0.0, level, None, Music::default(), &[]);
        // À fond : la couleur telle quelle, des deux côtés.
        let full = at(&s, 1.0);
        assert_eq!((full.sent[0], full.shown[0]), ([255, 128, 40], [255, 128, 40]));
        // À 50 % : un peu plus d'un cinquième de la puissance part aux LEDs ; le simulateur baisse à peine.
        s.brightness = 0.5;
        let half = at(&s, 1.0);
        assert_eq!(half.sent[0], [55, 28, 9]);
        assert!(half.shown[0][0] > 200 && half.shown[0][0] < 230, "{:?}", half.shown[0]);
        // La descente est régulière à l'œil : chaque cran de 10 % retire une part comparable de
        // ce qu'on perçoit (racine 2,2 de la puissance), au lieu de tout garder pour la fin.
        let seen: Vec<f32> = (0..=10)
            .map(|k| {
                s.brightness = k as f32 / 10.0;
                (f32::from(at(&s, 1.0).sent[0][0]) / 255.0).powf(1.0 / DIM_GAMMA)
            })
            .collect();
        assert!(seen.windows(2).all(|w| (w[1] - w[0] - 0.1).abs() < 0.03), "{seen:?}");
        // À zéro, tout est éteint, simulateur compris ; à 10 %, il montre encore plus de la moitié.
        s.brightness = 0.0;
        assert_eq!((at(&s, 1.0).sent[0], at(&s, 1.0).shown[0]), ([0; 3], [0; 3]));
        s.brightness = 0.1;
        assert!(at(&s, 1.0).shown[0][0] > 128 && at(&s, 1.0).sent[0][0] < 4);
        // Le blackout, lui, se voit au simulateur comme sur les LEDs.
        s.brightness = 1.0;
        let dark = at(&s, 0.5);
        assert_eq!((dark.sent[0], dark.shown[0]), ([55, 28, 9], [128, 64, 20]));
        // Luminosité d'un groupe : même courbe vers les LEDs, telle quelle au simulateur.
        s.groups.push(LedGroup { id: 1, name: "G".into(), effect: Some(GroupEffect { source: Source::Solid, color: [200, 200, 200], brightness: 0.5, ..GroupEffect::default() }) });
        s.fixtures[0].group = 1;
        let g = at(&s, 1.0);
        assert_eq!((g.sent[0], g.shown[0]), ([44, 44, 44], [100, 100, 100]));
    }

    /// Chaque groupe peut jouer son propre scénario musical : sa consigne, ses réglages.
    #[test]
    fn groups_follow_their_own_cue() {
        use crate::show::{Cue, DimKind, Dimmer};
        let mut s = LedSetup::default();
        for (id, group) in [(1, 1), (2, 1), (3, 2), (4, 0)] {
            s.fixtures.push(Fixture { group, count: 6, ..Fixture::new(FixtureKind::Column, id, format!("C{id}")) });
        }
        s.source = Source::Scenario;
        s.scenario.kind = ScenarioKind::Rainbow;
        s.scenario.sync = false;
        let own = GroupEffect { source: Source::Scenario, scenario: ScenarioKind::Wave, ..GroupEffect::default() };
        s.groups.push(LedGroup { id: 1, name: "Arches".into(), effect: Some(own.clone()) });
        s.groups.push(LedGroup { id: 2, name: "Bar".into(), effect: Some(own) });
        let leds = s.leds();
        let cue = |kind| Cue { on: true, kind, prev: kind, mix: 1.0, brightness: 1.0, t: 3.3, ..Cue::default() };
        let play = |s: &LedSetup, main: Cue, groups: &[(u32, Cue)]| render(s, &leds, &VideoIn::default(), 1.3, 1.0, None, Music { cue: main, ..Music::default() }, groups).sent;
        let alone = |kind| {
            let mut one = s.clone();
            one.groups.iter_mut().for_each(|g| g.effect.as_mut().unwrap().scenario = kind);
            one.scenario.kind = kind;
            play(&one, Cue::default(), &[])
        };
        // Sans consigne : chacun son effet fixe.
        let fixed = play(&s, Cue::default(), &[]);
        // Le groupe 1 reçoit une consigne (plasma, au temps 3,3), pas le groupe 2 ni l'effet général.
        let with = play(&s, Cue::default(), &[(1, cue(ScenarioKind::Plasma))]);
        assert_ne!(with[..12], fixed[..12]);
        assert_eq!(with[12..], fixed[12..]);
        // La consigne générale ne touche que les LEDs sans effet de groupe (la quatrième colonne).
        let main = play(&s, cue(ScenarioKind::Plasma), &[]);
        assert_eq!(main[..18], fixed[..18]);
        assert_ne!(main[18..], fixed[18..]);
        // Deux groupes, deux consignes différentes en même temps.
        let both = play(&s, Cue::default(), &[(1, cue(ScenarioKind::Plasma)), (2, cue(ScenarioKind::Gradient))]);
        assert_eq!(both[..12], with[..12]);
        assert_ne!(both[12..18], fixed[12..18]);
        assert_ne!(both[12..18], alone(ScenarioKind::Plasma)[12..18]);
        // Une consigne éteinte (lecteur arrêté) laisse l'effet fixe du groupe.
        assert_eq!(play(&s, Cue::default(), &[(1, Cue::default())]), fixed);
        // Jeu de luminosité du drop, en alternance : une des deux colonnes du groupe est dans le
        // noir, l'autre allumée, et les autres groupes n'en savent rien.
        let split = Cue { dim: Dimmer { kind: DimKind::Split, depth: 1.0, beat: 0.5, flip: false }, ..cue(ScenarioKind::Plasma) };
        let dimmed = play(&s, Cue::default(), &[(1, split)]);
        let dark = |leds: &[[u8; 3]]| leds.iter().all(|c| *c == [0, 0, 0]);
        assert!(dark(&dimmed[..6]) != dark(&dimmed[6..12]), "{:?}", &dimmed[..12]);
        assert_eq!(dimmed[12..], fixed[12..]);
        // Luminosité de la consigne (le calme à 30 %) : sur la courbe, comme le reste.
        let low = play(&s, Cue::default(), &[(1, Cue { brightness: 0.3, ..cue(ScenarioKind::Plasma) })]);
        let (a, b) = (u32::from(*with[0].iter().max().unwrap()), u32::from(*low[0].iter().max().unwrap()));
        assert!(a > 60 && (b as f32 / a as f32 - 0.3f32.powf(DIM_GAMMA)).abs() < 0.02, "{a} → {b}");
    }

    #[test]
    fn group_programs_and_old_projects() {
        use crate::show::Program;
        let mut e = GroupEffect { source: Source::Scenario, ..GroupEffect::default() };
        assert!(matches!(e.program(), Program::Off));
        e.chain = true;
        e.chain_bars = 0;
        assert!(matches!(e.program(), Program::Random { bars: 1, .. }));
        e.show.on = true;
        assert!(matches!(e.program(), Program::Show(_)));
        // Un groupe qui suit la vidéo ne lance pas de lecteur, même avec un scénario réglé.
        e.source = Source::Video;
        assert!(matches!(e.program(), Program::Off));
        // Projet d'avant : le groupe garde son effet, sans enchaînement.
        let old: LedGroup = ron::from_str("(id:3,name:\"Bar\",effect:Some((source:Scenario,scenario:Fire,brightness:0.5)))").unwrap();
        let fx = old.effect.unwrap();
        assert!(fx.scenario == ScenarioKind::Fire && !fx.chain && !fx.show.on && fx.chain_bars == 4);
        // Et un groupe avec son scénario musical se relit tel quel.
        let mut g = LedGroup { id: 1, name: "Arches".into(), effect: Some(GroupEffect { source: Source::Scenario, show: crate::show::Preset::Tunnel.show(), ..GroupEffect::default() }) };
        g.effect.as_mut().unwrap().show.dim = 0.4;
        let text = ron::to_string(&g).unwrap();
        assert_eq!(ron::from_str::<LedGroup>(&text).unwrap(), g, "{text}");
    }

    #[test]
    fn leds_follow_the_sound() {
        let r = SoundReact { follow: 1.0, flash: 0.0, bass: true, on: true };
        let quiet = Music { kick: 0.1, ..Music::default() };
        let loud = Music { kick: 0.9, ..Music::default() };
        assert!(r.factor(&quiet) < 0.2 && r.factor(&loud) > 0.8);
        // Kick seul : un son fort ou un temps sans coup de grosse caisse ne font rien.
        let no_kick = Music { level: 1.0, env: 1.0, kick: 0.0, ..Music::default() };
        assert!(r.factor(&no_kick) < 0.01);
        let f = SoundReact { follow: 0.0, flash: 1.0, bass: true, on: true };
        assert!(f.factor(&Music { kick: 1.0, ..Music::default() }) > 0.99);
        assert!(f.factor(&no_kick) < 0.01);
        // Tout le son : le volume et les temps.
        let all = SoundReact { follow: 0.0, flash: 1.0, bass: false, on: true };
        assert!(all.factor(&no_kick) > 0.99);
        assert!(all.factor(&Music { kick: 1.0, ..Music::default() }) < 0.01);
        assert!((SoundReact::default().factor(&quiet) - 1.0).abs() < 1e-6);
        // Éteinte : plus d'effet du son, réglages gardés.
        let off = SoundReact { on: false, ..r };
        assert!((off.factor(&quiet) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn projector_hits_the_centre_straight_ahead() {
        let p = Surface { kind: SurfaceKind::Projector, pos: [0.0, 1.0, 0.0], size: [0.4, 0.2, 0.3], throw: 1.0, ..Surface::default() };
        let o = p.lens();
        // 2 m devant l'objectif (vers -Z) : le centre de l'image.
        let uv = p.projected_uv([o[0], o[1], o[2] - 2.0], 16.0 / 9.0).unwrap();
        assert!((uv[0] - 0.5).abs() < 1e-4 && (uv[1] - 0.5).abs() < 1e-4);
        // Rapport 1 : à 2 m, l'image fait 2 m de large ; 1 m à droite = bord droit.
        let uv = p.projected_uv([o[0] + 1.0, o[1], o[2] - 2.0], 16.0 / 9.0).unwrap();
        assert!((uv[0] - 1.0).abs() < 1e-4);
        assert!(p.projected_uv([o[0], o[1], o[2] + 1.0], 1.0).is_none());
    }

    #[test]
    fn dechunks() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abcde");
    }

    /// Un Gledopto tel que WLED le décrit : trois sorties (pins 16, 12 et 4) de 30, 29 et 29 LEDs.
    fn gledopto(segments: Value) -> WledInfo {
        let info = json!({"ver": "0.15.0", "name": "Gledopto", "arch": "esp32", "brand": "WLED", "leds": {"count": 88}});
        let cfg = json!({"hw": {"led": {"total": 88, "ins": [
            {"start": 0, "len": 30, "pin": [16], "order": 0, "rev": false, "skip": 0, "type": 22},
            {"start": 30, "len": 29, "pin": [12], "order": 0, "rev": true, "skip": 0, "type": 22},
            {"start": 59, "len": 29, "pin": [4], "order": 0, "rev": false, "skip": 0, "type": 30}
        ]}}, "if": {"live": {"en": true, "mso": false, "offset": 0}}});
        WledInfo::parse(&info, &cfg, &json!({"seg": segments}))
    }

    #[test]
    fn wled_segments_become_fixtures() {
        // Réglage d'origine de WLED : un seul segment sur tout le ruban, à cheval sur les trois sorties.
        let info = gledopto(json!([{"id": 0, "start": 0, "stop": 88, "len": 88, "on": true, "rev": false}]));
        assert_eq!(info.buses.iter().map(|b| (b.pin, b.start, b.len)).collect::<Vec<_>>(), vec![(Some(16), 0, 30), (Some(12), 30, 29), (Some(4), 59, 29)]);
        assert_eq!(info.order, Some(0));
        let items = info.items();
        assert_eq!(items.iter().map(|i| (i.name.as_str(), i.bus, i.gap, i.len)).collect::<Vec<_>>(), vec![("Segment 0 · S1", 0, 0, 30), ("Segment 0 · S2", 1, 0, 29), ("Segment 0 · S3", 2, 0, 29)]);
        // Segments nommés, un trou de 5 LEDs, un segment à l'envers, un qui en recouvre un autre.
        let info = gledopto(json!([
            {"id": 0, "start": 0, "stop": 20, "n": "Bar", "rev": false},
            {"id": 1, "start": 25, "stop": 30, "n": "Niche", "rev": true},
            {"id": 2, "start": 30, "stop": 59},
            {"id": 3, "start": 40, "stop": 50, "n": "Doublon"},
            {"id": 4, "start": 59, "stop": 80, "n": "Arche"},
            {"id": 5, "stop": 0}
        ]));
        let items = info.items();
        assert_eq!(
            items.iter().map(|i| (i.name.as_str(), i.named, i.bus, i.gap, i.len, i.reverse)).collect::<Vec<_>>(),
            vec![("Bar", true, 0, 0, 20, false), ("Niche", true, 0, 5, 5, true), ("Segment 2", false, 1, 0, 29, false), ("Arche", true, 2, 0, 21, false)]
        );
        // Dans une scène vide : quatre colonnes, aux bonnes adresses, la fin de S3 réservée.
        let mut s = LedSetup::default();
        let res = s.import_wled(1, &info, [0.0, 0.0, 2.0]);
        assert_eq!((res.created.len(), res.updated, res.unplugged), (4, 0, 0));
        assert_eq!(s.controllers[0].pins, vec![Some(16), Some(12), Some(4)]);
        assert_eq!(s.controllers[0].lens, vec![30, 29, 29]);
        let l = s.layout(0);
        assert_eq!(l.fixtures.iter().map(|&(fi, start, n)| (s.fixtures[fi].name.as_str(), start, n)).collect::<Vec<_>>(), vec![("Bar", 0, 20), ("Niche", 25, 5), ("Segment 2", 30, 29), ("Arche", 59, 21)]);
        assert_eq!(l.outputs, vec![(0, 0, 30), (1, 30, 29), (2, 59, 29)]);
        assert!(s.fixtures[1].reverse && s.fixtures[1].gap == 5);
        assert!(s.wled_gaps(0, &info).is_empty(), "{:?}", s.wled_gaps(0, &info));
        // Relu après un changement dans WLED : les éléments sont mis à jour, pas recréés, et gardent leur place.
        s.fixtures[0].pos = [3.0, 0.0, 5.0];
        s.fixtures[0].kind = FixtureKind::Arch;
        let info2 = gledopto(json!([{"id": 0, "start": 0, "stop": 24, "n": "Bar"}, {"id": 2, "start": 30, "stop": 59}, {"id": 4, "start": 59, "stop": 88, "n": "Arche"}]));
        let res = s.import_wled(1, &info2, [0.0; 3]);
        assert_eq!((res.created.len(), res.updated, res.unplugged), (0, 3, 1));
        let bar = s.fixtures.iter().find(|f| f.name == "Bar").unwrap();
        assert_eq!((bar.count, bar.pos, bar.kind), (24, [3.0, 0.0, 5.0], FixtureKind::Arch));
        // « Niche » n'existe plus dans le contrôleur : débranchée, toujours dans la scène.
        assert_eq!(s.fixtures.iter().find(|f| f.name == "Niche").unwrap().controller, 0);
        assert!(s.wled_gaps(0, &info2).is_empty());
        // Une LED de plus ici que dans le contrôleur : l'écart est signalé.
        s.fixtures.iter_mut().find(|f| f.name == "Segment 2").unwrap().count = 31;
        assert!(!s.wled_gaps(0, &info2).is_empty());
    }

    #[test]
    fn wled_read_keeps_plugs_on_their_pins() {
        let info = gledopto(json!([{"id": 0, "start": 0, "stop": 88}]));
        // Gledopto Elite : six sorties au bornier, dont trois configurées. Les colonnes branchées
        // sur les sorties 1, 4 et 5 (pins 16, 12 et 4) y restent ; avant, la lecture ne gardait
        // que trois pins et les sorties 4 et 5 retombaient toutes deux sur la troisième.
        let mut s = LedSetup::default();
        s.controllers[0].set_wled(4);
        for (k, (out, n)) in [(0, 30), (3, 29), (4, 29)].into_iter().enumerate() {
            s.fixtures.push(Fixture { id: k as u32 + 1, name: format!("C{}", k + 1), output: out, count: n, ..Fixture::default() });
        }
        assert_eq!(s.apply_wled(1, &info), vec![0, 3, 4]);
        assert_eq!(s.controllers[0].pins, MODELS[4].1.to_vec());
        assert_eq!(s.controllers[0].lens, vec![30, 0, 0, 29, 29, 0]);
        assert_eq!(s.controllers[0].model_name(), Some(MODELS[4].0));
        assert_eq!(s.layout(0).outputs, vec![(0, 0, 30), (3, 30, 29), (4, 59, 29)]);
        assert!(s.wled_gaps(0, &info).is_empty(), "{:?}", s.wled_gaps(0, &info));
        // L'import met à jour ces trois colonnes au lieu d'en créer d'autres.
        let res = s.import_wled(1, &info, [0.0; 3]);
        assert_eq!((res.created.len(), res.updated, res.unplugged), (0, 3, 0));
        assert_eq!(s.fixtures.iter().map(|f| (f.name.as_str(), f.output)).collect::<Vec<_>>(), vec![("C1", 0), ("C2", 3), ("C3", 4)]);
        // Mauvais modèle au départ (ESP32 à 8 sorties) : la liste devient celle du contrôleur,
        // les colonnes des sorties 1, 2 et 3 restent première, deuxième et troisième.
        let mut s = LedSetup::default();
        for k in 0..3 {
            s.fixtures.push(Fixture { id: k as u32 + 1, output: k, ..Fixture::default() });
        }
        s.apply_wled(1, &info);
        assert_eq!(s.controllers[0].pins, vec![Some(16), Some(12), Some(4)]);
        assert_eq!(s.fixtures.iter().map(|f| f.output).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(s.controllers[0].model_name(), None);
        // 30 LEDs branchées sur S2 pour 29 configurées : la sortie suivante est décalée, c'est dit.
        assert_eq!(s.layout(0).outputs, vec![(0, 0, 30), (1, 30, 30), (2, 60, 30)]);
        assert_eq!(s.wled_gaps(0, &info).len(), 2);
    }

    #[test]
    fn wled_push_keeps_each_output_settings() {
        // La sortie de la pin 12 est inversée, celle de la pin 4 est en RGBW : elles le restent.
        let cur = json!([
            {"start": 0, "len": 30, "pin": [16], "order": 0, "rev": false, "skip": 0, "type": 22},
            {"start": 30, "len": 29, "pin": [12], "order": 0, "rev": true, "skip": 1, "type": 22},
            {"start": 59, "len": 29, "pin": [4], "order": 16, "rev": false, "skip": 0, "type": 30}
        ]);
        let mut s = LedSetup::default();
        s.controllers[0].pins = vec![Some(16), Some(12), Some(4), Some(2)];
        s.controllers[0].order = 1;
        for (k, out) in [0usize, 1, 2, 3].into_iter().enumerate() {
            s.fixtures.push(Fixture { id: k as u32 + 1, output: out, count: 10, ..Fixture::default() });
        }
        let ins = wled_outputs(&cur, &s.controllers[0], &s.layout(0));
        assert_eq!(ins.len(), 4);
        assert_eq!((ins[1]["start"].as_u64(), ins[1]["len"].as_u64(), ins[1]["rev"].as_bool(), ins[1]["skip"].as_u64()), (Some(10), Some(10), Some(true), Some(1)));
        // Ordre des couleurs changé (RGB), échange du blanc gardé (16) ; type RGBW gardé.
        assert_eq!((ins[2]["order"].as_u64(), ins[2]["type"].as_u64()), (Some(17), Some(30)));
        // Sortie nouvelle : réglages de la première, à l'endroit.
        assert_eq!((ins[3]["pin"][0].as_u64(), ins[3]["type"].as_u64(), ins[3]["rev"].as_bool()), (Some(2), Some(22), Some(false)));
    }

    /// Tunnel de 8 arches et ses bandes au sol, à 60 LEDs par mètre : une grosse installation.
    fn big_tunnel() -> LedSetup {
        let mut s = LedSetup::default();
        let t = Tunnel { arches: 8, ..Tunnel::default() };
        for (k, (name, pts)) in t.paths().into_iter().enumerate() {
            let mut f = Fixture::new(FixtureKind::Path, k as u32 + 1, name);
            f.set_path(&pts, false);
            f.count = ((f.path_length() * t.density).round() as u32).clamp(2, MAX_COUNT);
            f.output = k % 8;
            s.fixtures.push(f);
        }
        s.auto_groups(GroupOrder::FrontBack);
        s.source = Source::Scenario;
        s
    }

    #[test]
    fn tunnel_coords_follow_the_arches() {
        let s = big_tunnel();
        let leds = s.leds();
        let of = |name: &str| {
            let fi = s.fixtures.iter().position(|f| f.name == name).unwrap_or_else(|| panic!("pas d'élément {name} : {:?}", s.fixtures.iter().map(|f| &f.name).collect::<Vec<_>>()));
            leds.iter().filter(|l| l.fixture == fi).map(|l| l.tunnel).collect::<Vec<_>>()
        };
        // Les arches : chacune à une seule profondeur, de l'entrée (0) au fond (1), et son tour
        // va du sol à gauche (0) au sol à droite (1) en passant par le sommet (0,5).
        let arches: Vec<Vec<[f32; 2]>> = s.fixtures.iter().filter(|f| f.name.starts_with("Arche")).map(|f| of(&f.name)).collect();
        assert_eq!(arches.len(), 8);
        // (Les bandes au sol commencent un peu avant la première arche : elle n'est pas à 0.)
        let (first, gap) = (arches[0][0][0], (1.0 - arches[0][0][0]) / 7.0);
        assert!(first < 0.1 && gap > 0.1, "première arche à {first}, écart {gap}");
        for (k, a) in arches.iter().enumerate() {
            let want = first + k as f32 * gap;
            assert!(a.iter().all(|t| (t[0] - want).abs() < 0.005), "arche {k} : profondeur {} au lieu de {want}", a[0][0]);
            assert!(a[0][1] < 0.02 && a[a.len() - 1][1] > 0.98, "pieds de l'arche {k} : {} et {}", a[0][1], a[a.len() - 1][1]);
            assert!((a[a.len() / 2][1] - 0.5).abs() < 0.03, "sommet de l'arche {k} : {}", a[a.len() / 2][1]);
            assert!(a.windows(2).all(|w| w[1][1] >= w[0][1] - 1e-4), "le tour de l'arche {k} ne va pas d'un pied à l'autre");
        }
        assert!((tunnel_step(&leds) - gap).abs() < 0.005, "écart entre les arches : {}", tunnel_step(&leds));
        // Les bandes au sol longent le tunnel, au pied des arches : à gauche (0) ou à droite (1).
        let floor: Vec<usize> = (0..s.fixtures.len()).filter(|&i| !s.fixtures[i].name.starts_with("Arche")).collect();
        assert!(!floor.is_empty());
        for fi in floor {
            let t: Vec<[f32; 2]> = leds.iter().filter(|l| l.fixture == fi).map(|l| l.tunnel).collect();
            let (lo, hi) = t.iter().fold((f32::MAX, f32::MIN), |(lo, hi), t| (lo.min(t[0]), hi.max(t[0])));
            assert!(hi - lo > 0.1, "{} ne longe pas le tunnel ({lo}–{hi})", s.fixtures[fi].name);
            assert!(t.iter().all(|t| t[1] < 0.02) || t.iter().all(|t| t[1] > 0.98), "{} n'est pas au pied des arches", s.fixtures[fi].name);
        }
        // Tunnel tourné d'un quart de tour dans la salle : même repère, à un sens près.
        let mut turned = s.leds();
        for l in &mut turned {
            l.pos = [l.pos[2], l.pos[1], -l.pos[0]];
        }
        tunnel_coords(&mut turned);
        for (a, b) in leds.iter().zip(&turned) {
            let same = (a.tunnel[0] - b.tunnel[0]).abs() < 0.01 && (a.tunnel[1] - b.tunnel[1]).abs() < 0.01;
            let flipped = (a.tunnel[0] - (1.0 - b.tunnel[0])).abs() < 0.01 && (a.tunnel[1] - (1.0 - b.tunnel[1])).abs() < 0.01;
            assert!(same || flipped, "tourné : {:?} devient {:?}", a.tunnel, b.tunnel);
        }
        // Trois colonnes côte à côte : la rangée fait la profondeur, la hauteur le tour.
        let mut cols = LedSetup::default();
        for id in 1..=3u32 {
            let mut f = Fixture::new(FixtureKind::Column, id, format!("C{id}"));
            f.pos[0] = id as f32;
            cols.fixtures.push(f);
        }
        let leds = cols.leds();
        for (fi, want) in [(0usize, 0.0f32), (1, 0.5), (2, 1.0)] {
            let t: Vec<[f32; 2]> = leds.iter().filter(|l| l.fixture == fi).map(|l| l.tunnel).collect();
            assert!(t.iter().all(|t| (t[0] - want).abs() < 0.01), "colonne {fi} : profondeur {}", t[0][0]);
            let (lo, hi) = t.iter().fold((f32::MAX, f32::MIN), |(lo, hi), t| (lo.min(t[1]), hi.max(t[1])));
            assert!(lo < 0.02 && (hi - 0.5).abs() < 0.02, "colonne {fi} : tour {lo}–{hi}");
        }
        assert!((tunnel_step(&leds) - 0.5).abs() < 0.01);
    }

    /// Les effets tunnel avancent vraiment de l'entrée vers le fond, et remontent en sens inversé.
    #[test]
    fn tunnel_effects_travel_down_the_tunnel() {
        let mut s = big_tunnel();
        let leds = s.leds();
        let video = VideoIn::default();
        // Profondeur moyenne de la lumière, à un instant du temps musical.
        let centre = |s: &LedSetup, beat: f32| {
            let c = colors(s, &leds, &video, beat * 0.5, 1.0, None, Music { beat, level: 0.5, ..Music::default() });
            let (mut sum, mut w) = (0.0f32, 0.0f32);
            for (l, c) in leds.iter().zip(&c) {
                let b = c.iter().map(|&v| v as f32).sum::<f32>();
                sum += b * l.tunnel[0];
                w += b;
            }
            assert!(w > 0.0, "{} n'allume rien au temps {beat}", s.scenario.kind.name());
            sum / w
        };
        for kind in [ScenarioKind::TnShock, ScenarioKind::TnVolley] {
            s.scenario.kind = kind;
            s.scenario.tune.reverse = false;
            let (a, b) = (centre(&s, 8.1), centre(&s, 8.6));
            assert!(b > a + 0.15, "{} : {a} puis {b}", kind.name());
            s.scenario.tune.reverse = true;
            let (a, b) = (centre(&s, 8.1), centre(&s, 8.6));
            assert!(b < a - 0.15, "{} en sens inversé : {a} puis {b}", kind.name());
        }
        // Miroir entrée ↔ fond : les deux moitiés du tunnel se répondent.
        s.scenario.kind = ScenarioKind::TnScan;
        s.scenario.tune.reverse = false;
        s.scenario.tune.mirror.groups = true;
        let strip: Vec<usize> = {
            let fi = s.fixtures.iter().position(|f| f.name == "Sol gauche").unwrap();
            (0..leds.len()).filter(|&i| leds[i].fixture == fi).collect()
        };
        for beat in [8.3f32, 9.7, 11.2] {
            let c = colors(&s, &leds, &video, beat * 0.5, 1.0, None, Music { beat, level: 0.5, ..Music::default() });
            assert!(strip.iter().any(|&i| c[i] != [0; 3]), "miroir : bande éteinte au temps {beat}");
            for (&a, &b) in strip.iter().zip(strip.iter().rev()) {
                let near = (0..3).all(|k| (c[a][k] as i32 - c[b][k] as i32).abs() <= 6);
                assert!(near, "miroir au temps {beat} : {:?} face à {:?}", c[a], c[b]);
            }
        }
        // Chaque effet tunnel est rangé comme tel, avec ses réglages de tunnel.
        for kind in ScenarioKind::ALL {
            assert_eq!(kind.tunnel(), Source::Scenario.knobs(kind).tunnel, "{}", kind.name());
        }
        assert_eq!(ScenarioKind::ALL.iter().filter(|k| k.tunnel()).count(), 12);
    }

    /// Images des effets tunnel, pour les regarder sans écran : un fichier par effet dans le
    /// dossier `OZ_DUMP_DIR`. En largeur : les 8 arches dépliées l'une à côté de l'autre (du
    /// pied gauche au pied droit), puis les bandes au sol (de l'entrée au fond) ; en hauteur :
    /// 8 temps, du haut vers le bas.
    /// `OZ_DUMP_DIR=/dossier cargo test --release dump_tunnel_effects -- --ignored`.
    #[test]
    #[ignore]
    fn dump_tunnel_effects() {
        let Some(dir) = std::env::var_os("OZ_DUMP_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let mut s = big_tunnel();
        let leds = s.leds();
        let video = VideoIn::default();
        // Colonne de chaque LED dans l'image.
        const CELL: u32 = 64;
        let mut blocks: Vec<(usize, f32, bool)> = Vec::new();
        for fi in 0..s.fixtures.len() {
            let t: Vec<[f32; 2]> = leds.iter().filter(|l| l.fixture == fi).map(|l| l.tunnel).collect();
            let depth = t.iter().map(|t| t[0]).sum::<f32>() / t.len() as f32;
            let arch = t.iter().all(|t| (t[0] - depth).abs() < 0.02);
            blocks.push((fi, if arch { depth } else { 2.0 + t[0][1] }, arch));
        }
        blocks.sort_by(|a, b| a.1.total_cmp(&b.1));
        let column: Vec<u32> = leds
            .iter()
            .map(|l| {
                let rank = blocks.iter().position(|b| b.0 == l.fixture).unwrap();
                let along = if blocks[rank].2 { l.tunnel[1] } else { l.tunnel[0] };
                rank as u32 * CELL + (along * (CELL - 5) as f32) as u32
            })
            .collect();
        const ROWS: u32 = 192;
        let kinds: Vec<ScenarioKind> = ScenarioKind::ALL.into_iter().filter(|k| k.tunnel()).collect();
        for kind in kinds {
            s.scenario.kind = kind;
            let mut track = MusicTrack::default();
            let mut img = image::RgbImage::new(blocks.len() as u32 * CELL, ROWS * 2);
            for row in 0..ROWS {
                let beat = row as f32 / 24.0;
                let hit = (-beat.fract() * 5.0).exp();
                let m = track.step(beat as f64 * 0.5, Music { beat, level: 0.3 + 0.6 * hit, env: hit, kick: hit, bands: [hit, 0.35 * (-(beat + 0.5).fract() * 5.0).exp(), 0.3 * (-(beat * 2.0).fract() * 6.0).exp()], ..Music::default() });
                let c = colors(&s, &leds, &video, beat * 0.5, 1.0, None, m);
                for (x, c) in column.iter().zip(&c) {
                    for dy in 0..2 {
                        let p = img.get_pixel_mut(*x, row * 2 + dy);
                        p.0 = [p.0[0].max(c[0]), p.0[1].max(c[1]), p.0[2].max(c[2])];
                    }
                }
            }
            img.save(dir.join(format!("{kind:?}.png"))).unwrap();
        }
    }

    /// Écrit une session d'essai (le gros tunnel, en scénario) dans le fichier `OZ_DUMP_SESSION` :
    /// `OZ_DUMP_SESSION=/chemin/session.ron cargo test dump_tunnel_session -- --ignored`, puis
    /// `OZ_SESSION=/chemin/session.ron OZ_LEDS_TAB=4 OZ_LEDS_COST=1 ozmapping`.
    #[test]
    #[ignore]
    fn dump_tunnel_session() {
        let Some(path) = std::env::var_os("OZ_DUMP_SESSION") else { return };
        let inner = format!("(project:Some((layers:[(name:\"T\",generator:(pattern:Synthwave))],leds:{})))", ron::to_string(&big_tunnel()).unwrap());
        std::fs::write(path, format!("{{\"app\": {}}}", ron::to_string(&inner).unwrap())).unwrap();
    }

    /// Mesure du calcul des couleurs (à lancer à la main) :
    /// `cargo test --release bench_colors -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_colors() {
        let mut s = big_tunnel();
        let leds = s.leds();
        let video = VideoIn::default();
        let mut track = MusicTrack::default();
        let mut rows: Vec<(f64, &str)> = Vec::new();
        const FRAMES: usize = 120;
        for kind in ScenarioKind::ALL {
            s.scenario.kind = kind;
            let start = Instant::now();
            let mut sum = 0u64;
            for k in 0..FRAMES {
                let now = k as f64 / 60.0;
                let m = track.step(now, Music { beat: now as f32 * 2.0, level: 0.6, env: 0.5, kick: 0.5, bands: [0.6, 0.4, 0.3], ..Music::default() });
                let c = colors(&s, &leds, &video, now as f32, 1.0, None, m);
                sum += u64::from(c[k % c.len()][0]);
            }
            std::hint::black_box(sum);
            rows.push((start.elapsed().as_secs_f64() * 1e6 / FRAMES as f64, kind.name()));
        }
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mean = rows.iter().map(|r| r.0).sum::<f64>() / rows.len() as f64;
        println!("{} LEDs · moyenne {mean:.0} µs par image · médiane {:.0} µs", leds.len(), rows[rows.len() / 2].0);
        for (us, name) in rows.iter().take(12) {
            println!("  {us:>7.0} µs  {name}");
        }
        let start = Instant::now();
        for _ in 0..200 {
            std::hint::black_box(s.leds());
        }
        println!("positions des LEDs (leds()) : {:.0} µs", start.elapsed().as_secs_f64() * 1e6 / 200.0);
    }
}

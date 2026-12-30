//! Application : état, création et boucle principale.
//! Le reste est réparti par thème dans les sous-modules.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{
    self, Color32, Key, KeyboardShortcut, Modifiers, Rect, Sense, Stroke, Vec2, ViewportBuilder, ViewportCommand,
    ViewportId,
};
use eframe::glow;
use serde::{Deserialize, Serialize};

use crate::automix::{self, AutoMix};
use crate::cpu::{self, CpuStats};
use crate::cutout::{self, Cutout};
use crate::effects::{self, AutoTheme, BlendMode, Effects, Mirror, Object3d, Preset, Shatter};
use crate::generator::{Palette, Pattern};
use crate::icons as ic;
use crate::project::{self, Cell, LayerConfig, Project};
use crate::recorder;
use crate::rhythm::{self, Rhythm};
use crate::screens;
use crate::renderer::{self, DrawParams, GenDraw, LayerDraw, MaskDraw, Phases, Renderer, ShapeDraw, SourceRef};
use crate::surface::{self, ACCENT, Fit, MAX_GRID, Mask, MaskShape, Warp};
use crate::theme::{self, BG, CARD, TEXT, TEXT_WEAK, WARN, with_icon};
use crate::thumbs::Thumbnails;
use crate::video::{self, VideoPlayer};

mod camera_ui;
mod cutout_ui;
mod effects_ui;
mod files;
mod grid;
mod isf_ui;
mod layer_runtime;
mod layers;
mod laser_ui;
mod lfo_ui;
mod layout_ui;
mod media_folders;
mod leds_ui;
mod midi_ui;
mod net_ui;
mod output;
mod panels;
mod playback;
mod project_io;
mod recording;
mod rhythm_ui;
mod shape_ui;
mod shortcuts;
mod sketch_ui;
mod undo;
mod visuals_ui;
mod widgets;

use camera_ui::*;
use cutout_ui::*;
use files::*;
use grid::*;
use layer_runtime::*;
use laser_ui::*;
use lfo_ui::*;
use leds_ui::*;
use midi_ui::*;
use net_ui::*;
use sketch_ui::*;
use output::*;
use widgets::*;

const MAX_LAYERS: usize = 16;
/// Touche de commande affichée dans les libellés (les raccourcis utilisent Ctrl hors macOS).
const CMD: &str = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };

/// Session restaurée au lancement (le projet courant, même non enregistré).
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Session {
    project: Option<Project>,
    project_path: Option<PathBuf>,
    /// Écran choisi pour la sortie.
    output_screen: Option<String>,
    rhythm_source: rhythm::Source,
    rhythm_band: rhythm::Band,
    /// Égaliseur du rythme : bandes et sensibilités réglées à la main.
    rhythm_eq: rhythm::Eq,
    bpm: Option<f32>,
    /// Contrôleur MIDI : port et commandes assignées (indépendants du projet).
    midi: crate::midi::MidiSetup,
    /// Envoi aux WLED et en DMX actifs : ils reprennent tout seuls après un redémarrage
    /// (un crash en plein spectacle ne laisse pas les LEDs éteintes).
    leds_live: bool,
    dmx_live: bool,
    /// Synchronisation avec les autres OZ Mapping du réseau local.
    net: crate::net::NetSettings,
    /// Qualité d'image des visuels générés (dépend de la machine, pas du projet).
    gen_quality: crate::generator::GenQuality,
    /// Dépôts GitHub de shaders ISF suivis (aucun : ceux proposés d'office).
    isf_repos: Option<Vec<String>>,
    /// Visuels et shaders favoris : ceux montrés à gauche, sous les médias.
    gen_favorites: Vec<Pattern>,
    /// Paramètres vidéo de la machine (0 : valeur d'origine) : hauteur maximale de décodage
    /// des vidéos, part de la durée d'une image laissée aux visuels, définition minimale.
    video_max_height: u32,
    gen_share: f32,
    gen_min_scale: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditTarget {
    Warp,
    Mask,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Effects,
    Visuals,
    Photo,
    Shape,
    Mix,
    Rhythm,
    Leds,
    Dmx,
    Laser,
    Midi,
    Sketch,
    /// Disposition des vidéoprojecteurs : orientation, écran, masques de chaque sortie.
    Layout,
    /// Mapping par caméra : objets détectés et colorés en direct.
    Camera,
}

impl RightTab {
    const COUNT: usize = 13;

    /// Onglets horizontaux de chaque onglet latéral (vide : une seule page).
    fn sections(self) -> &'static [(&'static str, &'static str)] {
        match self {
            RightTab::Effects => &[
                (ic::STAR, "Presets"),
                (ic::PALETTE, "Couleur"),
                (ic::FRAME_CORNERS, "Géométrie"),
                (ic::WAVES, "Distorsions"),
                (ic::SPIRAL, "Psyché"),
                (ic::MONITOR, "Rétro"),
                (ic::CUBE, "3D"),
                (ic::LIGHTNING, "Strobo"),
                (ic::PULSE, "LFO"),
            ],
            RightTab::Visuals => &[
                (ic::SPIRAL, "Motif"),
                (ic::PALETTE, "Couleurs"),
                (ic::SLIDERS_HORIZONTAL, "Réglages"),
                (ic::SHUFFLE, "Enchaînement"),
                (ic::SHAPES, "Sur le masque"),
                (ic::LIGHTNING, "Destruction"),
                (ic::SPEEDOMETER, "Route"),
                (ic::EYE, "Visage"),
                (ic::ATOM, "Shader"),
                (ic::FADERS, "Réglages du shader"),
            ],
            RightTab::Shape => &[
                (ic::FRAME_CORNERS, "Cadrage"),
                (ic::GRID_FOUR, "Déformation"),
                (ic::SHAPES, "Masque"),
            ],
            RightTab::Rhythm => &[(ic::WAVES, "Source"), (ic::SPARKLE, "Réaction")],
            RightTab::Leds => &[(ic::CUBE, "Scène"), (ic::LIGHTBULB, "Éléments LED"), (ic::WIFI_HIGH, "Contrôleurs"), (ic::PLAY, "Sortie"), (ic::SPARKLE, "Effets"), (ic::WAVES, "Son"), (ic::STACK, "Groupes")],
            RightTab::Dmx => &[(ic::LIGHTNING, "Appareils"), (ic::WIFI_HIGH, "Sortie")],
            RightTab::Laser => &[(ic::PENCIL_SIMPLE, "ILDA (formes)"), (ic::SQUARES_FOUR, "DMX (motifs)")],
            RightTab::Camera => &[
                (ic::WEBCAM, "Caméra"),
                (ic::FRAME_CORNERS, "Calage"),
                (ic::MAGIC_WAND, "Détection"),
                (ic::PALETTE, "Couleurs"),
            ],
            RightTab::Photo | RightTab::Mix | RightTab::Midi | RightTab::Sketch | RightTab::Layout => &[],
        }
    }
}

/// Onglet horizontal affiché dans l'onglet latéral courant.
#[derive(Clone, Copy)]
struct Section(usize);

/// Qualité automatique des visuels, valeurs d'origine : part de la durée d'une image qui leur
/// est laissée, et définition minimale (part de la définition de la sortie).
const GEN_SHARE: f32 = 0.6;
const GEN_MIN_SCALE: f32 = 0.25;

impl RightTab {
    /// Ordre d'affichage des sections (leurs numéros ne changent pas : les shaders, ajoutés en
    /// dernier, sont montrés juste après « Motif »).
    fn section_order(self) -> Vec<usize> {
        let n = self.sections().len();
        match self {
            RightTab::Visuals => [0, 8, 9].into_iter().chain(1..8).collect(),
            // Les groupes de bandeaux, ajoutés en dernier, sont montrés avec l'installation.
            RightTab::Leds => vec![0, 1, 2, 6, 3, 4, 5],
            _ => (0..n).collect(),
        }
    }
}

impl Section {
    /// N'affiche `add` que si la section `n` est l'onglet choisi.
    fn show(self, ui: &mut egui::Ui, n: usize, add: impl FnOnce(&mut egui::Ui)) {
        if self.0 == n {
            add(ui);
        }
    }
}

pub struct OzApp {
    project: Project,
    /// Parallèle à `project.layers`.
    layers: Vec<LayerRuntime>,
    selected: usize,
    project_path: Option<PathBuf>,
    /// Dernier état enregistré, pour détecter les modifications.
    saved: Project,

    renderer: Option<Arc<Mutex<Renderer>>>,
    thumbs: Thumbnails,

    /// Pré-visualisation (visible uniquement dans la fenêtre de contrôle).
    cue: Option<VideoPlayer>,
    cue_tex: Option<egui::TextureHandle>,
    cue_frame: u64,

    output_open: bool,
    output_fullscreen: bool,
    output_size: Vec2,
    output_screen: Option<String>,
    output_move: Option<OutputMove>,
    /// Sorties 2 et suivantes (index = rang de la sortie ; l'entrée 0 n'est pas utilisée : la
    /// sortie 1 a les champs ci-dessus) ; sortie montrée par l'aperçu ; dernier calque choisi.
    outs: Vec<ExtraOut>,
    preview_out: usize,
    last_sel: usize,
    screens: Vec<screens::Screen>,
    screens_at: f64,
    rhythm: Rhythm,
    cutout: Option<CutoutEditor>,
    /// LEDs WLED : simulateur, envoi en direct.
    led: LedRuntime,
    /// Contrôleur MIDI : connexion, dessin ; et ses commandes assignées (gardées entre sessions).
    midi: MidiRuntime,
    midi_setup: crate::midi::MidiSetup,
    /// Lasers ILDA : armement, envoi aux boîtiers.
    laser: LaserRuntime,
    /// Plusieurs OZ Mapping ensemble sur le réseau local.
    net: NetRuntime,
    /// Dessin depuis un iPad ou un téléphone.
    sketch: SketchRuntime,
    /// Mapping par caméra.
    camera: CameraRuntime,

    blackout: bool,
    blackout_level: f32,
    /// Sortie en blanc plein (pour photographier l'image projetée, régler le projecteur).
    white_screen: bool,
    grid: bool,
    /// Contournement global : affiche les vidéos sans effets, sans perdre les réglages.
    bypass_fx: bool,
    edit_mapping: bool,
    edit_target: EditTarget,
    /// Édition sur l'aperçu de l'ensemble média + masque (cadre à redimensionner).
    edit_both: bool,
    /// Réglage des 4 coins de cette sortie en cours, et le coin choisi (flèches du clavier).
    corner_edit: Option<usize>,
    corner_sel: usize,
    right_tab: RightTab,
    /// Calque dont on vient de changer les effets alors qu'il ne se voit pas à l'écran.
    fx_hidden_alert: Option<usize>,
    /// Onglet horizontal choisi dans chaque onglet latéral.
    sub_tab: [usize; RightTab::COUNT],
    /// Tableau : dernière colonne lancée, temps écoulé depuis (enchaînement auto),
    /// largeur de la carte d'un calque (pour aligner les en-têtes de colonnes).
    chain_col: Option<usize>,
    chain_timer: f32,
    layer_card_w: f32,
    /// Calques cochés pour être groupés (Cmd ou Maj + clic sur leur nom).
    group_pick: std::collections::BTreeSet<usize>,
    /// Dossiers de médias suivis : leur contenu et la liste de tous les médias.
    media_folders: media_folders::MediaFolders,
    /// Défilement horizontal commun aux lignes du tableau.
    grid_offset: f32,
    /// Enregistrement de la sortie en cours, et ses réglages (hauteur, images/s, durée max).
    recorder: Option<Arc<Mutex<recorder::Recorder>>>,
    rec_height: u32,
    rec_fps: u32,
    rec_max_secs: f32,
    /// Résultat du dernier enregistrement (fichier écrit, ou erreur), rempli en arrière-plan.
    rec_result: Arc<Mutex<Option<Result<PathBuf, String>>>>,

    /// Début de l'image précédente, et images de suite arrivées bien plus vite que l'écran le
    /// plus rapide : plus aucun écran ne cadence l'app (voir `logic`).
    paced_at: std::time::Instant,
    unpaced: u8,
    /// Annuler / rétablir.
    history: undo::History,
    preset_name: String,
    mask_preset_name: String,
    /// Calage en trois clics de la photo du visage : demandé, puis en cours.
    face_calib_wanted: bool,
    face_calib: Option<visuals_ui::FaceCalib>,
    builtin_presets: Vec<Preset>,
    random_seed: u64,
    status: Option<String>,
    title: String,
    start: Instant,
    fps: f32,
    cpu: Arc<Mutex<CpuStats>>,
    /// Qualité des visuels générés ; en automatique : part de la définition (0..1), temps
    /// depuis le dernier changement, délai avant de pouvoir remonter.
    gen_quality: crate::generator::GenQuality,
    gen_auto: f32,
    gen_auto_timer: f32,
    gen_auto_hold: f32,
    /// Cadence de l'écran, estimée : la plus haute tenue récemment (images par seconde).
    fps_top: f32,
    /// Coût déjà mesuré des visuels (motifs de départ et d'arrivée → ms par million de pixels) :
    /// un visuel lourd qu'on relance démarre tout de suite à la bonne définition.
    gen_costs: Vec<((Pattern, Pattern), f32)>,
    /// Visuels et shaders favoris (réglage de la machine), et liste de gauche dépliée sur tous
    /// les visuels fournis.
    gen_favorites: Vec<Pattern>,
    gen_show_all: bool,
    /// OZ_RIGHT_SCROLL=pixels : défilement imposé au panneau de droite (essais de l'interface).
    test_scroll: Option<f32>,
    /// Réaction au rythme affichée dans l'onglet : 0 les temps, puis kick, médiums, aigus.
    react_slot: usize,
    /// Barres du spectre de l'égaliseur (retombée adoucie d'une image à l'autre).
    eq_bars: Vec<f32>,
    /// Fenêtre des paramètres ouverte ; qualité automatique : part de la durée d'une image
    /// laissée aux visuels générés, et définition minimale qu'ils gardent.
    settings_open: bool,
    gen_share: f32,
    gen_min_scale: f32,
    isf: isf_ui::IsfUi,
}

impl OzApp {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Vec<PathBuf>) -> Self {
        let mut status = None;
        let renderer = match cc.gl.as_ref().map(|gl| Renderer::new(gl)) {
            Some(Ok(r)) => Some(Arc::new(Mutex::new(r))),
            Some(Err(e)) => {
                eprintln!("Erreur OpenGL : {e}");
                status = Some(format!("Erreur OpenGL : {e}"));
                None
            }
            None => {
                status = Some("OpenGL indisponible".into());
                None
            }
        };
        if video::tool_command("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            status = Some(if cfg!(windows) {
                "ffmpeg introuvable : placez ffmpeg.exe et ffprobe.exe à côté de l'app, ou installez ffmpeg (winget install ffmpeg)".into()
            } else {
                "ffmpeg introuvable : installez-le (brew install ffmpeg)".into()
            });
        }
        theme::apply(&cc.egui_ctx);

        let mut app = Self {
            project: Project::default(),
            layers: vec![LayerRuntime::default()],
            selected: 0,
            project_path: None,
            saved: Project::default(),
            renderer,
            thumbs: Thumbnails::new(&cc.egui_ctx),
            cue: None,
            cue_tex: None,
            cue_frame: 0,
            output_open: true,
            output_fullscreen: false,
            output_size: Vec2::new(1920.0, 1080.0),
            output_screen: None,
            output_move: None,
            outs: Vec::new(),
            preview_out: 0,
            last_sel: usize::MAX,
            screens: screens::list(),
            screens_at: 0.0,
            rhythm: Rhythm::default(),
            cutout: None,
            led: LedRuntime::default(),
            midi: MidiRuntime::default(),
            laser: LaserRuntime::default(),
            net: NetRuntime::default(),
            sketch: SketchRuntime::default(),
            camera: CameraRuntime::default(),
            midi_setup: crate::midi::MidiSetup::default(),
            blackout: false,
            blackout_level: 0.0,
            white_screen: false,
            grid: false,
            bypass_fx: false,
            edit_mapping: false,
            edit_target: EditTarget::Warp,
            edit_both: false,
            corner_edit: None,
            corner_sel: 0,
            right_tab: RightTab::Effects,
            fx_hidden_alert: None,
            sub_tab: [0; RightTab::COUNT],
            chain_col: None,
            chain_timer: 0.0,
            layer_card_w: 0.0,
            group_pick: Default::default(),
            media_folders: Default::default(),
            grid_offset: 0.0,
            recorder: None,
            rec_height: 1080,
            rec_fps: 30,
            rec_max_secs: 0.0,
            rec_result: Arc::new(Mutex::new(None)),
            paced_at: std::time::Instant::now(),
            unpaced: 0,
            history: undo::History::default(),
            preset_name: String::new(),
            mask_preset_name: String::new(),
            face_calib_wanted: false,
            face_calib: None,
            builtin_presets: effects::builtin_presets(),
            random_seed: 0x9E37_79B9_7F4A_7C15,
            status,
            title: String::new(),
            start: Instant::now(),
            fps: 0.0,
            cpu: cpu::spawn_monitor(),
            gen_quality: Default::default(),
            gen_auto: 1.0,
            gen_auto_timer: 0.0,
            gen_auto_hold: 0.0,
            fps_top: 60.0,
            gen_costs: Vec::new(),
            gen_favorites: Vec::new(),
            gen_show_all: false,
            test_scroll: std::env::var("OZ_RIGHT_SCROLL").ok().and_then(|v| v.parse().ok()),
            react_slot: 0,
            eq_bars: Vec::new(),
            settings_open: false,
            gen_share: GEN_SHARE,
            gen_min_scale: GEN_MIN_SCALE,
            isf: Default::default(),
        };
        crate::isf::refresh(std::time::Duration::ZERO);
        // OZ_MIDI_TAB=apc (ou mpd) : ouvre l'onglet MIDI sur ce contrôleur (essais) ; apc-live : avec sa
        // disposition live, sans l'enregistrer ailleurs que dans la session d'essai.
        if let Ok(v) = std::env::var("OZ_MIDI_TAB") {
            app.right_tab = RightTab::Midi;
            app.midi.show(if v.starts_with("apc") { crate::midi::Device::ApcMini } else { crate::midi::Device::Mpd218 });
        }
        // OZ_LEDS_TAB=n : ouvre l'onglet LEDs sur sa section n (essais de l'interface).
        if let Some(n) = std::env::var("OZ_LEDS_TAB").ok().and_then(|v| v.parse::<usize>().ok()) {
            app.right_tab = RightTab::Leds;
            app.sub_tab[RightTab::Leds as usize] = n.min(RightTab::Leds.sections().len() - 1);
        }
        // OZ_DMX_TAB=n : ouvre l'onglet DMX sur sa section n (essais de l'interface).
        if let Some(n) = std::env::var("OZ_DMX_TAB").ok().and_then(|v| v.parse::<usize>().ok()) {
            app.right_tab = RightTab::Dmx;
            app.sub_tab[RightTab::Dmx as usize] = n.min(RightTab::Dmx.sections().len() - 1);
        }
        // OZ_VISUALS_TAB=n : ouvre l'onglet Visuels sur sa section n (essais de l'interface).
        if let Some(n) = std::env::var("OZ_VISUALS_TAB").ok().and_then(|v| v.parse::<usize>().ok()) {
            app.right_tab = RightTab::Visuals;
            app.sub_tab[RightTab::Visuals as usize] = n.min(RightTab::Visuals.sections().len() - 1);
        }
        // OZ_ISF_CHECK=1 : compile tous les shaders ISF installés, affiche le bilan et quitte
        // (diagnostic d'une collection sur cette carte graphique).
        if std::env::var_os("OZ_ISF_CHECK").is_some()
            && let (Some(gl), Some(r)) = (cc.gl.as_ref(), &app.renderer)
        {
            let report = r.lock().unwrap().isf_check_all(gl);
            let bad = report.iter().filter(|(_, e, _)| e.is_some()).count();
            let black = report.iter().filter(|(_, _, b)| *b).count();
            for (name, e, dark) in &report {
                if let Some(e) = e {
                    println!("ÉCHEC {name} : {}", e.lines().take(3).collect::<Vec<_>>().join(" | "));
                } else if *dark {
                    println!("NOIR {name}");
                }
            }
            println!("ISF : {} shaders, {} en échec, {} restent noirs", report.len(), bad, black);
            std::process::exit(0);
        }

        // Restaure la session précédente.
        let session: Session = cc
            .storage
            .and_then(|st| eframe::get_value(st, eframe::APP_KEY))
            .unwrap_or_default();
        // La sortie retourne sur son écran (en plein écran s'il ne s'agit pas de l'écran principal).
        if let Some(screen) = app.screens.iter().find(|s| Some(&s.key) == session.output_screen.as_ref()) {
            if !screen.primary {
                app.output_move = Some(OutputMove { screen: screen.clone(), stage: 0, at: 0.0 });
            }
            app.output_screen = session.output_screen.clone();
        }
        if let Some(bpm) = session.bpm {
            app.rhythm.tempo.bpm = bpm;
        }
        app.rhythm.band = session.rhythm_band;
        app.rhythm.eq = session.rhythm_eq;
        app.midi_setup = session.midi.clone();
        if std::env::var("OZ_MIDI_TAB").is_ok_and(|v| v == "apc-live") {
            app.midi_apc_live_layout();
        }
        app.led.live = session.leds_live;
        app.gen_quality = session.gen_quality;
        app.gen_favorites = session.gen_favorites.clone();
        if session.video_max_height > 0 {
            video::set_output_max(session.video_max_height);
        }
        if session.gen_share > 0.0 {
            app.gen_share = session.gen_share.clamp(0.2, 0.95);
        }
        if session.gen_min_scale > 0.0 {
            app.gen_min_scale = session.gen_min_scale.clamp(0.1, 1.0);
        }
        if let Some(repos) = &session.isf_repos {
            app.isf.repos = repos.clone();
        }
        app.led.dmx_live = session.dmx_live;
        app.net.settings = session.net.clone();
        if session.rhythm_source != rhythm::Source::Off {
            app.rhythm.set_source(session.rhythm_source.clone());
        }
        if let Some(mut project) = session.project {
            project.sanitize();
            let saved = session
                .project_path
                .as_deref()
                .and_then(|p| Project::load(p).ok())
                .unwrap_or_default();
            app.set_project(&cc.egui_ctx, project, session.project_path);
            app.saved = saved;
        }

        // Arguments : un projet .ozmap, ou des vidéos (la première est lancée).
        let ctx = &cc.egui_ctx;
        if let Some(proj) = args.iter().find(|p| is_project_file(p)) {
            app.load_project_file(ctx, proj);
        } else if let Some(first) = args.first() {
            let first = std::path::absolute(first).unwrap_or_else(|_| first.clone());
            app.add_media(args);
            app.launch_on(ctx, app.sel(), &first);
        }
        app
    }

    fn section(&self) -> Section {
        Section(self.sub_tab[self.right_tab as usize])
    }

    fn sel(&self) -> usize {
        self.selected.min(self.project.layers.len() - 1)
    }

    fn is_dirty(&self) -> bool {
        self.project != self.saved
    }
}

impl eframe::App for OzApp {
    /// Fenêtre principale cachée (autre app devant, sortie en plein écran par-dessus) : eframe
    /// n'appellerait plus que cette fonction, et la lecture, les sorties, les LEDs et l'iPad
    /// s'arrêteraient. Le spectacle continue : on redemande l'interface complète à chaque image.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // D'ordinaire l'écran cadence les images (synchro verticale). Écran en veille ou fenêtres
        // toutes cachées, plus rien ne retient l'app : elle calculait plusieurs centaines d'images
        // par seconde, un cœur entier occupé pour rien pendant que les LEDs jouent. Vingt images
        // de suite bien plus rapides que l'écran le plus rapide : on tient sa cadence à sa place.
        let hz = self.screens.iter().map(|s| s.hz).fold(0.0f32, f32::max);
        // Fréquence inconnue : on ne retient que les cadences folles.
        let period = std::time::Duration::from_secs_f32(1.0 / if hz >= 30.0 { hz.min(240.0) } else { 240.0 });
        let since = self.paced_at.elapsed();
        self.unpaced = if since < period.mul_f32(0.6) { self.unpaced.saturating_add(1) } else { 0 };
        if self.unpaced >= 20 && let Some(wait) = period.checked_sub(since) {
            std::thread::sleep(wait);
        }
        self.paced_at = std::time::Instant::now();
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.undo_begin(&ctx);
        self.tick(&ctx);
        self.midi_tick(&ctx);
        self.leds_cost_frame(frame.info().cpu_usage);
        self.leds_tick(&ctx);
        self.laser_tick(&ctx);
        self.net_tick(&ctx);
        self.media_folders_tick(&ctx);
        self.chem_persist_tick();
        self.settings_window(&ctx);
        self.sketch_tick(&ctx);
        self.camera_tick(&ctx);
        if self.cutout.is_none() {
            self.drone_keys(&ctx);
            self.scene_shortcuts(&ctx);
            self.handle_shortcuts(&ctx);
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if let Some(proj) = dropped.iter().find(|p| is_project_file(p)) {
            if self.confirm_discard() {
                self.load_project_file(&ctx, proj);
            }
        } else if let Some(shape) = dropped
            .iter()
            .find(|p| is_svg_file(p) || (self.right_tab == RightTab::Shape && video::is_still_image(p)))
        {
            // Un SVG déposé (ou une photo déposée quand l'onglet Forme est ouvert) devient le masque
            // du calque sélectionné. Sinon, les photos s'ajoutent aux médias.
            self.import_mask(shape);
        } else if !dropped.is_empty() {
            self.add_media(dropped);
        }

        egui::Panel::top("top")
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(12, 8)))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(12, 4)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let rec_result = self.rec_result.lock().unwrap().clone();
                    if let Some(s) = &self.status {
                        ui.label(egui::RichText::new(with_icon(ic::PROHIBIT, s)).color(theme::DANGER));
                    } else if let Some(n) = self.net_notice() {
                        ui.label(egui::RichText::new(with_icon(ic::WIFI_HIGH, n)).color(ACCENT));
                    } else if let Some(Ok(path)) = &rec_result {
                        ui.label(egui::RichText::new(with_icon(ic::CHECK_SQUARE, &format!("Vidéo enregistrée : {}", file_name(path)))).color(ACCENT));
                        if ui.small_button("Afficher le fichier").clicked() {
                            reveal_in_file_manager(path);
                        }
                        if ui.small_button(ic::X).clicked() {
                            *self.rec_result.lock().unwrap() = None;
                        }
                    } else if let Some(Err(e)) = &rec_result {
                        ui.label(egui::RichText::new(with_icon(ic::PROHIBIT, &format!("Enregistrement : {e}"))).color(theme::DANGER));
                        if ui.small_button(ic::X).clicked() {
                            *self.rec_result.lock().unwrap() = None;
                        }
                    } else if self.right_tab == RightTab::Leds {
                        ui.label(
                            egui::RichText::new(format!(
                                "Scène 3D :  flèches : haut, bas, gauche, droite (Maj ×10)  ·  PgHaut/PgBas : profondeur  ·  Q/E ou [ ] tourner de 15°  ·  Suppr supprimer  ·  {CMD}+D dupliquer  ·  D dessiner un tracé  ·  V changer de vue  ·  Échap désélectionner"
                            ))
                            .small()
                            .color(TEXT_WEAK),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new(format!(
                                "Espace pause  ·  R envers  ·  0 sans effet  ·  E tout sans effets  ·  A auto  ·  B blackout  ·  M forme  ·  F plein écran  ·  {CMD}+Z annuler  ·  {CMD}+S enregistrer"
                            ))
                            .small()
                            .color(TEXT_WEAK),
                        );
                    }
                });
            });
        let panel_frame = egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(12, 4));
        egui::Panel::bottom("layers")
            .resizable(true)
            .default_size(200.0)
            .frame(panel_frame)
            .show(ui, |ui| self.layers_panel(ui));
        egui::Panel::left("media")
            .resizable(true)
            .default_size(330.0)
            .frame(panel_frame)
            .show(ui, |ui| self.media_panel(ui));
        // Largeur limitée : l'aperçu garde toujours sa place au centre.
        let win_w = ui.available_width();
        egui::Panel::right("effects")
            .resizable(true)
            .default_size(420.0)
            .size_range(320.0..=(win_w * 0.45).max(320.0))
            .frame(panel_frame)
            .show(ui, |ui| self.right_panel(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG))
            .show(ui, |ui| {
                self.leds_capture(ui);
                self.sketch_capture(ui, None);
                // Sortie, scène 3D ou les deux, quel que soit l'onglet de droite.
                self.leds_central(ui);
            });

        self.media_drag_preview(&ctx);
        self.cutout_window(&ctx);

        self.undo_end(&ctx);
        // Sorties 2 et suivantes : chacune sa fenêtre.
        self.sync_outputs();
        for k in 1..self.outs.len() {
            if self.outs[k].open {
                let title = format!("OZ Mapping — {}", self.project.outputs[k].name);
                ctx.show_viewport_immediate(
                    extra_viewport_id(k),
                    ViewportBuilder::default().with_title(title).with_inner_size([960.0, 540.0]),
                    |ui, _class| self.extra_output_window(ui, k),
                );
            }
        }
        if self.output_open {
            ctx.show_viewport_immediate(
                output_viewport_id(),
                ViewportBuilder::default()
                    .with_title(format!("OZ Mapping — {}", self.project.outputs.first().map_or("Sortie", |o| o.name.as_str())))
                    .with_inner_size([960.0, 540.0]),
                |ui, _class| self.output_window(ui),
            );
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.store_active_cells();
        let session = Session {
            project: Some(self.project.clone()),
            project_path: self.project_path.clone(),
            output_screen: self.output_screen.clone(),
            rhythm_source: self.rhythm.source.clone(),
            rhythm_band: self.rhythm.band,
            rhythm_eq: self.rhythm.eq,
            bpm: Some(self.rhythm.tempo.bpm),
            midi: self.midi_setup.clone(),
            leds_live: self.led.live,
            gen_quality: self.gen_quality,
            isf_repos: Some(self.isf.repos.clone()),
            gen_favorites: self.gen_favorites.clone(),
            video_max_height: video::output_max().1,
            gen_share: self.gen_share,
            gen_min_scale: self.gen_min_scale,
            dmx_live: self.led.dmx_live,
            net: self.net.settings.clone(),
        };
        eframe::set_value(storage, eframe::APP_KEY, &session);
    }

    /// Session enregistrée toutes les 5 s : après un crash, on repart de là.
    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(5)
    }

    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        for rt in &mut self.layers {
            rt.stop();
        }
        self.cue = None;
        if let (Some(gl), Some(r)) = (gl, &self.renderer) {
            r.lock().unwrap().destroy(gl);
        }
    }
}

//! Contrôleurs MIDI : Akai MPD218 (16 pads et 6 potentiomètres, en trois banques A, B, C) et
//! Akai APC mini mk2 (grille de 8 × 8 pads lumineux, 8 boutons sous la grille, 8 à droite,
//! 9 curseurs). Les deux peuvent être branchés ensemble : leurs messages ne se recouvrent pas.
//!
//! Chaque pad ou potentiomètre du dessin du contrôleur correspond à un message MIDI (note ou
//! contrôleur) : les valeurs d'usine du MPD218 (preset 1) sont connues, et « Apprendre » les
//! remplace par le message réellement reçu (preset modifié, autre contrôleur). Une commande du
//! logiciel est assignée à chaque pad (déclenchement) ou potentiomètre (valeur continue).

use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::effects::Effects;
use crate::leds::ScenarioKind;

/// Banques du MPD218 (boutons Pad Bank et Ctrl Bank).
pub const BANKS: usize = 3;
pub const PADS: usize = 16;
pub const KNOBS: usize = 6;
/// APC mini : pads de la grille, boutons (8 sous la grille puis 8 à droite), curseurs.
pub const GRID: usize = 64;
pub const BUTTONS: usize = 16;
pub const FADERS: usize = 9;

/// Contrôleur dessiné dans l'onglet MIDI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Device {
    Mpd218,
    ApcMini,
}

impl Device {
    pub const ALL: [Device; 2] = [Device::Mpd218, Device::ApcMini];

    pub fn name(self) -> &'static str {
        match self {
            Device::Mpd218 => "MPD218",
            Device::ApcMini => "APC mini",
        }
    }

    /// Contrôleur reconnu au nom de son port MIDI.
    pub fn of_port(port: &str) -> Option<Device> {
        let p = port.to_uppercase();
        if p.contains("MPD218") {
            Some(Device::Mpd218)
        } else if p.contains("APC MINI") {
            Some(Device::ApcMini)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Note,
    Cc,
}

/// Message MIDI qui identifie une commande physique : note ou contrôleur, canal (0-15), numéro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Key {
    pub kind: Kind,
    pub channel: u8,
    pub number: u8,
}

impl Key {
    pub fn label(self) -> String {
        match self.kind {
            Kind::Note => format!("note {} · canal {}", self.number, self.channel + 1),
            Kind::Cc => format!("CC {} · canal {}", self.number, self.channel + 1),
        }
    }
}

/// Message reçu : appui (vélocité), relâchement, ou valeur d'un potentiomètre (0-127).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub key: Key,
    pub value: u8,
    /// Note jouée (false : note relâchée). Toujours vrai pour un contrôleur.
    pub on: bool,
}

/// Décode un message MIDI (notes et contrôleurs ; le reste est ignoré).
pub fn parse(bytes: &[u8]) -> Option<Event> {
    let (&status, rest) = bytes.split_first()?;
    let channel = status & 0x0F;
    let (a, b) = (*rest.first()?, rest.get(1).copied().unwrap_or(0));
    match status & 0xF0 {
        0x90 => Some(Event { key: Key { kind: Kind::Note, channel, number: a }, value: b, on: b > 0 }),
        0x80 => Some(Event { key: Key { kind: Kind::Note, channel, number: a }, value: 0, on: false }),
        0xB0 => Some(Event { key: Key { kind: Kind::Cc, channel, number: a }, value: b, on: true }),
        _ => None,
    }
}

/// Commande physique. MPD218 : pad (0 = en bas à gauche, de gauche à droite puis de bas en
/// haut, comme les numéros imprimés) ou potentiomètre (0 = en haut à gauche), dans une banque.
/// APC mini : pad de la grille (0 = en bas à gauche, de gauche à droite puis de bas en haut),
/// bouton (0 à 7 sous la grille, de gauche à droite ; 8 à 15 à droite, de haut en bas),
/// curseur (0 = à gauche).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Control {
    Pad { bank: u8, index: u8 },
    Knob { bank: u8, index: u8 },
    Grid { index: u8 },
    Button { index: u8 },
    Fader { index: u8 },
}

impl Control {
    pub fn all() -> impl Iterator<Item = Control> {
        let pads = (0..BANKS as u8).flat_map(|bank| (0..PADS as u8).map(move |index| Control::Pad { bank, index }));
        let knobs = (0..BANKS as u8).flat_map(|bank| (0..KNOBS as u8).map(move |index| Control::Knob { bank, index }));
        let grid = (0..GRID as u8).map(|index| Control::Grid { index });
        let buttons = (0..BUTTONS as u8).map(|index| Control::Button { index });
        let faders = (0..FADERS as u8).map(|index| Control::Fader { index });
        pads.chain(knobs).chain(grid).chain(buttons).chain(faders)
    }

    /// Déclenchement (pad, bouton) plutôt que valeur continue (potentiomètre, curseur).
    pub fn is_pad(self) -> bool {
        matches!(self, Control::Pad { .. } | Control::Grid { .. } | Control::Button { .. })
    }

    pub fn device(self) -> Device {
        match self {
            Control::Pad { .. } | Control::Knob { .. } => Device::Mpd218,
            _ => Device::ApcMini,
        }
    }

    pub fn name(self) -> String {
        let letter = |b: u8| (b'A' + b) as char;
        match self {
            Control::Pad { bank, index } => format!("Pad {} (banque {})", bank as usize * PADS + index as usize + 1, letter(bank)),
            Control::Knob { bank, index } => {
                format!("Potentiomètre {} (banque {})", bank as usize * KNOBS + index as usize + 1, letter(bank))
            }
            Control::Grid { index } => format!("Pad rangée {} · colonne {} (APC mini)", 8 - index / 8, index % 8 + 1),
            Control::Button { index } if index < 8 => format!("Bouton {} sous la grille (APC mini)", index + 1),
            Control::Button { index } => format!("Bouton {} à droite (APC mini)", index - 7),
            Control::Fader { index } => format!("Curseur {} (APC mini)", index + 1),
        }
    }

    /// Message d'usine du MPD218 (preset 1) : pads en notes 36 à 83 sur le canal 10,
    /// potentiomètres en CC 3, 9, 12 à 27 sur le canal 1.
    /// APC mini mk2 : grille en notes 0 à 63, boutons sous la grille en notes 100 à 107,
    /// boutons de droite en notes 112 à 119, curseurs en CC 48 à 56, sur le canal 1.
    pub fn default_key(self) -> Key {
        const KNOB_CC: [u8; 18] = [3, 9, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];
        match self {
            Control::Pad { bank, index } => Key { kind: Kind::Note, channel: 9, number: 36 + bank * 16 + index },
            Control::Knob { bank, index } => {
                Key { kind: Kind::Cc, channel: 0, number: KNOB_CC[bank as usize * KNOBS + index as usize] }
            }
            Control::Grid { index } => Key { kind: Kind::Note, channel: 0, number: index },
            Control::Button { index } if index < 8 => Key { kind: Kind::Note, channel: 0, number: 100 + index },
            Control::Button { index } => Key { kind: Kind::Note, channel: 0, number: 112 + (index - 8) },
            Control::Fader { index } => Key { kind: Kind::Cc, channel: 0, number: 48 + index },
        }
    }
}

/// Réglage d'effet qu'un potentiomètre ou un LFO peut piloter : nom, minimum, maximum.
/// Tous les curseurs des effets y sont ; l'ordre ne change jamais (les projets et les
/// assignations MIDI gardent le numéro), les nouveaux s'ajoutent à la fin.
pub const FX_PARAMS: [(&str, f32, f32); 95] = [
    ("Luminosité", -1.0, 1.0),
    ("Contraste", 0.0, 3.0),
    ("Saturation", 0.0, 3.0),
    ("Teinte", 0.0, 1.0),
    ("Cycle teinte", -1.0, 1.0),
    ("Négatif", 0.0, 1.0),
    ("Flou", 0.0, 1.0),
    ("Halo lumineux", 0.0, 1.5),
    ("Zoom", 0.2, 5.0),
    ("Rotation", -180.0, 180.0),
    ("Rotation auto", -360.0, 360.0),
    ("Kaléidoscope", 0.0, 16.0),
    ("Pixelisation", 0.0, 1.0),
    ("Décalage RVB", 0.0, 0.05),
    ("Ondulation", 0.0, 0.1),
    ("Fish-eye", -1.5, 1.5),
    ("Tourbillon", -4.0, 4.0),
    ("Tunnel", 0.0, 1.0),
    ("Mosaïque miroir", 1.0, 8.0),
    ("Liquide", 0.0, 0.08),
    ("Palette acide", 0.0, 1.0),
    ("Arc-en-ciel", 0.0, 3.0),
    ("Solarisation", 0.0, 1.0),
    ("Écho", 0.0, 1.0),
    ("Glitch", 0.0, 1.0),
    ("Télé cathodique", 0.0, 1.0),
    ("Stroboscope", 0.0, 20.0),
    ("Pulsation", 0.0, 0.3),
    ("Postérisation", 0.0, 16.0),
    ("Colorisation", 0.0, 1.0),
    ("Contours", 0.0, 1.0),
    ("Vignette", 0.0, 1.0),
    ("Caméra thermique", 0.0, 1.0),
    ("Rotation kaléido", -180.0, 180.0),
    ("Fréquence onde", 0.5, 30.0),
    ("Vitesse onde", 0.0, 20.0),
    ("Ondes de choc", 0.0, 1.0),
    ("Vitesse ondes de choc", 0.05, 3.0),
    ("Mosaïque hexagonale", 0.0, 1.0),
    ("Droste", 0.0, 1.0),
    ("Zoom Droste", -1.5, 1.5),
    ("Flou de zoom", 0.0, 1.0),
    ("Oscillation tourbillon", 0.0, 1.0),
    ("Vitesse tunnel", -2.0, 2.0),
    ("Échelle liquide", 1.0, 20.0),
    ("Vitesse liquide", 0.0, 8.0),
    ("Rotation acide", -1.0, 1.0),
    ("Fréquence pulsation", 0.05, 5.0),
    ("Grain de pellicule", 0.0, 1.0),
    ("Trame BD", 0.0, 1.0),
    ("ASCII", 0.0, 1.0),
    ("3D : inclinaison", -180.0, 180.0),
    ("3D : rotation", -180.0, 180.0),
    ("3D : rotation auto", -180.0, 180.0),
    ("3D : bascule auto", -180.0, 180.0),
    ("3D : distance caméra", 1.0, 8.0),
    ("3D : hauteur du relief", 0.0, 1.0),
    ("3D : colonnes", 8.0, 120.0),
    ("Relief", 0.0, 1.5),
    ("Anaglyphe", 0.0, 0.04),
    ("Drapeau", 0.0, 1.5),
    ("Vitesse drapeau", 0.0, 8.0),
    ("Accordéon", 0.0, 1.0),
    ("Nombre de plis", 2.0, 16.0),
    ("Contours lumineux : arc-en-ciel", 0.0, 1.0),
    ("Contours lumineux : illumination", 0.0, 3.0),
    ("Contours lumineux : seuil", 0.0, 1.0),
    ("Contours lumineux : halo", 1.0, 16.0),
    ("Contours lumineux : assombrir l'image", 0.0, 1.0),
    ("Contours lumineux : vagues de lumière", 0.0, 1.0),
    ("Contours lumineux : vitesse des vagues", -2.0, 2.0),
    ("Contours lumineux : ondulation", 0.0, 0.02),
    ("Contours lumineux : vitesse d'ondulation", 0.0, 3.0),
    ("Masque : arc-en-ciel", 0.0, 1.0),
    ("Masque : néon contour", 0.0, 2.0),
    ("Masque : largeur néon", 0.001, 0.05),
    ("Masque : lueur intérieure", 0.0, 1.5),
    ("Masque : comètes", 0.0, 2.0),
    ("Masque : nombre de comètes", 1.0, 12.0),
    ("Masque : pointillés", 0.0, 2.0),
    ("Masque : nombre de pointillés", 4.0, 120.0),
    ("Masque : vitesse des comètes", -1.0, 1.0),
    ("Masque : lignes concentriques", 0.0, 1.0),
    ("Masque : échos extérieurs", 0.0, 1.5),
    ("Masque : onde de forme", 0.0, 0.05),
    ("Masque : densité des lignes", 2.0, 60.0),
    ("Masque : vitesse des lignes", -3.0, 3.0),
    ("Masque : rotation", -180.0, 180.0),
    ("Masque : rotation auto", -360.0, 360.0),
    ("Masque : respiration", -0.15, 0.15),
    ("Masque : fréquence respiration", 0.05, 4.0),
    ("Destruction : avancement", 0.0, 1.0),
    ("Destruction : boucle", 0.0, 1.0),
    ("Destruction : morceaux", 3.0, 40.0),
    ("Destruction : lueur des fissures", 0.0, 2.0),
];

/// Champ des effets piloté par le réglage `k` de `FX_PARAMS`.
pub fn fx_param(fx: &mut Effects, k: usize) -> Option<&mut f32> {
    Some(match k {
        0 => &mut fx.brightness,
        1 => &mut fx.contrast,
        2 => &mut fx.saturation,
        3 => &mut fx.hue,
        4 => &mut fx.hue_speed,
        5 => &mut fx.invert,
        6 => &mut fx.blur,
        7 => &mut fx.bloom,
        8 => &mut fx.zoom,
        9 => &mut fx.rotate,
        10 => &mut fx.rotate_speed,
        11 => &mut fx.kaleido,
        12 => &mut fx.pixelate,
        13 => &mut fx.rgb_shift,
        14 => &mut fx.wave_amp,
        15 => &mut fx.fisheye,
        16 => &mut fx.swirl,
        17 => &mut fx.polar,
        18 => &mut fx.tiles,
        19 => &mut fx.liquid,
        20 => &mut fx.acid,
        21 => &mut fx.rainbow,
        22 => &mut fx.solarize,
        23 => &mut fx.echo,
        24 => &mut fx.glitch,
        25 => &mut fx.crt,
        26 => &mut fx.strobe,
        27 => &mut fx.pulse,
        28 => &mut fx.posterize,
        29 => &mut fx.tint_amount,
        30 => &mut fx.edge,
        31 => &mut fx.vignette,
        32 => &mut fx.thermal,
        33 => &mut fx.kaleido_spin,
        34 => &mut fx.wave_freq,
        35 => &mut fx.wave_speed,
        36 => &mut fx.shock,
        37 => &mut fx.shock_speed,
        38 => &mut fx.hexagon,
        39 => &mut fx.droste,
        40 => &mut fx.droste_speed,
        41 => &mut fx.zoom_blur,
        42 => &mut fx.swirl_speed,
        43 => &mut fx.tunnel_speed,
        44 => &mut fx.liquid_scale,
        45 => &mut fx.liquid_speed,
        46 => &mut fx.acid_speed,
        47 => &mut fx.pulse_rate,
        48 => &mut fx.grain,
        49 => &mut fx.halftone,
        50 => &mut fx.ascii,
        51 => &mut fx.rot3d_x,
        52 => &mut fx.rot3d_y,
        53 => &mut fx.spin3d_y,
        54 => &mut fx.spin3d_x,
        55 => &mut fx.dist3d,
        56 => &mut fx.height3d,
        57 => &mut fx.voxels,
        58 => &mut fx.relief,
        59 => &mut fx.anaglyph,
        60 => &mut fx.flag,
        61 => &mut fx.flag_speed,
        62 => &mut fx.fold,
        63 => &mut fx.fold_count,
        64 => &mut fx.lines_rainbow,
        65 => &mut fx.lines_glow,
        66 => &mut fx.lines_threshold,
        67 => &mut fx.lines_width,
        68 => &mut fx.lines_dim,
        69 => &mut fx.lines_flow,
        70 => &mut fx.lines_flow_speed,
        71 => &mut fx.lines_wobble,
        72 => &mut fx.lines_wobble_speed,
        73 => &mut fx.shape_rainbow,
        74 => &mut fx.shape_glow,
        75 => &mut fx.shape_width,
        76 => &mut fx.shape_inner,
        77 => &mut fx.shape_trace,
        78 => &mut fx.shape_trace_count,
        79 => &mut fx.shape_dashes,
        80 => &mut fx.shape_dash_count,
        81 => &mut fx.shape_trace_speed,
        82 => &mut fx.shape_ripple,
        83 => &mut fx.shape_echo,
        84 => &mut fx.shape_wave,
        85 => &mut fx.shape_ripple_freq,
        86 => &mut fx.shape_ripple_speed,
        87 => &mut fx.mask_rotate,
        88 => &mut fx.mask_spin,
        89 => &mut fx.shape_breathe,
        90 => &mut fx.shape_breathe_rate,
        91 => &mut fx.shatter_amount,
        92 => &mut fx.shatter_speed,
        93 => &mut fx.shatter_size,
        94 => &mut fx.shatter_glow,
        _ => return None,
    })
}

/// Ce que montre la sortie : tout, ou un seul genre de calque (onglet Live de l'iPad, pads).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShowMode {
    #[default]
    All,
    /// Le dessin de l'iPad.
    Drawing,
    /// Le bassin de la chimie.
    Chemistry,
    /// Vidéos et photos.
    Media,
    /// Visuels générés.
    Visual,
}

impl ShowMode {
    pub const ALL: [ShowMode; 5] = [ShowMode::All, ShowMode::Drawing, ShowMode::Chemistry, ShowMode::Media, ShowMode::Visual];

    pub fn name(self) -> &'static str {
        match self {
            ShowMode::All => "Tout",
            ShowMode::Drawing => "Dessin",
            ShowMode::Chemistry => "Chimie",
            ShowMode::Media => "Médias",
            ShowMode::Visual => "Visuel généré",
        }
    }
}

/// Commande du logiciel déclenchée par un pad, ou réglée par un potentiomètre.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Action {
    #[default]
    None,
    // --- Pads : déclenchements.
    /// Case du tableau (calque, colonne).
    PlayCell { layer: usize, column: usize },
    /// Toute une colonne du tableau.
    PlayColumn { column: usize },
    /// Preset d'effets (par son nom) sur le calque sélectionné.
    Preset { name: String },
    RandomEffect,
    ClearEffects,
    /// Média de la liste (index) sur le calque sélectionné.
    LaunchMedia { index: usize },
    NextMedia,
    PrevMedia,
    NextLayer,
    /// Sélectionne le calque.
    SelectLayer { layer: usize },
    Blackout,
    /// Noir tant que le pad est enfoncé.
    BlackoutHold,
    White,
    Bypass,
    Grid,
    Tap,
    Pause,
    Reverse,
    AutoFx,
    /// « Casser ! » : destruction du masque du calque sélectionné.
    Shatter,
    /// Envoi aux WLED (bascule).
    LedLive,
    /// Scénario LED.
    LedScenario { kind: ScenarioKind },
    /// Appareil DMX (id) : allumer / éteindre.
    DmxToggle { fixture: u32 },
    /// Appareil DMX (id) à fond tant qu'on appuie (fumée, bulles, flash).
    DmxHold { fixture: u32 },
    /// Lasers ILDA : armer / désarmer, tout arrêter, réglage mémorisé (rang) sur tous les lasers.
    LaserArm,
    LaserStop,
    LaserCue { index: usize },
    /// Tempo divisé par deux / doublé.
    TempoHalf,
    TempoDouble,
    /// Ce que suivent les LEDs (image de la sortie, couleur de la vidéo, couleur unie…).
    LedSource { source: crate::leds::Source },
    /// Enchaînement des scénarios LED au hasard (bascule).
    LedChain,
    /// Visuel généré sur le calque sélectionné (Off : l'enlève).
    Visual { pattern: crate::generator::Pattern },
    /// Montrer / cacher un calque.
    LayerVisible { layer: usize },
    /// Enchaînement des colonnes du tableau (bascule).
    Chain,
    /// Enregistrement vidéo de la sortie (bascule).
    Record,
    /// Mix auto du calque sélectionné (bascule).
    MixAuto,
    /// Réaction au rythme du calque sélectionné (bascule).
    React,
    // --- Potentiomètres : valeurs continues.
    Master,
    /// Opacité d'un calque (aucun : le calque sélectionné).
    Opacity { layer: Option<usize> },
    /// Vitesse de lecture du calque sélectionné (×0,25 à ×4, ×1 au milieu).
    Speed,
    /// Durée des transitions entre presets.
    PresetFade,
    LedBrightness,
    /// Vitesse des scénarios LED (×0,25 à ×4).
    LedSpeed,
    /// LEDs : flash sur les temps, luminosité qui suit le volume.
    LedFlash,
    LedFollow,
    /// Teinte de la couleur unie des LEDs.
    LedHue,
    /// Durée de chaque scénario quand ils s'enchaînent.
    LedChainSecs,
    /// Réglage d'effet (index dans `FX_PARAMS`) du calque sélectionné.
    Effect { param: usize },
    /// Part du visuel généré par-dessus la vidéo, sur le calque sélectionné.
    VisualMix,
    /// Calque du dessin à distance : effets, visuel et mix retirés (le dessin tel qu'on le trace).
    DrawingPlain,
    /// Ce que montre la sortie (les calques des autres genres sont cachés).
    Mode { mode: ShowMode },
    /// Sortie (rang) où vont le dessin et la chimie de l'iPad, et que montre son aperçu.
    IpadOutput { output: usize },
    /// Montrer / cacher un groupe de calques (id).
    GroupVisible { group: u32 },
    /// Effet d'un groupe de calques (le même encore : arrêté).
    GroupFx { group: u32, fx: crate::group_fx::GroupFx },
}

impl Action {
    /// Commandes proposées pour un pad.
    pub fn triggers() -> Vec<Action> {
        vec![
            Action::PlayCell { layer: 0, column: 0 },
            Action::PlayColumn { column: 0 },
            Action::Preset { name: String::new() },
            Action::RandomEffect,
            Action::ClearEffects,
            Action::LaunchMedia { index: 0 },
            Action::NextMedia,
            Action::PrevMedia,
            Action::SelectLayer { layer: 0 },
            Action::NextLayer,
            Action::Blackout,
            Action::BlackoutHold,
            Action::White,
            Action::Bypass,
            Action::Grid,
            Action::Tap,
            Action::TempoHalf,
            Action::TempoDouble,
            Action::Pause,
            Action::Reverse,
            Action::AutoFx,
            Action::Shatter,
            Action::LedLive,
            Action::LedScenario { kind: ScenarioKind::HeartBeat },
            Action::LedSource { source: crate::leds::Source::Video },
            Action::LedChain,
            Action::Chain,
            Action::Record,
            Action::MixAuto,
            Action::React,
            Action::DmxToggle { fixture: 0 },
            Action::DmxHold { fixture: 0 },
            Action::LaserArm,
            Action::LaserStop,
            Action::LaserCue { index: 0 },
            Action::Mode { mode: ShowMode::Drawing },
            Action::IpadOutput { output: 0 },
            Action::GroupVisible { group: 1 },
            Action::GroupFx { group: 1, fx: crate::group_fx::GroupFx::Chase },
        ]
    }

    /// Commandes proposées pour un potentiomètre.
    pub fn continuous() -> Vec<Action> {
        vec![
            Action::Master,
            Action::Opacity { layer: None },
            Action::Speed,
            Action::PresetFade,
            Action::LedBrightness,
            Action::LedSpeed,
            Action::LedFlash,
            Action::LedFollow,
            Action::LedHue,
            Action::LedChainSecs,
            Action::Effect { param: 0 },
            Action::VisualMix,
        ]
    }

    /// Commande de média ou de lecture : le calque du dessin à distance n'affiche pas de vidéo,
    /// elle va donc au calque de contenu quand c'est lui qui est choisi. (Effets et visuels,
    /// eux, vont au calque choisi, dessin compris.)
    pub fn targets_content(&self) -> bool {
        matches!(
            self,
            Action::LaunchMedia { .. }
                | Action::NextMedia
                | Action::PrevMedia
                | Action::Pause
                | Action::Reverse
                | Action::MixAuto
                | Action::Speed
        )
    }

    /// Même commande, paramètres mis à part.
    pub fn same_kind(&self, other: &Action) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    /// Nom du type de commande.
    pub fn title(&self) -> &'static str {
        match self {
            Action::None => "Rien",
            Action::PlayCell { .. } => "Case du tableau",
            Action::PlayColumn { .. } => "Colonne du tableau",
            Action::Preset { .. } => "Preset d'effets",
            Action::RandomEffect => "Effet au hasard",
            Action::ClearEffects => "Sans effet (calque)",
            Action::LaunchMedia { .. } => "Média de la liste",
            Action::NextMedia => "Média suivant",
            Action::PrevMedia => "Média précédent",
            Action::SelectLayer { .. } => "Choisir un calque",
            Action::NextLayer => "Calque suivant",
            Action::Blackout => "Blackout",
            Action::BlackoutHold => "Noir tant qu'on appuie",
            Action::White => "Écran blanc",
            Action::Bypass => "Tout sans effets",
            Action::Grid => "Mire",
            Action::Tap => "Tap tempo",
            Action::Pause => "Pause / lecture",
            Action::Reverse => "Lecture à l'envers",
            Action::AutoFx => "Effets AUTO",
            Action::Shatter => "Casser ! (destruction)",
            Action::LedLive => "Envoi aux WLED",
            Action::LedScenario { .. } => "Scénario LED",
            Action::DmxToggle { .. } => "Appareil DMX : allumer / éteindre",
            Action::DmxHold { .. } => "Appareil DMX : tant qu'on appuie",
            Action::LaserArm => "Lasers : armer / désarmer",
            Action::LaserStop => "Lasers : STOP",
            Action::LaserCue { .. } => "Laser : réglage mémorisé",
            Action::TempoHalf => "Tempo ÷2",
            Action::TempoDouble => "Tempo ×2",
            Action::LedSource { .. } => "LEDs : ce qu'elles suivent",
            Action::LedChain => "LEDs : enchaîner les scénarios",
            Action::LedSpeed => "Vitesse des scénarios LED",
            Action::LedFlash => "LEDs : flash sur les temps",
            Action::LedFollow => "LEDs : suivent le volume",
            Action::LedHue => "LEDs : teinte de la couleur unie",
            Action::LedChainSecs => "LEDs : durée de chaque scénario",
            Action::Master => "Luminosité générale",
            Action::Opacity { .. } => "Opacité d'un calque",
            Action::Speed => "Vitesse de lecture",
            Action::PresetFade => "Durée des transitions",
            Action::LedBrightness => "Luminosité des LEDs",
            Action::Effect { .. } => "Réglage d'effet",
            Action::Visual { .. } => "Visuel généré",
            Action::LayerVisible { .. } => "Montrer / cacher un calque",
            Action::Chain => "Enchaîner les colonnes",
            Action::Record => "Enregistrer la sortie",
            Action::MixAuto => "Mix auto (calque)",
            Action::React => "Réaction au rythme (calque)",
            Action::VisualMix => "Part du visuel généré",
            Action::DrawingPlain => "Dessin sans effet",
            Action::Mode { .. } => "Mode de la sortie",
            Action::IpadOutput { .. } => "Sortie de l'iPad",
            Action::GroupVisible { .. } => "Montrer / cacher un groupe",
            Action::GroupFx { .. } => "Effet de groupe",
        }
    }

    /// Texte court affiché sur le dessin du contrôleur.
    pub fn short(&self) -> String {
        match self {
            Action::None => String::new(),
            Action::PlayCell { layer, column } => format!("Case C{} L{}", column + 1, layer + 1),
            Action::PlayColumn { column } => format!("Colonne {}", column + 1),
            Action::Preset { name } => name.clone(),
            Action::LaunchMedia { index } => format!("Média {}", index + 1),
            Action::SelectLayer { layer } => format!("Calque {}", layer + 1),
            Action::LedScenario { kind } => kind.name().split(" (").next().unwrap_or("").to_owned(),
            Action::Opacity { layer: Some(l) } => format!("Opacité C{}", l + 1),
            Action::Opacity { layer: None } => "Opacité".into(),
            Action::DmxToggle { .. } => "DMX on/off".into(),
            Action::DmxHold { .. } => "DMX à fond".into(),
            Action::LaserCue { index } => format!("Laser {}", index + 1),
            Action::LedSource { source } => format!("LEDs : {}", source.name().split(" (").next().unwrap_or("")),
            Action::LedChain => "Enchaîner scénarios".into(),
            Action::LedSpeed => "Vitesse scénarios".into(),
            Action::LedFlash => "Flash temps".into(),
            Action::LedFollow => "Suit volume".into(),
            Action::LedHue => "Teinte LEDs".into(),
            Action::LedChainSecs => "Durée scénario".into(),
            Action::Effect { param } => FX_PARAMS.get(*param).map_or("Effet", |p| p.0).to_owned(),
            other => other.title().to_owned(),
        }
    }
}

/// Commande assignée à un pad ou un potentiomètre.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub control: Control,
    pub action: Action,
}

/// Réglages MIDI (gardés d'une session à l'autre, quel que soit le projet).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiSetup {
    /// Port choisi (sinon : tous les contrôleurs reconnus, ou le premier port tout court).
    pub port: Option<String>,
    /// Messages appris, à la place des valeurs d'usine.
    pub learned: Vec<(Control, Key)>,
    pub bindings: Vec<Binding>,
}

impl MidiSetup {
    pub fn key_of(&self, c: Control) -> Key {
        self.learned.iter().find(|l| l.0 == c).map_or(c.default_key(), |l| l.1)
    }

    pub fn control_of(&self, k: Key) -> Option<Control> {
        Control::all().find(|&c| self.key_of(c) == k)
    }

    /// Associe `k` à `c` (et le retire d'une autre commande qui l'avait).
    pub fn learn(&mut self, c: Control, k: Key) {
        self.learned.retain(|l| l.0 != c);
        // Une autre commande qui recevait ce message (en usine ou appris) n'en reçoit plus.
        let others: Vec<Control> = Control::all().filter(|&o| o != c && self.key_of(o) == k).collect();
        self.learned.push((c, k));
        for o in others {
            self.learned.retain(|l| l.0 != o);
            // Message impossible : la commande ne répond plus jusqu'à un nouvel apprentissage.
            self.learned.push((o, Key { kind: Kind::Note, channel: 15, number: 127 }));
        }
    }

    pub fn action(&self, c: Control) -> &Action {
        static NONE: Action = Action::None;
        self.bindings.iter().find(|b| b.control == c).map_or(&NONE, |b| &b.action)
    }

    pub fn set_action(&mut self, c: Control, a: Action) {
        self.bindings.retain(|b| b.control != c);
        if a != Action::None {
            self.bindings.push(Binding { control: c, action: a });
        }
    }
}

/// Entrée MIDI ouverte : les messages arrivent dans `queue` (thread de midir).
pub struct Input {
    _conn: midir::MidiInputConnection<()>,
    pub port: String,
    queue: Arc<Mutex<Vec<Event>>>,
}

/// Ports MIDI d'entrée disponibles.
pub fn ports() -> Vec<String> {
    let Ok(input) = midir::MidiInput::new("OZ Mapping") else { return Vec::new() };
    input.ports().iter().filter_map(|p| input.port_name(p).ok()).collect()
}

impl Input {
    pub fn open(name: &str) -> Result<Self> {
        let mut input = midir::MidiInput::new("OZ Mapping").map_err(|e| anyhow!("MIDI indisponible : {e}"))?;
        input.ignore(midir::Ignore::All);
        let port = input
            .ports()
            .into_iter()
            .find(|p| input.port_name(p).is_ok_and(|n| n == name))
            .ok_or_else(|| anyhow!("{name} n'est plus branché"))?;
        let queue = Arc::new(Mutex::new(Vec::new()));
        let q = queue.clone();
        let conn = input
            .connect(
                &port,
                "oz-mapping-in",
                move |_, bytes, _| {
                    if let Some(e) = parse(bytes) {
                        q.lock().unwrap().push(e);
                    }
                },
                (),
            )
            .map_err(|e| anyhow!("connexion à {name} : {e}"))?;
        Ok(Self { _conn: conn, port: name.to_owned(), queue })
    }

    pub fn drain(&self) -> Vec<Event> {
        std::mem::take(&mut *self.queue.lock().unwrap())
    }
}

/// Ports à ouvrir : celui choisi s'il est là, sinon tous les contrôleurs reconnus (MPD218,
/// APC mini), sinon le premier. L'APC mini mk2 a un second port « Notes » (mode clavier) :
/// il n'est pas ouvert, les pads y joueraient en double.
pub fn pick_ports(ports: &[String], wanted: Option<&str>) -> Vec<String> {
    if let Some(p) = wanted.and_then(|w| ports.iter().find(|p| p.as_str() == w)) {
        return vec![p.clone()];
    }
    let mut known: Vec<String> = Vec::new();
    for d in Device::ALL {
        let mut of: Vec<&String> = ports.iter().filter(|p| Device::of_port(p) == Some(d) && !is_notes_port(p)).collect();
        // Sous Windows le second port s'appelle « MIDIIN2 (…) » : le premier suffit.
        of.truncate(1);
        known.extend(of.into_iter().cloned());
    }
    if known.is_empty() { ports.first().cloned().into_iter().collect() } else { known }
}

fn is_notes_port(port: &str) -> bool {
    let p = port.to_uppercase();
    p.contains("NOTES") || p.contains("MIDIIN2") || p.contains("MIDIOUT2")
}

/// Couleurs de la palette des pads de l'APC mini mk2 (numéro envoyé comme vélocité).
pub mod apc_color {
    pub const OFF: u8 = 0;
    pub const WHITE: u8 = 3;
    pub const RED: u8 = 5;
    pub const ORANGE: u8 = 9;
    pub const YELLOW: u8 = 13;
    pub const GREEN: u8 = 21;
    pub const CYAN: u8 = 37;
    pub const BLUE: u8 = 45;
    pub const PURPLE: u8 = 49;
    pub const MAGENTA: u8 = 53;

    /// Couleur à l'écran d'un numéro de la palette.
    pub fn rgb(c: u8) -> [u8; 3] {
        match c {
            WHITE => [235, 235, 235],
            RED => [255, 40, 30],
            ORANGE => [255, 120, 20],
            YELLOW => [250, 220, 30],
            GREEN => [40, 220, 70],
            CYAN => [30, 180, 255],
            BLUE => [50, 80, 255],
            PURPLE => [130, 70, 255],
            MAGENTA => [255, 60, 230],
            _ => [0, 0, 0],
        }
    }
}

/// Voyant d'un pad ou d'un bouton de l'APC mini mk2.
/// Pads de la grille : note sur le canal 1 à 7 (luminosité de 10 à 100 % ; ici 50 % au repos,
/// 100 % en vif), vélocité = couleur
/// de la palette. Boutons (une seule couleur) : note sur le canal 1, vélocité 0 (éteint) ou 1.
pub fn apc_led(c: Control, color: u8, bright: bool) -> Option<[u8; 3]> {
    let note = c.default_key().number;
    match c {
        Control::Grid { .. } => Some([if bright { 0x96 } else { 0x92 }, note, color]),
        Control::Button { .. } => Some([0x90, note, u8::from(color != apc_color::OFF)]),
        _ => None,
    }
}

/// Sortie MIDI vers l'APC mini (voyants des pads).
pub struct Output {
    conn: midir::MidiOutputConnection,
}

impl Output {
    /// Ouvre la sortie du même appareil que le port d'entrée `input` (même nom, sinon le
    /// premier port APC mini qui n'est pas celui des notes).
    pub fn open_for(input: &str) -> Result<Self> {
        let out = midir::MidiOutput::new("OZ Mapping").map_err(|e| anyhow!("MIDI indisponible : {e}"))?;
        let ports = out.ports();
        let name = |p: &midir::MidiOutputPort| out.port_name(p).unwrap_or_default();
        let port = ports
            .iter()
            .find(|p| name(p) == input)
            .or_else(|| ports.iter().find(|p| Device::of_port(&name(p)) == Some(Device::ApcMini) && !is_notes_port(&name(p))))
            .ok_or_else(|| anyhow!("pas de sortie MIDI pour {input}"))?
            .clone();
        let port_name = name(&port);
        let conn = out.connect(&port, "oz-mapping-out").map_err(|e| anyhow!("sortie {port_name} : {e}"))?;
        Ok(Self { conn })
    }

    pub fn send(&mut self, bytes: &[u8]) -> bool {
        self.conn.send(bytes).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pads_and_knobs() {
        let pad = parse(&[0x99, 40, 100]).unwrap();
        assert_eq!(pad.key, Key { kind: Kind::Note, channel: 9, number: 40 });
        assert!(pad.on);
        assert!(!parse(&[0x99, 40, 0]).unwrap().on);
        assert!(!parse(&[0x89, 40, 64]).unwrap().on);
        let knob = parse(&[0xB0, 3, 64]).unwrap();
        assert_eq!(knob.key.kind, Kind::Cc);
        assert!(parse(&[0xA9, 40, 10]).is_none());
    }

    #[test]
    fn factory_layout_is_unique_and_learnable() {
        let mut m = MidiSetup::default();
        let keys: std::collections::HashSet<Key> = Control::all().map(|c| m.key_of(c)).collect();
        assert_eq!(keys.len(), BANKS * (PADS + KNOBS) + GRID + BUTTONS + FADERS);
        let pad5 = Control::Pad { bank: 0, index: 4 };
        assert_eq!(m.control_of(Key { kind: Kind::Note, channel: 9, number: 40 }), Some(pad5));
        // Un pad appris sur le message d'un autre : l'autre ne répond plus.
        let k = m.key_of(Control::Pad { bank: 1, index: 0 });
        m.learn(pad5, k);
        assert_eq!(m.control_of(k), Some(pad5));
        for i in 0..FX_PARAMS.len() {
            assert!(fx_param(&mut Effects::default(), i).is_some());
        }
    }

    #[test]
    fn apc_mini_layout_and_leds() {
        let m = MidiSetup::default();
        let note = |number| Key { kind: Kind::Note, channel: 0, number };
        // Grille : note 0 en bas à gauche, 63 en haut à droite.
        assert_eq!(m.control_of(note(0)), Some(Control::Grid { index: 0 }));
        assert_eq!(m.control_of(note(63)), Some(Control::Grid { index: 63 }));
        assert_eq!(m.control_of(note(100)), Some(Control::Button { index: 0 }));
        assert_eq!(m.control_of(note(107)), Some(Control::Button { index: 7 }));
        assert_eq!(m.control_of(note(112)), Some(Control::Button { index: 8 }));
        assert_eq!(m.control_of(note(119)), Some(Control::Button { index: 15 }));
        assert_eq!(m.control_of(Key { kind: Kind::Cc, channel: 0, number: 56 }), Some(Control::Fader { index: 8 }));
        assert!(Control::Grid { index: 5 }.is_pad() && Control::Button { index: 9 }.is_pad() && !Control::Fader { index: 0 }.is_pad());
        // Voyants : pad en couleur à pleine luminosité ou tamisé, bouton allumé ou éteint.
        assert_eq!(apc_led(Control::Grid { index: 9 }, apc_color::GREEN, true), Some([0x96, 9, 21]));
        assert_eq!(apc_led(Control::Grid { index: 9 }, apc_color::OFF, false), Some([0x92, 9, 0]));
        assert_eq!(apc_led(Control::Button { index: 8 }, apc_color::RED, true), Some([0x90, 112, 1]));
        assert_eq!(apc_led(Control::Fader { index: 0 }, apc_color::RED, true), None);
    }

    #[test]
    fn opens_every_known_controller_but_not_the_notes_port() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ports = p(&["IAC Bus 1", "APC mini mk2 Control", "APC mini mk2 Notes", "MPD218 Port A"]);
        assert_eq!(pick_ports(&ports, None), p(&["MPD218 Port A", "APC mini mk2 Control"]));
        assert_eq!(pick_ports(&ports, Some("IAC Bus 1")), p(&["IAC Bus 1"]));
        assert_eq!(pick_ports(&p(&["APC mini mk2", "MIDIIN2 (APC mini mk2)"]), None), p(&["APC mini mk2"]));
        assert_eq!(pick_ports(&p(&["Clavier"]), None), p(&["Clavier"]));
        assert_eq!(Device::of_port("APC mini mk2 Control"), Some(Device::ApcMini));
    }
}

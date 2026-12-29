//! Enchaînements d'effets LED calés sur la musique.
//!
//! Le « scénario musical » écoute le morceau (grosse caisse et volume réel), y reconnaît quatre
//! moments — calme (le break), montée, drop, plein régime — et joue pour chacun ses effets, avec
//! sa luminosité et son allure. Les effets changent sur les mesures, jamais au milieu d'un temps ;
//! le drop coupe net, avec un éclair, et repart sur le coup de grosse caisse qui l'annonce.
//!
//! Le même lecteur sert à l'enchaînement au hasard quand il est calé sur les mesures.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::leds::{ScenarioKind as K, hash01};
use crate::palettes::Palette;

/// Moment du morceau.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Moment {
    /// Le break : plus (ou presque plus) de grosse caisse, volume en baisse.
    Calm,
    /// La montée avant le drop : roulements, volume qui remonte.
    Build,
    /// Le drop : la grosse caisse revient d'un coup.
    Drop,
    /// Le morceau tourne à plein régime.
    #[default]
    Groove,
}

impl Moment {
    pub const ALL: [Moment; 4] = [Moment::Calm, Moment::Build, Moment::Drop, Moment::Groove];

    pub fn name(self) -> &'static str {
        match self {
            Moment::Calm => "Calme",
            Moment::Build => "Montée",
            Moment::Drop => "Drop",
            Moment::Groove => "Plein régime",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Moment::Calm => "Le break : la grosse caisse s'arrête ou se fait rare, le volume baisse",
            Moment::Build => "La montée : roulements de caisse claire, volume qui remonte avant le drop",
            Moment::Drop => "Le drop : la grosse caisse revient d'un coup après un break",
            Moment::Groove => "Le morceau tourne : la grosse caisse est là, sans surprise",
        }
    }
}

/// Ce qui se joue pendant un moment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phase {
    /// Effets joués tour à tour (tirés au hasard, jamais deux fois le même de suite).
    pub kinds: Vec<K>,
    /// Luminosité du moment (0-1).
    pub brightness: f32,
    /// Allure des effets par rapport au tempo : 0,5 (demi-tempo), 1 ou 2 (double).
    pub speed: f32,
    /// Coup de lumière sur chaque grosse caisse (0 : aucun, 1 : noir entre deux coups).
    pub punch: f32,
    /// Palette du moment (automatique : celle de l'effet général).
    pub palette: Palette,
}

impl Default for Phase {
    fn default() -> Self {
        Self { kinds: Vec::new(), brightness: 1.0, speed: 1.0, punch: 0.0, palette: Palette::Auto }
    }
}

impl Phase {
    fn new(kinds: &[K], brightness: f32, speed: f32, punch: f32) -> Self {
        Self { kinds: kinds.to_vec(), brightness, speed, punch, palette: Palette::Auto }
    }

    /// Allure ramenée à une de celles qui gardent les effets sur les temps.
    pub fn pace(&self) -> f32 {
        if self.speed < 0.75 {
            0.5
        } else if self.speed < 1.5 {
            1.0
        } else {
            2.0
        }
    }
}

/// Scénario musical : les effets de chaque moment, et la façon de passer de l'un à l'autre.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Show {
    pub on: bool,
    pub calm: Phase,
    pub build: Phase,
    pub drop: Phase,
    pub groove: Phase,
    /// Mesures (de 4 temps) entre deux changements d'effet au sein d'un moment.
    pub bars: u32,
    /// Mesures que dure le drop avant de revenir au plein régime.
    pub drop_bars: u32,
    /// Éclair blanc à l'impact du drop (0 : aucun).
    pub flash: f32,
    /// Sensibilité aux breaks (1 : normale ; plus : un court silence de la grosse caisse suffit).
    pub sensitivity: f32,
    /// Jeux de luminosité quand le drop dure (0 : lumière à plat, 1 : jusqu'au noir) : pompe sur
    /// les temps, poursuite, alternance, roulement en fin de phrase. Plus léger en plein régime.
    pub dim: f32,
}

impl Default for Show {
    fn default() -> Self {
        Self { on: false, ..Preset::Club.show() }
    }
}

impl Show {
    pub fn phase(&self, m: Moment) -> &Phase {
        match m {
            Moment::Calm => &self.calm,
            Moment::Build => &self.build,
            Moment::Drop => &self.drop,
            Moment::Groove => &self.groove,
        }
    }

    pub fn phase_mut(&mut self, m: Moment) -> &mut Phase {
        match m {
            Moment::Calm => &mut self.calm,
            Moment::Build => &mut self.build,
            Moment::Drop => &mut self.drop,
            Moment::Groove => &mut self.groove,
        }
    }

    /// Scénario proposé dont celui-ci est la copie conforme (aucun : il a été retouché).
    pub fn preset(&self) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| {
            let s = p.show();
            Moment::ALL.into_iter().all(|m| s.phase(m) == self.phase(m)) && (s.bars, s.drop_bars, s.flash, s.dim) == (self.bars, self.drop_bars, self.flash, self.dim)
        })
    }

    /// Un effet qui clignote fort est au programme.
    pub fn harsh(&self) -> bool {
        Moment::ALL.into_iter().any(|m| self.phase(m).kinds.iter().any(|k| k.harsh()))
    }

    /// Valeurs relues d'un fichier ramenées dans leurs bornes.
    pub fn sanitize(&mut self) {
        self.bars = self.bars.clamp(1, 64);
        self.drop_bars = self.drop_bars.clamp(1, 64);
        self.flash = if self.flash.is_finite() { self.flash.clamp(0.0, 1.0) } else { 0.0 };
        self.sensitivity = if self.sensitivity.is_finite() { self.sensitivity.clamp(0.4, 2.5) } else { 1.0 };
        self.dim = if self.dim.is_finite() { self.dim.clamp(0.0, 1.0) } else { 0.0 };
        for m in Moment::ALL {
            let p = self.phase_mut(m);
            p.brightness = if p.brightness.is_finite() { p.brightness.clamp(0.0, 1.0) } else { 1.0 };
            p.punch = if p.punch.is_finite() { p.punch.clamp(0.0, 1.0) } else { 0.0 };
            p.speed = if p.speed.is_finite() { p.pace() } else { 1.0 };
            p.kinds.truncate(64);
        }
    }
}

/// Scénarios proposés.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Club,
    Tunnel,
    Ambiance,
    Spectrum,
    Fire,
    Rave,
}

impl Preset {
    pub const ALL: [Preset; 6] = [Preset::Club, Preset::Tunnel, Preset::Ambiance, Preset::Spectrum, Preset::Fire, Preset::Rave];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Club => "Club (break et drop)",
            Preset::Tunnel => "Tunnel",
            Preset::Ambiance => "Ambiance douce",
            Preset::Spectrum => "Spectre du son",
            Preset::Fire => "Feu",
            Preset::Rave => "Rave (stroboscopes)",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Preset::Club => "Break : lumière basse qui respire. Montée : paillettes de plus en plus serrées. Drop : éclair blanc, puis ondes et barres sur chaque temps. Entre deux : comètes, poursuites, dégradés.",
            Preset::Tunnel => "Pour une enfilade d'arches. Break : marée lente. Montée : la vrille s'enroule. Drop : éclair, puis ondes de choc et rafales d'arches vers le fond. Entre deux : anneaux, aller-retour, hyperespace.",
            Preset::Ambiance => "Sans éclair ni coup : aurores, océan et nuages de couleur, un peu plus vifs quand la musique revient. Pour un bar, un repas, une installation.",
            Preset::Spectrum => "Les LEDs dessinent le son : lave et fonte pendant le break, égaliseur, énergie et barres au drop.",
            Preset::Fire => "Bougies pendant le break, le feu monte, feux d'artifice et flammes sonores au drop. En couleurs de feu.",
            Preset::Rave => "Comme Club, en plus dur : stroboscope sonore et rafales au drop. Attention aux personnes sensibles à la lumière.",
        }
    }

    pub fn show(self) -> Show {
        let p = Phase::new;
        let base = Show { on: true, calm: Phase::default(), build: Phase::default(), drop: Phase::default(), groove: Phase::default(), bars: 8, drop_bars: 8, flash: 1.0, sensitivity: 1.0, dim: 0.6 };
        match self {
            Preset::Club => Show {
                calm: p(&[K::Breathe, K::Aurora, K::Noise, K::Wave, K::Stars, K::Twinkle], 0.45, 0.5, 0.0),
                build: p(&[K::Glitter, K::Running, K::TheaterChase, K::Saw], 0.7, 1.0, 0.0),
                drop: p(&[K::BeatWaves, K::Bpm, K::FxBar, K::FxMultiBar, K::Sequence, K::FxEnergy, K::Fireworks], 1.0, 1.0, 0.35),
                groove: p(&[K::Comets, K::Chase, K::Juggle, K::Rainbow, K::Gradient, K::WaveColors, K::Sinelon, K::Spotlights, K::Flow, K::FxScroll], 0.85, 1.0, 0.15),
                ..base
            },
            Preset::Tunnel => Show {
                calm: p(&[K::TnTide, K::TnVortex, K::TnGate], 0.45, 0.5, 0.0),
                build: p(&[K::TnHelix, K::TnFill, K::TnWarp], 0.7, 1.0, 0.0),
                drop: p(&[K::TnShock, K::TnVolley, K::TnRings, K::TnChecker], 1.0, 1.0, 0.3),
                groove: p(&[K::TnRings, K::TnScan, K::TnHelix, K::TnSound, K::TnVortex, K::TnWarp, K::TnGate], 0.85, 1.0, 0.15),
                ..base
            },
            Preset::Ambiance => Show {
                calm: p(&[K::Breathe, K::Stars, K::Candle, K::Pacifica], 0.35, 0.5, 0.0),
                build: p(&[K::Aurora, K::Noise, K::Twinkle], 0.55, 1.0, 0.0),
                drop: p(&[K::Plasma, K::Pride, K::Flow, K::WaveColors], 0.85, 1.0, 0.1),
                groove: p(&[K::Wave, K::Gradient, K::Colorloop, K::Noise, K::Aurora, K::Pacifica], 0.7, 1.0, 0.0),
                bars: 16,
                flash: 0.0,
                dim: 0.0,
                ..base
            },
            Preset::Spectrum => Show {
                calm: p(&[K::FxLava, K::FxMelt, K::FxSpectrum], 0.5, 1.0, 0.0),
                build: p(&[K::FxScroll, K::FxWavelength, K::FxMarching], 0.75, 1.0, 0.0),
                drop: p(&[K::FxEnergy, K::FxPower, K::FxEqualizer, K::FxBar, K::FxBlocks], 1.0, 1.0, 0.25),
                groove: p(&[K::FxScroll, K::FxWavelength, K::FxEqualizer, K::FxMagnitude, K::FxRain, K::FxScan, K::FxPixels], 0.9, 1.0, 0.0),
                flash: 0.7,
                dim: 0.4,
                ..base
            },
            Preset::Fire => {
                let hot = |mut ph: Phase| {
                    ph.palette = Palette::Fire;
                    ph
                };
                Show {
                    calm: hot(p(&[K::Candle, K::Sunrise, K::Breathe], 0.4, 0.5, 0.0)),
                    build: hot(p(&[K::Fire, K::Popcorn, K::Twinkle], 0.7, 1.0, 0.0)),
                    drop: hot(p(&[K::FxFire, K::Fireworks, K::Meteor, K::BeatWaves], 1.0, 1.0, 0.3)),
                    groove: hot(p(&[K::Fire, K::Meteor, K::Comets, K::Drip, K::Glitter], 0.85, 1.0, 0.1)),
                    dim: 0.4,
                    ..base
                }
            }
            Preset::Rave => Show {
                calm: p(&[K::Twinkle, K::Breathe, K::Stars], 0.3, 0.5, 0.0),
                build: p(&[K::TheaterChase, K::Sparkles, K::Railway], 0.7, 2.0, 0.0),
                drop: p(&[K::FxStrobe, K::StrobeMega, K::TnVolley, K::BeatWaves, K::FxBar], 1.0, 1.0, 0.5),
                groove: p(&[K::Bpm, K::Chase, K::TriChase, K::Comets, K::Sequence, K::FxMultiBar], 0.9, 1.0, 0.25),
                bars: 4,
                dim: 0.8,
                ..base
            },
        }
    }
}

/// Ce que le lecteur doit jouer : rien, l'enchaînement au hasard calé sur les mesures, ou un
/// scénario musical.
#[derive(Clone, Copy)]
pub enum Program<'a> {
    Off,
    /// Un effet au hasard toutes les `bars` mesures, fondu de `fade` secondes.
    Random { bars: u32, fade: f32 },
    Show(&'a Show),
}

/// Ce que le lecteur entend à cette image.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heard {
    pub now: f64,
    /// Position dans les temps et durée d'un temps (secondes), d'après l'onglet Rythme.
    pub beat: f64,
    pub period: f64,
    /// Un coup de grosse caisse tombe sur cette image ; attaques des médiums sur cette image.
    pub kick: bool,
    pub hits: u32,
    /// Volume réel (sans gain automatique).
    pub loud: f32,
    /// Un son est écouté (micro, carte son) : sinon, pas de détection, seulement le tempo.
    pub listening: bool,
    /// Enveloppe du dernier coup de grosse caisse (ou du dernier temps, sans son écouté).
    pub kick_env: f32,
}

/// Jeu de luminosité d'une mesure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DimKind {
    /// Lumière à plat.
    #[default]
    None,
    /// Coup de lumière sur chaque temps, qui retombe jusqu'au suivant.
    Pump,
    /// La même chose un temps sur deux.
    Half,
    /// Une zone de lumière traverse l'installation à chaque temps.
    Chase,
    /// Un groupe sur deux, en alternance à chaque temps.
    Split,
    /// La lumière monte pendant toute la mesure.
    Swell,
    /// Une vague lente le long de l'installation.
    Wave,
    /// Coups sur les temps, et un roulement serré sur le dernier.
    Stutter,
}

/// Jeu de luminosité en cours : lequel, sa profondeur et où on en est dans la mesure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dimmer {
    pub kind: DimKind,
    /// 0 : sans effet ; 1 : les creux vont jusqu'au noir.
    pub depth: f32,
    /// Temps écoulés depuis le début de la mesure (0 à 4).
    pub beat: f32,
    /// Sens de la poursuite (il change d'une mesure à l'autre).
    pub flip: bool,
}

impl Dimmer {
    /// Luminosité (0-1) d'une LED : `pos` est sa place le long de l'installation (0-1), `odd`
    /// dit si elle est dans un groupe de rang impair.
    pub fn at(&self, pos: f32, odd: bool) -> f32 {
        let depth = self.depth.clamp(0.0, 1.0);
        if depth <= 0.0 || self.kind == DimKind::None {
            return 1.0;
        }
        let b = self.beat.clamp(0.0, 4.0);
        let f = b.fract();
        // 1 sur le coup, puis ça retombe.
        let hit = |x: f32, fall: f32| (-fall * x).exp();
        let level = match self.kind {
            DimKind::None => 1.0,
            DimKind::Pump => hit(f, 3.5),
            DimKind::Half => hit(b % 2.0 / 2.0, 3.0),
            DimKind::Chase => {
                let head = if self.flip { 1.0 - f } else { f };
                let d = (pos - head).abs();
                (1.0 - d.min(1.0 - d) / 0.3).max(0.0)
            }
            DimKind::Split => {
                if (b as u32).is_multiple_of(2) != odd {
                    hit(f, 2.5)
                } else {
                    0.0
                }
            }
            DimKind::Swell => (b / 4.0).powf(1.5),
            DimKind::Wave => 0.5 + 0.5 * (std::f32::consts::TAU * (pos * 1.5 - b / 2.0)).cos(),
            DimKind::Stutter => {
                if b < 3.0 {
                    hit(f, 3.5)
                } else if ((f * 4.0) as u32).is_multiple_of(2) {
                    1.0
                } else {
                    0.0
                }
            }
        };
        1.0 - depth * (1.0 - level.clamp(0.0, 1.0))
    }
}

/// Consigne du lecteur pour l'image : l'effet à jouer (et celui qu'il remplace, pendant le
/// fondu), l'horloge de chacun, la luminosité, l'éclair du drop et les paillettes de la montée.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cue {
    pub on: bool,
    pub moment: Moment,
    pub kind: K,
    pub palette: Palette,
    /// Horloge de l'effet, en temps (un entier = un temps, avec l'allure du moment).
    pub t: f32,
    pub prev: K,
    pub prev_palette: Palette,
    pub prev_t: f32,
    /// Part de l'effet en cours (0 : encore l'ancien, 1 : lui seul).
    pub mix: f32,
    pub brightness: f32,
    pub flash: f32,
    pub sparkle: f32,
    /// Jeu de luminosité du drop qui dure (voir `Show::dim`).
    pub dim: Dimmer,
}

/// Horloge qui en suit une autre sans jamais sauter ni reculer : c'est elle qui fait avancer
/// les effets. Les temps entendus recalent l'horloge du lecteur par à-coups (un coup de grosse
/// caisse un peu en avance, un tempo mal estimé) ; jouer ces à-coups tels quels faisait hoqueter
/// les effets sur chaque coup. Celle-ci rattrape l'écart en allant jusqu'à un quart plus vite ou
/// plus lentement, pas plus.
#[derive(Clone, Copy, Debug, Default)]
struct Glide {
    pos: f64,
    /// Temps par seconde, lissés.
    rate: f64,
}

impl Glide {
    /// Avance de `dt` secondes vers `target`. Rend le nombre entier de temps repris d'un coup
    /// quand l'écart est trop grand pour être rattrapé (tempo retapé) : 0 d'ordinaire.
    fn follow(&mut self, target: f64, dt: f64, period: f64) -> f64 {
        let nominal = 1.0 / period;
        if self.rate <= 0.0 {
            self.rate = nominal;
            self.pos = target;
            return 0.0;
        }
        self.rate += (nominal - self.rate) * (1.0 - (-dt / 0.4).exp());
        let step = dt * self.rate;
        self.pos += step;
        let mut gap = target - self.pos;
        let mut whole = 0.0;
        if gap.abs() > 4.0 {
            whole = gap.round();
            self.pos += whole;
            gap -= whole;
        }
        self.pos += (gap * (1.0 - (-dt / 0.3).exp())).clamp(-0.25 * step, 0.25 * step);
        whole
    }
}

/// Effet en cours de lecture, avec son horloge : `from_t` au temps `from_beat`, puis `speed`
/// temps d'effet par temps de musique.
#[derive(Clone, Copy, Debug)]
struct Layer {
    kind: K,
    palette: Palette,
    from_beat: f64,
    from_t: f64,
    speed: f64,
}

impl Layer {
    fn t(&self, clock: f64) -> f64 {
        (clock - self.from_beat) * self.speed + self.from_t
    }
}

/// Plus petit volume de référence : en dessous, c'est le silence (≈ −48 dB).
const FLOOR: f32 = 0.004;

/// Lecteur : suit la musique d'une image à l'autre et donne la consigne (`Cue`).
pub struct Player {
    seed: u32,
    /// 0 : arrêté, 1 : hasard sur les mesures, 2 : scénario musical.
    mode: u8,
    last: Option<f64>,
    dt: f64,
    /// Nos temps : un entier tombe sur chaque coup de grosse caisse. Sert à décider (mesures,
    /// durée du drop) ; ce qu'on voit avance avec `fx`, qui la suit sans à-coup.
    clock: f64,
    /// Horloge des effets du lecteur, et celle donnée aux effets joués hors scénario.
    fx: Glide,
    out: Glide,
    /// Numéro du moment en cours (pour tirer ses jeux de luminosité).
    serial: u32,
    last_kick: Option<f64>,
    /// Temps sans grosse caisse avant le coup de cette image, et coups d'affilée (à moins d'un
    /// temps et demi l'un de l'autre).
    gap_before: f64,
    row: u32,
    /// Volume : moyennes sur une demi-seconde et sur deux secondes, niveau des passages pleins,
    /// plus bas niveau du calme en cours.
    loud_mid: f32,
    loud_slow: f32,
    reference: f32,
    loud_min: f32,
    /// Attaques récentes des médiums (roulements), signes de montée accumulés (secondes) et
    /// instant du dernier.
    rolls: VecDeque<f64>,
    signs: f64,
    sign_at: f64,
    moment: Moment,
    moment_at: f64,
    moment_beat: f64,
    /// Temps où le calme a commencé (gardé pendant la montée).
    calm_beat: f64,
    /// Drop parti sur un seul coup : à confirmer par le suivant. Après un faux départ, on
    /// attend deux coups d'affilée.
    unconfirmed: bool,
    wary: bool,
    hold: Option<Moment>,
    request: Option<Option<Moment>>,
    cur: Layer,
    prev: Layer,
    before: K,
    fade_at: f64,
    fade_secs: f64,
    next_change: f64,
    picks: u32,
    brightness: f32,
    flash_at: f64,
    flash_amp: f32,
}

impl Default for Player {
    fn default() -> Self {
        let layer = Layer { kind: K::default(), palette: Palette::Auto, from_beat: 0.0, from_t: 0.0, speed: 1.0 };
        Self {
            seed: 0,
            mode: 0,
            last: None,
            dt: 0.0,
            clock: 0.0,
            fx: Glide::default(),
            out: Glide::default(),
            serial: 0,
            last_kick: None,
            gap_before: f64::MAX,
            row: 0,
            loud_mid: 0.0,
            loud_slow: 0.0,
            reference: 0.0,
            loud_min: 0.0,
            rolls: VecDeque::new(),
            signs: 0.0,
            sign_at: 0.0,
            moment: Moment::Groove,
            moment_at: 0.0,
            moment_beat: 0.0,
            calm_beat: 0.0,
            unconfirmed: false,
            wary: false,
            hold: None,
            request: None,
            cur: layer,
            prev: layer,
            before: K::default(),
            fade_at: 0.0,
            fade_secs: 0.0,
            next_change: 0.0,
            picks: 0,
            brightness: 1.0,
            flash_at: f64::MIN,
            flash_amp: 0.0,
        }
    }
}

impl Player {
    /// Moment en cours, moment imposé à la main (aucun : la musique décide), effet joué.
    pub fn moment(&self) -> Moment {
        self.moment
    }

    pub fn held(&self) -> Option<Moment> {
        self.hold
    }

    pub fn playing(&self) -> K {
        self.cur.kind
    }

    /// Position dans les temps, sans à-coup : l'horloge des effets joués hors scénario.
    pub fn beats(&self) -> f64 {
        self.out.pos
    }

    /// Mesures avant le prochain changement d'effet.
    pub fn bars_left(&self) -> f64 {
        ((self.next_change - self.clock) / 4.0).max(0.0)
    }

    /// Volume du moment par rapport aux passages pleins du morceau (1 : autant).
    pub fn energy(&self) -> f32 {
        (self.loud_mid / self.reference.max(FLOOR)).clamp(0.0, 1.5)
    }

    /// Demande venue de l'interface : un moment imposé (le drop se déclenche puis rend la
    /// main), ou `None` pour laisser la musique décider.
    pub fn request(&mut self, m: Option<Moment>) {
        self.request = Some(m);
    }

    /// Avance d'une image.
    pub fn step(&mut self, program: Program<'_>, h: Heard) -> Cue {
        let period = h.period.clamp(0.2, 2.0);
        self.dt = self.last.map_or(0.0, |l| (h.now - l).clamp(0.0, 0.25));
        if self.last.is_none() {
            self.seed = (h.now.to_bits() >> 12) as u32 ^ 0x9E37_79B9;
        }
        self.last = Some(h.now);
        self.listen(&h, period);
        let mode = match program {
            Program::Off => 0,
            Program::Random { .. } => 1,
            Program::Show(_) => 2,
        };
        if mode != self.mode {
            // Départ (ou arrêt) : plein régime, et un effet tout de suite.
            self.mode = mode;
            self.moment = Moment::Groove;
            self.moment_at = h.now;
            self.moment_beat = self.clock.floor();
            self.hold = None;
            self.unconfirmed = false;
            self.wary = false;
            self.next_change = self.clock;
            self.brightness = 1.0;
            self.flash_amp = 0.0;
        }
        let (kinds, bars, fade, phase, dim): (Vec<K>, u32, f64, Phase, f32) = match program {
            Program::Off => {
                self.request = None;
                return Cue::default();
            }
            Program::Random { bars, fade } => {
                self.request = None;
                (K::ALL.into_iter().filter(|k| !k.harsh()).collect(), bars, f64::from(fade.max(0.0)), Phase::default(), 0.0)
            }
            Program::Show(show) => {
                self.detect(show, &h, period);
                let phase = show.phase(self.moment).clone();
                let kinds = if phase.kinds.is_empty() { show.groove.kinds.clone() } else { phase.kinds.clone() };
                // Les jeux de luminosité : en entier pendant le drop, en plus léger en plein régime.
                let dim = match self.moment {
                    Moment::Drop => show.dim,
                    Moment::Groove => show.dim * 0.4,
                    Moment::Calm | Moment::Build => 0.0,
                };
                (kinds, show.bars, period, phase, dim.clamp(0.0, 1.0))
            }
        };
        let span = f64::from(bars.clamp(1, 64) * 4);
        // Tempo retapé : l'horloge a pu repartir en arrière ; le prochain changement ne doit
        // pas rester loin devant.
        if self.next_change - self.clock > span {
            self.next_change = self.clock.floor() + span;
        }
        if self.clock >= self.next_change {
            // Sur la mesure. (Après une longue pause, on repart de maintenant.)
            let at = if self.clock - self.next_change > span { self.clock.floor() } else { self.next_change };
            self.next_change = at + span;
            if kinds.len() > 1 || !kinds.contains(&self.cur.kind) {
                let kind = self.pick(&kinds);
                self.switch(kind, &phase, at, fade, h.now);
            }
        } else if !kinds.contains(&self.cur.kind) {
            // Programme changé en cours de route : l'effet joué n'en fait plus partie.
            let kind = self.pick(&kinds);
            self.switch(kind, &phase, self.clock.round(), period, h.now);
        }
        // Réglages du moment retouchés pendant qu'il joue.
        self.cur.palette = phase.palette;
        let pace = f64::from(phase.pace());
        if (self.cur.speed - pace).abs() > 1e-6 {
            self.cur = Layer { from_t: self.cur.t(self.fx.pos), from_beat: self.fx.pos, speed: pace, ..self.cur };
        }
        // Montée : de plus en plus pressante.
        let ramp = if self.moment == Moment::Build { 1.0 - (-(self.clock - self.moment_beat).max(0.0) / 8.0).exp() as f32 } else { 0.0 };
        let target = phase.brightness.clamp(0.0, 1.0) + (1.0 - phase.brightness.clamp(0.0, 1.0)) * 0.6 * ramp;
        let tau = if target > self.brightness { 0.1 } else { 0.7 };
        self.brightness += (target - self.brightness) * (1.0 - (-self.dt / tau).exp()) as f32;
        let punch = phase.punch.clamp(0.0, 1.0) * (1.0 - h.kick_env.clamp(0.0, 1.0));
        let mix = if self.fade_secs <= 1e-3 { 1.0 } else { ((h.now - self.fade_at) / self.fade_secs).clamp(0.0, 1.0) as f32 };
        Cue {
            on: true,
            moment: self.moment,
            kind: self.cur.kind,
            palette: self.cur.palette,
            t: self.cur.t(self.fx.pos) as f32,
            prev: self.prev.kind,
            prev_palette: self.prev.palette,
            prev_t: self.prev.t(self.fx.pos) as f32,
            mix: mix * mix * (3.0 - 2.0 * mix),
            brightness: self.brightness * (1.0 - punch),
            flash: self.flash_amp * (-(h.now - self.flash_at).max(0.0) / 0.22).exp() as f32,
            sparkle: ramp,
            dim: self.dimmer(dim),
        }
    }

    /// Jeu de luminosité de la mesure en cours. Le premier coup du drop garde toute sa force :
    /// le jeu ne commence qu'à sa deuxième mesure (deux secondes environ). Ensuite un jeu par
    /// mesure, jamais deux fois le même de suite, et un roulement ou une montée pour finir
    /// chaque phrase de quatre. En plein régime, tout dure deux fois plus longtemps.
    fn dimmer(&self, depth: f32) -> Dimmer {
        let since = (self.fx.pos - self.moment_beat).max(0.0);
        let bar = (since / 4.0) as u32;
        let drop = self.moment == Moment::Drop;
        if depth <= 0.0 || (drop && bar == 0) {
            return Dimmer::default();
        }
        const POOL: [DimKind; 5] = [DimKind::Pump, DimKind::Chase, DimKind::Half, DimKind::Split, DimKind::Wave];
        let slot = if drop { bar } else { bar / 2 };
        let seed = self.seed ^ self.serial.wrapping_mul(0x9E37_79B9);
        let draw = |slot: u32| (hash01(seed, slot, 53) * POOL.len() as f32) as usize % POOL.len();
        let kind = if slot % 4 == 3 {
            if hash01(seed, slot, 59) < 0.5 { DimKind::Stutter } else { DimKind::Swell }
        } else {
            let mut k = draw(slot);
            if slot > 0 && (slot - 1) % 4 != 3 && draw(slot - 1) == k {
                k = (k + 1) % POOL.len();
            }
            POOL[k]
        };
        Dimmer { kind, depth, beat: (since % 4.0) as f32, flip: bar % 2 == 1 }
    }

    /// Horloge et volume, que le lecteur joue ou non (le niveau de référence est prêt quand on
    /// lance un scénario au milieu d'un morceau).
    fn listen(&mut self, h: &Heard, period: f64) {
        if !h.listening {
            self.clock = h.beat;
            self.last_kick = None;
            self.row = 0;
            self.rolls.clear();
            self.glide(period);
            return;
        }
        self.clock += self.dt / period;
        if h.kick {
            let gap = self.last_kick.map_or(f64::MAX, |k| (h.now - k) / period);
            self.gap_before = gap;
            self.row = if gap < 1.5 { self.row + 1 } else { 1 };
            // Les coups donnent les temps : en douceur quand ils se suivent, d'un coup après un silence.
            self.clock += (self.clock.round() - self.clock) * if gap >= 2.0 { 1.0 } else { 0.5 };
            self.last_kick = Some(h.now);
        }
        self.glide(period);
        for _ in 0..h.hits.min(4) {
            self.rolls.push_back(h.now);
        }
        while self.rolls.front().is_some_and(|&t| h.now - t > 2.0 * period) {
            self.rolls.pop_front();
        }
        let follow = |tau: f64| (1.0 - (-self.dt / tau).exp()) as f32;
        self.loud_mid += (h.loud - self.loud_mid) * follow(0.4);
        self.loud_slow += (h.loud - self.loud_slow) * follow(1.5);
        // Référence : monte vite avec les passages pleins, redescend lentement, et pas du tout
        // pendant un break (sauf s'il s'éternise : c'est alors le nouveau niveau du morceau).
        let calm = self.mode == 2 && matches!(self.moment, Moment::Calm | Moment::Build) && h.now - self.moment_at < 120.0;
        if self.loud_slow > self.reference {
            self.reference += (self.loud_slow - self.reference) * follow(2.0);
        } else if !calm {
            self.reference += (self.loud_slow - self.reference) * follow(40.0);
        }
    }

    /// Fait suivre l'horloge du lecteur à celles des effets. Un écart repris d'un coup (tempo
    /// retapé) déplace d'autant le départ des effets en cours : ils ne bougent pas.
    fn glide(&mut self, period: f64) {
        let whole = self.fx.follow(self.clock, self.dt, period);
        self.cur.from_beat += whole;
        self.prev.from_beat += whole;
        self.out.follow(self.clock, self.dt, period);
    }

    /// Reconnaît le moment du morceau.
    fn detect(&mut self, show: &Show, h: &Heard, period: f64) {
        if let Some(req) = self.request.take() {
            match req {
                Some(Moment::Drop) => {
                    self.hold = None;
                    self.unconfirmed = false;
                    self.enter(Moment::Drop, show, h, period, 1.0, false);
                }
                Some(m) => {
                    self.hold = Some(m);
                    if self.moment != m {
                        self.enter(m, show, h, period, 0.0, false);
                    }
                }
                None => self.hold = None,
            }
        }
        // Le drop dure son nombre de mesures, puis le morceau tourne.
        if self.moment == Moment::Drop && !self.unconfirmed && self.clock - self.moment_beat >= f64::from(show.drop_bars.clamp(1, 64) * 4) {
            self.enter(Moment::Groove, show, h, period, 0.0, false);
        }
        if self.hold.is_some() || !h.listening {
            return;
        }
        let s = f64::from(show.sensitivity.clamp(0.4, 2.5));
        let gap = self.last_kick.map_or(f64::MAX, |k| (h.now - k) / period);
        let reference = self.reference.max(FLOOR);
        let energy = self.loud_slow / reference;
        match self.moment {
            Moment::Groove | Moment::Drop => {
                if self.unconfirmed {
                    if h.kick && self.row >= 2 {
                        self.unconfirmed = false;
                        self.wary = false;
                    } else if gap > 1.6 {
                        // Un coup isolé dans le break : ce n'était pas le drop.
                        self.unconfirmed = false;
                        self.wary = true;
                        self.enter(Moment::Calm, show, h, period, 0.0, true);
                        return;
                    }
                }
                // Plus de grosse caisse du tout ; ou moins de grosse caisse et un volume en
                // baisse ; ou le volume qui s'effondre.
                let lost = gap > 8.0 / s;
                let dipped = gap > 2.5 / s && energy < 0.8;
                let fell = gap > 1.25 && h.loud / reference < (0.35 * s as f32).min(0.6) && self.loud_mid / reference < 0.6;
                if lost || dipped || fell {
                    self.unconfirmed = false;
                    self.wary = false;
                    self.enter(Moment::Calm, show, h, period, 0.0, false);
                }
            }
            Moment::Calm | Moment::Build => {
                self.loud_min = self.loud_min.min(self.loud_mid);
                let calm_beats = self.clock - self.calm_beat;
                if h.kick {
                    // Plus le break était bas, plus l'impact est fort.
                    let contrast = ((1.0 - self.loud_min / reference) * 2.0).clamp(0.0, 1.0);
                    let strong = h.loud >= 0.6 * reference;
                    if self.gap_before >= 3.5 && strong && !self.wary {
                        // Coup franc après un vrai silence de la grosse caisse : le drop, tout de suite.
                        self.unconfirmed = true;
                        self.enter(Moment::Drop, show, h, period, contrast, false);
                    } else if self.row >= 2 {
                        // La grosse caisse est revenue (deux coups d'affilée).
                        self.wary = false;
                        if calm_beats >= 4.0 {
                            let floor = if calm_beats >= 8.0 { 0.25 } else { 0.0 };
                            self.enter(Moment::Drop, show, h, period, (contrast * 0.6).max(floor), false);
                        } else {
                            self.enter(Moment::Groove, show, h, period, 0.0, false);
                        }
                    }
                    return;
                }
                // Montée : roulement (attaques serrées des médiums) ou volume qui remonte.
                let rolling = self.rolls.len() as f64 / 2.0 >= 3.0 && self.loud_mid > 0.25 * reference;
                let swelling = self.loud_mid > self.loud_min * 1.5 + 0.002 && self.loud_mid > 0.3 * reference && self.loud_mid > self.loud_slow * 1.06;
                if rolling || swelling {
                    self.signs = (self.signs + self.dt).min(8.0);
                    self.sign_at = h.now;
                } else {
                    self.signs = (self.signs - self.dt).max(0.0);
                }
                if self.moment == Moment::Calm && self.signs > period && calm_beats >= 2.0 {
                    self.enter(Moment::Build, show, h, period, 0.0, false);
                } else if self.moment == Moment::Build && h.now - self.sign_at > 8.0 * period {
                    self.enter(Moment::Calm, show, h, period, 0.0, true);
                }
            }
        }
    }

    /// Change de moment : son premier effet, fondu selon le moment (le drop coupe net, avec son
    /// éclair d'intensité `impact`). `resume` : retour au calme en cours (faux départ, montée
    /// retombée), dont on garde le début et le niveau le plus bas.
    fn enter(&mut self, m: Moment, show: &Show, h: &Heard, period: f64, impact: f32, resume: bool) {
        let from = self.moment;
        self.moment = m;
        self.moment_at = h.now;
        self.moment_beat = self.clock.round();
        self.serial = self.serial.wrapping_add(1);
        self.signs = 0.0;
        self.sign_at = h.now;
        if m == Moment::Calm && !resume && from != Moment::Build {
            self.calm_beat = self.clock;
            self.loud_min = self.loud_mid;
        }
        let phase = show.phase(m);
        let kinds: &[K] = if phase.kinds.is_empty() { &show.groove.kinds } else { &phase.kinds };
        let kind = self.pick(kinds);
        let fade = match m {
            Moment::Drop => 0.0,
            Moment::Build => period,
            Moment::Calm | Moment::Groove => 2.0 * period,
        };
        if fade <= 0.0 {
            // Coupe franche : l'effet d'avant disparaît, son horloge peut se recaler d'un coup,
            // et le nouvel effet part pile sur le temps.
            self.fx.pos = self.clock;
        }
        self.switch(kind, phase, self.moment_beat, fade, h.now);
        self.next_change = self.moment_beat + f64::from(show.bars.clamp(1, 64) * 4);
        if m == Moment::Drop {
            self.flash_at = h.now;
            self.flash_amp = impact.clamp(0.0, 1.0) * show.flash.clamp(0.0, 1.0);
            self.brightness = phase.brightness.clamp(0.0, 1.0);
        }
    }

    /// Effet suivant : au hasard, ni celui qui joue ni (s'il y a le choix) celui d'avant.
    fn pick(&mut self, kinds: &[K]) -> K {
        if kinds.is_empty() {
            return K::Rainbow;
        }
        self.picks = self.picks.wrapping_add(1);
        let n = kinds.len();
        let start = (hash01(self.seed, self.picks, 17) * n as f32) as usize % n;
        let mut fallback = kinds[start];
        for k in 0..n {
            let kind = kinds[(start + k) % n];
            if kind == self.cur.kind {
                continue;
            }
            if kind != self.before || n <= 2 {
                return kind;
            }
            fallback = kind;
        }
        fallback
    }

    /// Lance l'effet `kind` au temps `at` : son horloge démarre au début d'un cycle (les
    /// effets ont des cycles de 2, 4, 8 ou 16 temps), l'ancien continue le temps du fondu.
    fn switch(&mut self, kind: K, phase: &Phase, at: f64, fade: f64, now: f64) {
        self.before = self.cur.kind;
        self.prev = self.cur;
        let t = ((self.cur.t(at) / 16.0).floor() + 1.0) * 16.0;
        self.cur = Layer { kind, palette: phase.palette, from_beat: at, from_t: if t >= 65_536.0 { 0.0 } else { t }, speed: f64::from(phase.pace()) };
        self.fade_at = now;
        self.fade_secs = fade;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Morceau de synthèse à 120 BPM (un temps = 0,5 s), joué image par image à 100 images/s.
    /// `music(temps)` donne (grosse caisse présente, volume).
    struct Deck {
        player: Player,
        show: Show,
        frame: u64,
        last_kick: i64,
        /// (temps, consigne) de chaque image.
        log: Vec<(f64, Cue)>,
    }

    impl Deck {
        fn new(show: Show) -> Self {
            Self { player: Player::default(), show, frame: 0, last_kick: -1, log: Vec::new() }
        }

        /// Joue jusqu'au temps `until`.
        fn play(&mut self, until: f64, music: impl Fn(f64) -> (bool, f32)) {
            loop {
                let now = self.frame as f64 / 100.0;
                let beat = now * 2.0;
                if beat >= until {
                    break;
                }
                let (kicks, level) = music(beat);
                let kick = kicks && beat.floor() as i64 > self.last_kick;
                if kick {
                    self.last_kick = beat.floor() as i64;
                }
                // Le volume suit la grosse caisse : fort sur le coup, puis il retombe un peu.
                let loud = if kicks { level * (0.7 + 0.3 * (-beat.fract() * 4.0).exp() as f32) } else { level };
                let h = Heard { now, beat, period: 0.5, kick, hits: 0, loud, listening: true, kick_env: (-beat.fract() * 3.5).exp() as f32 };
                let cue = self.player.step(Program::Show(&self.show), h);
                self.log.push((beat, cue));
                self.frame += 1;
            }
        }

        fn at(&self, beat: f64) -> Cue {
            self.log.iter().find(|(b, _)| *b >= beat).unwrap().1
        }

        /// Premier temps, à partir de `from`, où le moment est `m`.
        fn first(&self, from: f64, m: Moment) -> Option<f64> {
            self.log.iter().find(|(b, c)| *b >= from && c.moment == m).map(|(b, _)| *b)
        }
    }

    #[test]
    fn break_then_drop() {
        let show = Preset::Club.show();
        let mut d = Deck::new(show.clone());
        // 8 temps de silence, 56 de plein régime, 16 de break (plus de grosse caisse, volume au
        // quart), puis le drop.
        let song = |b: f64| {
            if b < 8.0 {
                (false, 0.0)
            } else if (64.0..80.0).contains(&b) {
                (false, 0.12)
            } else {
                (true, 0.5)
            }
        };
        d.play(140.0, song);
        // Silence : calme. Le morceau démarre d'un coup : c'est déjà un drop, qui retombe en
        // plein régime après ses 8 mesures.
        assert_eq!(d.at(7.0).moment, Moment::Calm);
        assert_eq!(d.at(8.5).moment, Moment::Drop);
        assert_eq!(d.at(44.0).moment, Moment::Groove);
        assert!(show.groove.kinds.contains(&d.at(44.0).kind));
        // Break : reconnu en moins de trois temps, lumière basse, effets du calme.
        let calm = d.first(60.0, Moment::Calm).expect("break non reconnu");
        assert!((64.0..67.5).contains(&calm), "break reconnu au temps {calm}");
        let c = d.at(78.0);
        assert_eq!(c.moment, Moment::Calm);
        assert!(show.calm.kinds.contains(&c.kind), "{:?}", c.kind);
        assert!(c.brightness < 0.5 && c.mix > 0.99, "{c:?}");
        // Drop : sur le coup de grosse caisse lui-même, net, avec l'éclair et la pleine lumière.
        let drop = d.first(70.0, Moment::Drop).expect("drop non reconnu");
        assert!((80.0..80.1).contains(&drop), "drop reconnu au temps {drop}");
        let c = d.at(drop);
        assert!(show.drop.kinds.contains(&c.kind), "{:?}", c.kind);
        assert!(c.flash > 0.8 && c.mix == 1.0 && c.brightness > 0.9, "{c:?}");
        // Son horloge part d'un début de cycle, pile sur le coup.
        assert!((c.t / 16.0 - (c.t / 16.0).round()).abs() < 0.01, "horloge du drop : {}", c.t);
        // L'éclair ne dure pas ; le drop tient ses 8 mesures, puis le plein régime revient.
        assert!(d.at(drop + 2.0).flash < 0.02);
        assert_eq!(d.at(drop + 30.0).moment, Moment::Drop);
        assert_eq!(d.at(drop + 34.0).moment, Moment::Groove);
        // Pendant le drop, l'effet change sur la mesure (toutes les 8 mesures : ici, à sa fin).
        let changes: Vec<f64> = d.log.windows(2).filter(|w| w[0].1.kind != w[1].1.kind && w[1].0 > drop + 1.0).map(|w| w[1].0 - drop).collect();
        assert!(!changes.is_empty());
        assert!(changes.iter().all(|c| (c / 4.0 - (c / 4.0).round()).abs() < 0.05), "changements hors mesure : {changes:?}");
    }

    #[test]
    fn a_lone_kick_is_not_a_drop_twice() {
        let mut d = Deck::new(Preset::Club.show());
        // Plein régime, puis un break bas avec un coup de grosse caisse isolé, aussi fort que
        // ceux du plein régime, tous les 4 temps.
        let song = |b: f64| {
            if !(48.0..80.0).contains(&b) {
                (true, 0.5)
            } else if (b as i64) % 4 == 0 && b.fract() < 0.2 {
                (true, 0.5)
            } else {
                (false, 0.15)
            }
        };
        d.play(120.0, song);
        // Les coups isolés du break (temps 52, 56, 60…) : au plus un faux départ, vite annulé.
        let drops: Vec<f64> = d.log.windows(2).filter(|w| w[0].1.moment != Moment::Drop && w[1].1.moment == Moment::Drop && (50.0..80.0).contains(&w[1].0)).map(|w| w[1].0).collect();
        assert!(drops.len() <= 1, "faux drops : {drops:?}");
        assert_eq!(d.at(70.0).moment, Moment::Calm);
        assert_eq!(d.at(79.0).moment, Moment::Calm);
        // Le vrai retour de la grosse caisse (deux coups d'affilée) : le drop.
        let drop = d.first(79.5, Moment::Drop).expect("drop non reconnu");
        assert!(drop < 81.2, "drop reconnu au temps {drop}");
    }

    #[test]
    fn a_short_fill_is_not_a_break() {
        let mut d = Deck::new(Preset::Club.show());
        // Deux temps sans grosse caisse, volume inchangé : un simple roulement.
        let song = |b: f64| if (62.0..64.0).contains(&b) { (false, 0.5) } else { (true, 0.5) };
        d.play(90.0, song);
        assert!(d.log.iter().filter(|(b, _)| *b > 40.0).all(|(_, c)| c.moment == Moment::Groove), "{:?}", d.first(40.0, Moment::Calm));
    }

    #[test]
    fn a_build_ramps_up_before_the_drop() {
        let show = Preset::Club.show();
        let mut d = Deck::new(show.clone());
        // Break bas pendant 8 temps, puis le volume remonte pendant 8 temps, puis le drop.
        let song = |b: f64| {
            if b < 48.0 || b >= 64.0 {
                (true, 0.5)
            } else if b < 56.0 {
                (false, 0.08)
            } else {
                (false, 0.08 + 0.4 * ((b - 56.0) / 8.0) as f32)
            }
        };
        d.play(70.0, song);
        let build = d.first(50.0, Moment::Build).expect("montée non reconnue");
        assert!((56.0..62.0).contains(&build), "montée reconnue au temps {build}");
        let c = d.at(63.5);
        assert_eq!(c.moment, Moment::Build);
        assert!(show.build.kinds.contains(&c.kind) && c.sparkle > 0.1 && c.brightness > d.at(55.0).brightness, "{c:?}");
        assert_eq!(d.at(64.2).moment, Moment::Drop);
    }

    #[test]
    fn tapped_tempo_plays_in_bars_and_obeys_the_buttons() {
        let show = Show { bars: 2, ..Preset::Tunnel.show() };
        let mut p = Player::default();
        let mut log: Vec<(f64, Cue)> = Vec::new();
        let run = |p: &mut Player, from: u64, to: u64, log: &mut Vec<(f64, Cue)>| {
            for f in from..to {
                let now = f as f64 / 100.0;
                let beat = now * 2.0;
                let h = Heard { now, beat, period: 0.5, listening: false, kick_env: (-beat.fract() * 3.5).exp() as f32, ..Heard::default() };
                log.push((beat, p.step(Program::Show(&show), h)));
            }
        };
        // Sans son écouté : plein régime, un effet toutes les 2 mesures, pile sur la mesure.
        run(&mut p, 0, 2000, &mut log);
        assert!(log.iter().all(|(_, c)| c.on && c.moment == Moment::Groove && show.groove.kinds.contains(&c.kind)));
        let changes: Vec<f64> = log.windows(2).filter(|w| w[0].1.kind != w[1].1.kind).map(|w| w[1].0).collect();
        assert_eq!(changes.len(), 4, "{changes:?}");
        assert!(changes.iter().all(|b| (b / 8.0 - (b / 8.0).round()).abs() < 0.01), "{changes:?}");
        // Jamais deux fois le même effet de suite, et un fondu d'un temps entre deux.
        assert!(log.iter().any(|(_, c)| c.mix > 0.2 && c.mix < 0.8));
        // Boutons : calme tenu, puis drop (éclair, 8 mesures), puis retour au plein régime.
        p.request(Some(Moment::Calm));
        run(&mut p, 2000, 3000, &mut log);
        let c = log.last().unwrap().1;
        assert!(c.moment == Moment::Calm && show.calm.kinds.contains(&c.kind) && c.brightness < 0.5, "{c:?}");
        assert_eq!(p.held(), Some(Moment::Calm));
        p.request(Some(Moment::Drop));
        run(&mut p, 3000, 3001, &mut log);
        let c = log.last().unwrap().1;
        assert!(c.moment == Moment::Drop && c.flash > 0.9 && show.drop.kinds.contains(&c.kind), "{c:?}");
        assert_eq!(p.held(), None);
        run(&mut p, 3001, 3001 + 1700, &mut log);
        assert_eq!(log.last().unwrap().1.moment, Moment::Groove);
    }

    #[test]
    fn random_program_changes_on_bars_without_harsh_effects() {
        let mut p = Player::default();
        let mut seen: Vec<K> = Vec::new();
        let mut changes = Vec::new();
        let mut last = None;
        for f in 0..60_000u64 {
            let now = f as f64 / 50.0;
            let beat = now * 2.0;
            let c = p.step(Program::Random { bars: 4, fade: 1.0 }, Heard { now, beat, period: 0.5, ..Heard::default() });
            assert!(c.on && !c.kind.harsh() && c.brightness > 0.99 && c.flash == 0.0 && c.sparkle == 0.0);
            if last.is_some_and(|k| k != c.kind) {
                changes.push(beat);
            }
            last = Some(c.kind);
            if !seen.contains(&c.kind) {
                seen.push(c.kind);
            }
        }
        assert!(changes.len() >= 140, "{} changements", changes.len());
        assert!(changes.iter().all(|b| (b / 16.0 - (b / 16.0).round()).abs() < 0.01));
        assert!(seen.len() > 40, "{} effets vus", seen.len());
        // Arrêt : plus de consigne.
        assert!(!p.step(Program::Off, Heard::default()).on);
    }

    /// Le tempo annoncé (120) n'est pas tout à fait celui du morceau (126), et la grosse caisse
    /// joue de temps en temps en avance : l'horloge du lecteur se recale à chaque coup, mais les
    /// effets, eux, ne doivent ni sauter ni reculer.
    #[test]
    fn effects_never_hiccup_on_the_kicks() {
        let show = Preset::Club.show();
        let mut p = Player::default();
        let beat = 60.0 / 126.0;
        let (mut next_kick, mut kicks) = (4.0, 0u32);
        let mut last: Option<(Cue, f64)> = None;
        let (mut slowest, mut fastest) = (f64::MAX, f64::MIN);
        let mut start = 0.0;
        for f in 0..7000u64 {
            let now = f as f64 / 100.0;
            let kick = now >= next_kick;
            if kick {
                kicks += 1;
                // Un coup sur huit arrive un quart de temps trop tôt, le suivant rattrape.
                next_kick += beat
                    * match kicks % 8 {
                        7 => 0.75,
                        0 => 1.25,
                        _ => 1.0,
                    };
            }
            let h = Heard { now, beat: 0.0, period: 0.5, kick, hits: 0, loud: 0.5, listening: true, kick_env: 0.0 };
            let c = p.step(Program::Show(&show), h);
            let out = p.beats();
            if f == 1000 {
                start = out;
            }
            if let Some((before, out_before)) = last {
                // L'horloge donnée aux effets hors scénario : toujours en avant, à allure presque égale.
                let step = out - out_before;
                assert!((0.0149..0.0262).contains(&step), "image {f} : l'horloge avance de {step}");
                // Celle de l'effet en cours (hors changement d'effet ou de moment).
                if before.kind == c.kind && before.moment == c.moment && f > 500 {
                    let step = f64::from(c.t - before.t);
                    slowest = slowest.min(step);
                    fastest = fastest.max(step);
                }
            }
            last = Some((c, out));
        }
        assert!(slowest > 0.014 && fastest < 0.027, "pas de l'effet par image : de {slowest} à {fastest}");
        // Et elle suit bien le morceau (126 temps par minute), pas le tempo annoncé.
        let played = p.beats() - start;
        assert!((played - 126.0).abs() < 2.0, "{played} temps en une minute");
    }

    #[test]
    fn a_long_drop_plays_with_the_light() {
        let show = Preset::Club.show();
        let song = |b: f64| if b < 8.0 { (false, 0.0) } else { (true, 0.5) };
        let mut d = Deck::new(show.clone());
        d.play(70.0, song);
        let drop = d.first(0.0, Moment::Drop).expect("drop non reconnu");
        // Première mesure : le coup garde toute sa force, lumière à plat.
        assert!(d.log.iter().filter(|(b, _)| (drop..drop + 3.9).contains(b)).all(|(_, c)| c.dim.kind == DimKind::None));
        // Ensuite un jeu par mesure, jamais deux fois le même, et une fin de phrase toutes les quatre.
        let kinds: Vec<DimKind> = (1..8).map(|bar| d.at(drop + f64::from(bar) * 4.0 + 2.0).dim.kind).collect();
        assert!(kinds.iter().all(|k| *k != DimKind::None), "{kinds:?}");
        assert!(kinds.windows(2).all(|w| w[0] != w[1]), "{kinds:?}");
        assert!(matches!(kinds[2], DimKind::Stutter | DimKind::Swell) && matches!(kinds[6], DimKind::Stutter | DimKind::Swell), "{kinds:?}");
        // La lumière descend vraiment, et remonte à fond.
        let levels: Vec<f32> = d.log.iter().filter(|(b, _)| (drop + 4.0..drop + 31.0).contains(b)).map(|(_, c)| c.dim.at(0.3, false)).collect();
        let (low, high) = levels.iter().fold((1.0f32, 0.0f32), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        assert!(low < 0.5 && low >= 0.39 && high > 0.97, "de {low} à {high}");
        // Plein régime : plus léger, un jeu pour deux mesures.
        let g = d.at(drop + 45.0);
        assert_eq!(g.moment, Moment::Groove);
        assert!((g.dim.depth - 0.24).abs() < 0.01 && g.dim.kind != DimKind::None, "{:?}", g.dim);
        // Réglé à zéro : lumière à plat tout du long.
        let mut flat = Deck::new(Show { dim: 0.0, ..show });
        flat.play(70.0, song);
        assert!(flat.log.iter().all(|(_, c)| c.dim.at(0.3, false) == 1.0));
    }

    #[test]
    fn dimmer_shapes() {
        let at = |kind, beat: f32, pos: f32, odd| Dimmer { kind, depth: 1.0, beat, flip: false }.at(pos, odd);
        // Pompe : à fond sur le temps, presque éteint juste avant le suivant.
        assert!(at(DimKind::Pump, 2.0, 0.5, false) > 0.99 && at(DimKind::Pump, 2.95, 0.5, false) < 0.06);
        // Un temps sur deux.
        assert!(at(DimKind::Half, 1.0, 0.5, false) < 0.3 && at(DimKind::Half, 2.0, 0.5, false) > 0.99);
        // Poursuite : la lumière est là où passe la tête, pas à l'autre bout.
        assert!(at(DimKind::Chase, 0.2, 0.2, false) > 0.99 && at(DimKind::Chase, 0.2, 0.7, false) < 0.01);
        // Alternance : les groupes pairs sur les temps pairs, les impairs sur les autres.
        assert!(at(DimKind::Split, 0.05, 0.0, false) > 0.8 && at(DimKind::Split, 0.05, 0.0, true) < 0.01);
        assert!(at(DimKind::Split, 1.05, 0.0, true) > 0.8 && at(DimKind::Split, 1.05, 0.0, false) < 0.01);
        // Montée sur la mesure, roulement sur le dernier temps.
        assert!(at(DimKind::Swell, 0.2, 0.0, false) < 0.05 && at(DimKind::Swell, 3.9, 0.0, false) > 0.9);
        assert!(at(DimKind::Stutter, 3.1, 0.0, false) > 0.99 && at(DimKind::Stutter, 3.3, 0.0, false) < 0.01 && at(DimKind::Stutter, 3.6, 0.0, false) > 0.99);
        // Profondeur : à moitié, les creux s'arrêtent à mi-hauteur ; à zéro, rien ne bouge.
        let half = Dimmer { kind: DimKind::Split, depth: 0.5, beat: 0.5, flip: false };
        assert!((half.at(0.0, true) - 0.5).abs() < 1e-6);
        assert_eq!(Dimmer { depth: 0.0, ..half }.at(0.0, true), 1.0);
    }

    #[test]
    fn presets_are_complete_and_recognised() {
        for preset in Preset::ALL {
            let s = preset.show();
            assert!(s.on && s.bars >= 1 && s.drop_bars >= 1);
            for m in Moment::ALL {
                let ph = s.phase(m);
                assert!(ph.kinds.len() >= 3, "{} / {}", preset.name(), m.name());
                assert!((0.2..=1.0).contains(&ph.brightness) && ph.pace() == ph.speed);
                let mut k = ph.kinds.clone();
                k.sort_by_key(|k| k.name());
                k.dedup();
                assert_eq!(k.len(), ph.kinds.len(), "doublon dans {} / {}", preset.name(), m.name());
            }
            // Le calme est plus sombre que le plein régime, lui-même pas plus vif que le drop.
            assert!(s.calm.brightness < s.groove.brightness && s.groove.brightness <= s.drop.brightness, "{}", preset.name());
            assert_eq!(s.preset(), Some(preset));
            assert_eq!(s.harsh(), preset == Preset::Rave, "{}", preset.name());
            // Relu tel quel depuis une session, et un scénario retouché n'est plus « proposé ».
            let text = ron::to_string(&s).unwrap();
            assert_eq!(ron::from_str::<Show>(&text).unwrap(), s, "{text}");
            let mut edited = s.clone();
            edited.drop.kinds.pop();
            assert_eq!(edited.preset(), None);
            assert_eq!(Show { dim: 0.33, ..s.clone() }.preset(), None);
        }
        // Le scénario tunnel ne joue que des effets tunnel.
        let t = Preset::Tunnel.show();
        assert!(Moment::ALL.into_iter().all(|m| t.phase(m).kinds.iter().all(|k| k.tunnel())));
        // Fichier partiel (champs manquants) : le reste prend les valeurs par défaut.
        let s: Show = ron::from_str("(on:true,bars:4,drop:(kinds:[Strobe],brightness:0.9))").unwrap();
        assert!(s.on && s.bars == 4 && s.drop.kinds == [K::Strobe] && s.drop.speed == 1.0 && s.calm == Preset::Club.show().calm);
    }
}

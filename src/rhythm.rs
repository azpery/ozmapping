//! Rythme : écoute d'une entrée audio (micro, carte son…) ou tempo tapé à la main,
//! et réaction des calques sur les temps.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};

use crate::effects::Effects;

// ------------------------------------------------------------------ analyse audio

/// Mesures du son, normalisées (0–1) par un gain automatique.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    /// Volume global.
    pub level: f32,
    /// Graves (≲ 150 Hz) : grosse caisse, basse.
    pub bass: f32,
    /// Aigus (≳ 2 kHz) : charleston, cymbales.
    pub high: f32,
    /// Nombre de temps détectés depuis l'ouverture (une hausse = un nouveau temps).
    pub beats: u64,
    /// Médiums (≈ 250 Hz – 2 kHz) : caisse claire, voix, synthés.
    pub mid: f32,
    /// Attaques comptées dans chaque bande, quelle que soit la bande des temps : coups de
    /// grosse caisse, attaques des médiums, attaques des aigus.
    pub hits: [u64; 3],
    /// Niveau de chaque bande de l'égaliseur (grosse caisse, médiums, aigus).
    pub band_levels: [f32; 3],
    /// Cadence de la grosse caisse, en secondes entre deux coups (0 : pas encore connue).
    pub kick_period: f32,
    /// Volume réel, sans le gain automatique (0-1, pleine échelle) : lui seul dit qu'un passage
    /// est plus calme que le reste du morceau, le gain automatique rattrapant tout en quelques
    /// secondes.
    pub raw: f32,
}

// ------------------------------------------------------------------ égaliseur

/// Réglage d'une bande de l'égaliseur : ce qu'écoute la réaction de cette bande.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BandEq {
    /// Fréquences basse et haute de la bande, en hertz.
    pub lo: f32,
    pub hi: f32,
    /// Sensibilité (0..1) : plus haut, des attaques plus faibles comptent.
    pub sens: f32,
}

impl Default for BandEq {
    fn default() -> Self {
        Self { lo: 40.0, hi: 120.0, sens: 0.5 }
    }
}

impl BandEq {
    /// Facteur des seuils de détection : 1 à la sensibilité d'origine, 2 au minimum, ½ au maximum.
    fn factor(&self) -> f32 {
        2f32.powf(1.0 - 2.0 * self.sens.clamp(0.0, 1.0))
    }
}

/// Égaliseur du rythme : les trois bandes (grosse caisse, médiums, aigus), réglables à la main.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Eq {
    pub bands: [BandEq; 3],
    /// La grosse caisse ne réagit qu'au tempo : une fois sa cadence prise, seuls les coups qui
    /// tombent dessus comptent.
    pub kick_lock: bool,
    /// Tempo le plus rapide que la grosse caisse puisse donner : deux coups plus rapprochés
    /// ne comptent que pour un.
    pub max_bpm: f32,
}

impl Eq {
    /// Écart le plus court entre deux coups de grosse caisse, en secondes.
    pub fn min_gap(&self) -> f32 {
        60.0 / self.max_bpm.clamp(60.0, 400.0)
    }
}

impl Default for Eq {
    fn default() -> Self {
        Self {
            bands: [BandEq { lo: 40.0, hi: 120.0, sens: 0.5 }, BandEq { lo: 250.0, hi: 2000.0, sens: 0.5 }, BandEq { lo: 4000.0, hi: 16000.0, sens: 0.5 }],
            kick_lock: true,
            max_bpm: 200.0,
        }
    }
}

/// Fréquences extrêmes de l'égaliseur.
pub const EQ_RANGE: (f32, f32) = (25.0, 18_000.0);

/// Filtre du second ordre (formules de R. Bristow-Johnson).
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn new(sample_rate: f32, hz: f32, highpass: bool) -> Self {
        let w = std::f32::consts::TAU * hz.clamp(10.0, sample_rate * 0.45) / sample_rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b = if highpass { [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0] } else { [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0] };
        Self { b: b.map(|v| v / a0), a: [-2.0 * cos / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Passe-bande d'une bande de l'égaliseur : coupe-bas, puis coupe-haut raide (24 dB/octave)
/// pour que ce qui est au-dessus de la bande ne déborde pas dedans.
#[derive(Clone, Copy, Default)]
struct BandFilter {
    stages: [Biquad; 3],
}

impl BandFilter {
    fn new(sample_rate: f32, lo: f32, hi: f32) -> Self {
        Self { stages: [Biquad::new(sample_rate, lo, true), Biquad::new(sample_rate, hi, false), Biquad::new(sample_rate, hi, false)] }
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        self.stages.iter_mut().fold(x, |v, s| s.run(v))
    }
}

/// Spectre du son pour l'affichage : `bars` barres de `lo` à `hi` hertz (échelle logarithmique),
/// chacune de 0 (silence) à 1 (plein niveau).
pub fn spectrum(samples: &[f32], sample_rate: f32, bars: usize, lo: f32, hi: f32) -> Vec<f32> {
    let n = samples.len().next_power_of_two() / if samples.len().is_power_of_two() { 1 } else { 2 };
    if n < 64 || bars == 0 {
        return vec![0.0; bars];
    }
    let samples = &samples[samples.len() - n..];
    // Transformée de Fourier rapide (base 2, sur place), fenêtre de Hann.
    let mut re: Vec<f32> = samples.iter().enumerate().map(|(i, x)| x * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())).collect();
    let mut im = vec![0.0f32; n];
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            re.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let step = -std::f32::consts::TAU / len as f32;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (step * k as f32).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - tr, im[a] - ti);
                re[a] += tr;
                im[a] += ti;
            }
        }
        len *= 2;
    }
    let bin_hz = sample_rate / n as f32;
    let mag = |k: usize| re[k].hypot(im[k]) / (n as f32 / 4.0);
    (0..bars)
        .map(|b| {
            let f0 = lo * (hi / lo).powf(b as f32 / bars as f32);
            let f1 = lo * (hi / lo).powf((b + 1) as f32 / bars as f32);
            let (k0, k1) = ((f0 / bin_hz).round() as usize, (f1 / bin_hz).round() as usize);
            let k0 = k0.clamp(1, n / 2 - 1);
            let m = (k0..=k1.clamp(k0, n / 2 - 1)).map(mag).fold(0.0f32, f32::max);
            // Décibels, relevés de 3 dB par octave (la musique a moins d'énergie dans l'aigu).
            let db = 20.0 * m.max(1e-6).log10() + 3.0 * (f0 / 1000.0).log2();
            ((db + 66.0) / 60.0).clamp(0.0, 1.0)
        })
        .collect()
}

/// Bande de fréquences qui donne les temps et l'intensité.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Band {
    /// Graves : grosse caisse et basse. Le plus net et le plus réactif sur de la musique rythmée.
    #[default]
    Bass,
    /// Tout le spectre.
    Full,
    /// Aigus : charleston, cymbales, voix sifflantes.
    High,
    /// Médiums : caisse claire, voix, synthés.
    Mid,
}

impl Band {
    pub const ALL: [Band; 4] = [Band::Bass, Band::Full, Band::Mid, Band::High];

    pub fn label(self) -> &'static str {
        match self {
            Band::Bass => "Basses",
            Band::Full => "Tout",
            Band::High => "Aigus",
            Band::Mid => "Médiums",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Band::Bass => "Réagit à la grosse caisse et à la basse : le plus rapide et le plus franc",
            Band::Full => "Réagit à tout le son",
            Band::High => "Réagit aux charlestons, cymbales et sons aigus (temps plus serrés)",
            Band::Mid => "Réagit à la caisse claire, aux voix et aux synthés",
        }
    }

    /// Indice dans les mesures de l'analyseur (tout, graves, aigus, médiums).
    fn index(self) -> usize {
        match self {
            Band::Full => 0,
            Band::Bass => 1,
            Band::High => 2,
            Band::Mid => 3,
        }
    }

    /// Écart minimal entre deux temps détectés.
    fn refractory(self) -> f32 {
        match self {
            Band::Bass => 0.2,
            Band::Full => 0.15,
            Band::High => 0.09,
            Band::Mid => 0.12,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Band::Full,
            2 => Band::High,
            3 => Band::Mid,
            _ => Band::Bass,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Band::Bass => 0,
            Band::Full => 1,
            Band::High => 2,
            Band::Mid => 3,
        }
    }
}

/// Détection de la grosse caisse dans les graves. Deux traits la distinguent d'une ligne de
/// basse : son attaque est sèche (le niveau bondit en quelques millisecondes) et elle revient
/// en rythme. On mesure donc le bond de l'enveloppe des graves sur 20 ms, puis on suit la
/// cadence des coups francs : une fois prise, seuls les coups qui tombent sur cette cadence
/// comptent (la grosse caisse ne réagit qu'au tempo), le reste des graves est ignoré.
struct KickDetector {
    /// Enveloppe des graves (suit les crêtes, retombe en ~40 ms) et ses valeurs récentes.
    env: f32,
    /// Enveloppe du son entier : un coup de grosse caisse pèse dans l'ensemble, pas le reste
    /// d'un autre son qui déborde dans la bande.
    full: f32,
    release: f32,
    past: [f32; 4],
    at: usize,
    /// Plus forte enveloppe et plus fort bond récents (décroissent lentement).
    loudest: f32,
    sharpest: f32,
    /// Temps depuis le dernier coup compté, et depuis le dernier coup qui tient la cadence.
    since: f32,
    since_anchor: f32,
    /// Derniers écarts entre coups francs : leur médiane est la cadence.
    gaps: [f32; 8],
    n_gaps: usize,
    /// Coups francs de suite tombés hors cadence (le tempo a changé), et temps depuis le dernier.
    strays: u32,
    since_stray: f32,
}

impl KickDetector {
    fn new(sample_rate: f32) -> Self {
        Self {
            env: 0.0,
            full: 0.0,
            release: (-1.0 / (0.04 * sample_rate)).exp(),
            past: [0.0; 4],
            at: 0,
            loudest: 0.0,
            sharpest: 0.0,
            since: 1.0,
            since_anchor: 1.0,
            gaps: [0.0; 8],
            n_gaps: 0,
            strays: 0,
            since_stray: 1.0,
        }
    }

    #[inline]
    fn push(&mut self, low: f32, all: f32) {
        self.env = low.abs().max(self.env * self.release);
        self.full = all.abs().max(self.full * self.release);
    }

    /// Cadence des coups (secondes), une fois assez de coups francs entendus.
    fn period(&self) -> Option<f32> {
        let n = self.n_gaps.min(self.gaps.len());
        if n < 3 {
            return None;
        }
        let mut sorted = self.gaps;
        sorted[..n].sort_by(f32::total_cmp);
        Some(sorted[n / 2])
    }

    /// Une tranche de `dt` secondes vient de finir : vrai si un coup de grosse caisse y tombe.
    /// `factor` : facteur des seuils (sensibilité) ; `lock` : tenir compte de la cadence ;
    /// `min_gap` : écart le plus court entre deux coups (tempo maximum).
    fn frame(&mut self, dt: f32, factor: f32, lock: bool, min_gap: f32) -> bool {
        const FLOOR: f32 = 0.012;
        let e = self.env;
        let rise = (e - self.past[self.at]).max(0.0);
        self.past[self.at] = e;
        self.at = (self.at + 1) % self.past.len();
        self.since += dt;
        self.since_anchor += dt;
        self.since_stray += dt;
        let slow = (-dt / 6.0).exp();
        self.loudest = e.max(self.loudest * slow).max(FLOOR);
        self.sharpest = rise.max(self.sharpest * slow).max(FLOOR * 0.5);
        // Franchise du coup, relative aux plus francs entendus récemment.
        let sharp = rise / self.sharpest;
        let period = self.period().filter(|_| lock);
        // Plus de coup depuis longtemps : la cadence est oubliée.
        if self.n_gaps > 0 && self.since_anchor > period.map_or(3.0, |p| (p * 6.0).max(3.0)) {
            self.n_gaps = 0;
            self.strays = 0;
        }
        // Écart à la cadence, en fraction de temps.
        let off = period.map(|p| {
            let beats = self.since_anchor / p;
            (beats - beats.round()).abs()
        });
        // Une fois la cadence prise, seuls les coups qui tombent dessus comptent : la grosse
        // caisse ne réagit qu'au tempo. Tout ce qui frappe ailleurs dans les graves (ligne de
        // basse, contretemps, roulement) est ignoré.
        let expected = off.is_some_and(|d| d < 0.1);
        let loud = e >= self.loudest * (0.35 * factor).min(0.9) && e >= FLOOR && e >= self.full * 0.35;
        if let Some(p) = period
            && !expected
        {
            // Des coups francs qui s'enchaînent hors cadence : le tempo a changé, on le réapprend.
            if loud && sharp >= (0.8 * factor).min(0.97) && self.since_stray >= min_gap * 0.92 && self.since_anchor < p * 0.9 {
                self.since_stray = 0.0;
                self.strays += 1;
                if self.strays >= 4 {
                    self.n_gaps = 0;
                    self.strays = 0;
                }
            }
            return false;
        }
        let need = (if expected { 0.4 } else { 0.65 } * factor).min(0.97);
        if sharp < need || !loud || self.since < min_gap * 0.92 {
            return false;
        }
        self.since = 0.0;
        // Les coups francs (cadence pas encore prise) et les coups attendus tiennent la cadence.
        let strong = sharp > 0.7;
        if strong || expected {
            let gap = self.since_anchor;
            match period {
                Some(p) if (0.8 * p..=1.25 * p).contains(&gap) => {
                    self.gaps[self.n_gaps % self.gaps.len()] = gap;
                    self.n_gaps += 1;
                    self.strays = 0;
                }
                None if strong && (min_gap * 0.92..=1.5).contains(&gap) => {
                    self.gaps[self.n_gaps % self.gaps.len()] = gap;
                    self.n_gaps += 1;
                }
                _ => {}
            }
            self.since_anchor = 0.0;
        }
        true
    }
}

/// Analyse échantillon par échantillon : filtres simples (passe-bas / passe-haut), énergie par
/// tranche de 5 ms et détection des attaques dans la bande choisie.
pub struct Analyzer {
    hop: usize,
    dt: f32,
    a_bass: f32,
    a_mid: f32,
    lp_bass: f32,
    lp_bass2: f32,
    lp_mid: f32,
    a_low: f32,
    lp_low: f32,
    n: usize,
    /// Énergie de la tranche en cours : tout, graves, aigus, médiums.
    sum: [f32; 4],
    /// Plus fortes valeurs récentes (gain automatique), décroissent lentement.
    peak: [f32; 4],
    band_avg: f32,
    since_beat: f32,
    /// Attaques par bande (grosse caisse, médiums, aigus) : moyenne récente et temps écoulé
    /// depuis la dernière.
    hit_avg: [f32; 3],
    since_hit: [f32; 3],
    kick: KickDetector,
    sample_rate: f32,
    /// Égaliseur : réglages, filtres des trois bandes, énergie de la tranche et maximum récent.
    eq: Eq,
    filters: [BandFilter; 3],
    band_sum: [f32; 3],
    band_peak: [f32; 3],
    pub band: Band,
    pub out: Levels,
}

impl Analyzer {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        let one_pole = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / sr).exp();
        let hop = (sr / 200.0) as usize;
        Self {
            hop,
            dt: hop as f32 / sr,
            a_bass: one_pole(150.0),
            a_mid: one_pole(2000.0),
            lp_bass: 0.0,
            lp_bass2: 0.0,
            lp_mid: 0.0,
            a_low: one_pole(250.0),
            lp_low: 0.0,
            n: 0,
            sum: [0.0; 4],
            peak: [0.0; 4],
            band_avg: 0.0,
            since_beat: 1.0,
            hit_avg: [0.0; 3],
            since_hit: [1.0; 3],
            kick: KickDetector::new(sr),
            sample_rate: sr,
            eq: Eq::default(),
            filters: Eq::default().bands.map(|b| BandFilter::new(sr, b.lo, b.hi)),
            band_sum: [0.0; 3],
            band_peak: [0.0; 3],
            band: Band::Bass,
            out: Levels::default(),
        }
    }

    /// Applique les réglages de l'égaliseur (les filtres ne sont refaits que s'ils changent).
    pub fn set_eq(&mut self, eq: &Eq) {
        if *eq == self.eq {
            return;
        }
        for k in 0..3 {
            let (old, new) = (self.eq.bands[k], eq.bands[k]);
            if old.lo != new.lo || old.hi != new.hi {
                self.filters[k] = BandFilter::new(self.sample_rate, new.lo, new.hi.max(new.lo * 1.1));
            }
        }
        self.eq = *eq;
    }

    pub fn push(&mut self, x: f32) {
        // Deux passe-bas en cascade : graves mieux isolés des voix et caisses claires.
        self.lp_bass += self.a_bass * (x - self.lp_bass);
        self.lp_bass2 += self.a_bass * (self.lp_bass - self.lp_bass2);
        self.lp_mid += self.a_mid * (x - self.lp_mid);
        for k in 0..3 {
            let y = self.filters[k].run(x);
            self.band_sum[k] += y * y;
            if k == 0 {
                self.kick.push(y, x);
            }
        }
        self.lp_low += self.a_low * (x - self.lp_low);
        let high = x - self.lp_mid;
        let mid = self.lp_mid - self.lp_low;
        self.sum[0] += x * x;
        self.sum[1] += self.lp_bass2 * self.lp_bass2;
        self.sum[2] += high * high;
        self.sum[3] += mid * mid;
        self.n += 1;
        if self.n >= self.hop {
            self.frame();
        }
    }

    fn frame(&mut self) {
        let dt = self.dt;
        let rms = self.sum.map(|s| (s / self.n as f32).sqrt());
        self.sum = [0.0; 4];
        self.n = 0;

        // Gain automatique : relatif au maximum des dernières secondes, avec un plancher pour
        // ne pas amplifier le bruit de fond d'une pièce silencieuse.
        const FLOOR: [f32; 4] = [0.02, 0.01, 0.004, 0.008];
        let decay = (-dt / 6.0).exp();
        let mut norm = [0.0; 4];
        for k in 0..4 {
            self.peak[k] = rms[k].max(self.peak[k] * decay).max(FLOOR[k]);
            norm[k] = (rms[k] / self.peak[k]).clamp(0.0, 1.0);
        }
        // Montée immédiate, retombée en ~150 ms : lisible à l'image.
        let release = (-dt / 0.15).exp();
        let smooth = |old: f32, new: f32| new.max(old * release);
        self.out.level = smooth(self.out.level, norm[0]);
        self.out.raw = smooth(self.out.raw, rms[0].min(1.0));
        self.out.bass = smooth(self.out.bass, norm[1]);
        self.out.high = smooth(self.out.high, norm[2]);
        self.out.mid = smooth(self.out.mid, norm[3]);

        // Bandes de l'égaliseur : niveau de chacune, relatif à son maximum récent.
        const BAND_FLOOR: [f32; 3] = [0.008, 0.006, 0.003];
        let n = (dt * self.sample_rate).max(1.0);
        let band_rms = self.band_sum.map(|s| (s / n).sqrt());
        self.band_sum = [0.0; 3];
        let mut band_norm = [0.0; 3];
        for k in 0..3 {
            self.band_peak[k] = band_rms[k].max(self.band_peak[k] * decay).max(BAND_FLOOR[k]);
            band_norm[k] = (band_rms[k] / self.band_peak[k]).clamp(0.0, 1.0);
            self.out.band_levels[k] = smooth(self.out.band_levels[k], band_norm[k]);
        }
        // Grosse caisse : attaque sèche et en rythme (voir `KickDetector`).
        if self.kick.frame(dt, self.eq.bands[0].factor(), self.eq.kick_lock, self.eq.min_gap()) {
            self.out.hits[0] += 1;
        }
        self.out.kick_period = self.kick.period().unwrap_or(0.0);
        // Attaques des médiums et des aigus : la bande dépasse nettement sa moyenne récente.
        const HITS: [(usize, f32, f32, f32); 2] = [(1, 1.5, 0.3, 0.12), (2, 1.4, 0.25, 0.09)];
        for (slot, rise, loud, gap) in HITS {
            let e = band_rms[slot];
            let f = self.eq.bands[slot].factor();
            let (rise, loud) = (1.0 + (rise - 1.0) * f, (loud * f).min(0.9));
            self.since_hit[slot] += dt;
            if e > self.hit_avg[slot] * rise && band_norm[slot] > loud && e > BAND_FLOOR[slot] * 0.8 && self.since_hit[slot] > gap {
                self.out.hits[slot] += 1;
                self.since_hit[slot] = 0.0;
            }
            self.hit_avg[slot] += (e - self.hit_avg[slot]) * (dt / 0.4).min(1.0);
        }

        // Temps : la bande choisie dépasse nettement sa moyenne récente.
        self.since_beat += dt;
        let k = self.band.index();
        let e = rms[k];
        if e > self.band_avg * 1.4 && e > FLOOR[k] * 0.8 && self.since_beat > self.band.refractory() {
            self.out.beats += 1;
            self.since_beat = 0.0;
        }
        self.band_avg += (e - self.band_avg) * (dt / 0.4).min(1.0);
    }
}

/// Entrée audio ouverte (le flux s'arrête quand elle est détruite).
pub struct AudioInput {
    _stream: cpal::Stream,
    levels: Arc<Mutex<Levels>>,
    error: Arc<Mutex<Option<String>>>,
    band: Arc<AtomicU8>,
    pub device: String,
    /// Derniers échantillons (mono), pour dessiner le son (laser : oscilloscope, spectre).
    wave: Arc<Mutex<Vec<f32>>>,
    eq: Arc<Mutex<Eq>>,
    pub sample_rate: f32,
}

/// Échantillons gardés pour dessiner le son.
pub const WAVE_LEN: usize = 1024;
/// Échantillons gardés pour le spectre de l'égaliseur (plus long : les graves y sont lisibles).
const SPECTRUM_LEN: usize = 4096;

/// Noms des entrées audio disponibles (micros, cartes son, entrées virtuelles…).
pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else { return Vec::new() };
    let mut names: Vec<String> = devices.filter_map(|d| d.description().ok()).map(|d| d.name().to_owned()).collect();
    names.dedup();
    names
}

/// Noms des sorties audio (haut-parleurs, casque, carte son…) dont on peut écouter le son.
pub fn output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else { return Vec::new() };
    let mut names: Vec<String> = devices.filter_map(|d| d.description().ok()).map(|d| d.name().to_owned()).collect();
    names.dedup();
    names
}

impl AudioInput {
    /// Ouvre l'entrée nommée (ou celle par défaut).
    pub fn open(name: Option<&str>, band: Band) -> Result<Self> {
        let host = cpal::default_host();
        let device = match name {
            Some(name) => host
                .input_devices()?
                .find(|d| d.description().is_ok_and(|desc| desc.name() == name))
                .ok_or_else(|| anyhow!("entrée audio « {name} » introuvable"))?,
            None => host.default_input_device().context("aucune entrée audio")?,
        };
        let config = device.default_input_config().context("format de l'entrée audio")?;
        Self::listen(device, config, band)
    }

    /// Écoute le son que l'ordinateur joue sur la sortie nommée (ou celle par défaut) : la
    /// musique du lecteur ou du logiciel de mix, sans câble ni entrée virtuelle.
    /// (macOS 14.2 et plus, avec l'autorisation « Enregistrement audio du système » ; Windows.)
    pub fn open_output(name: Option<&str>, band: Band) -> Result<Self> {
        let host = cpal::default_host();
        let device = match name {
            Some(name) => host
                .output_devices()?
                .find(|d| d.description().is_ok_and(|desc| desc.name() == name))
                .ok_or_else(|| anyhow!("sortie audio « {name} » introuvable"))?,
            None => host.default_output_device().context("aucune sortie audio")?,
        };
        let config = device.default_output_config().context("format de la sortie audio")?;
        Self::listen(device, config, band).context("écoute du son de l'ordinateur (macOS 14.2 ou plus, ou Windows ; autorisation à donner dans Réglages Système › Confidentialité › Enregistrement audio du système)")
    }

    fn listen(device: cpal::Device, config: cpal::SupportedStreamConfig, band: Band) -> Result<Self> {
        let device_name = device.description().map(|d| d.name().to_owned()).unwrap_or_else(|_| "Entrée audio".into());
        let channels = config.channels().max(1) as usize;
        let mut analyzer = Analyzer::new(config.sample_rate() as f32);
        let levels = Arc::new(Mutex::new(Levels::default()));
        let error = Arc::new(Mutex::new(None));
        let band = Arc::new(AtomicU8::new(band.to_u8()));

        let shared = levels.clone();
        let band_in = band.clone();
        let wave = Arc::new(Mutex::new(vec![0.0f32; SPECTRUM_LEN]));
        let wave_in = wave.clone();
        let eq = Arc::new(Mutex::new(Eq::default()));
        let eq_in = eq.clone();
        let mut ring: std::collections::VecDeque<f32> = std::collections::VecDeque::from(vec![0.0; SPECTRUM_LEN]);
        let mut feed = move |mono: &mut dyn Iterator<Item = f32>| {
            analyzer.band = Band::from_u8(band_in.load(Ordering::Relaxed));
            if let Ok(eq) = eq_in.try_lock() {
                analyzer.set_eq(&eq);
            }
            for x in mono {
                analyzer.push(x);
                ring.pop_front();
                ring.push_back(x);
            }
            *shared.lock().unwrap() = analyzer.out;
            if let Ok(mut w) = wave_in.try_lock() {
                w.clear();
                w.extend(ring.iter().copied());
            }
        };
        let err = error.clone();
        let on_error = move |e: cpal::Error| *err.lock().unwrap() = Some(e.to_string());
        let mut stream_config: cpal::StreamConfig = config.clone().into();
        // Petit tampon (~5 ms) pour limiter la latence, si la carte son l'accepte.
        if let cpal::SupportedBufferSize::Range { min, max } = config.buffer_size() {
            stream_config.buffer_size = cpal::BufferSize::Fixed(256.clamp(*min, *max));
        }

        macro_rules! build {
            ($t:ty, $config:expr) => {
                device.build_input_stream::<$t, _, _>(
                    $config,
                    move |data: &[$t], _: &cpal::InputCallbackInfo| {
                        use cpal::Sample as _;
                        // Mixage mono : moyenne des canaux.
                        let mut mono = data.chunks(channels).map(|frame| {
                            frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32
                        });
                        feed(&mut mono);
                    },
                    on_error,
                    None,
                )
            };
        }
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => build!(f32, stream_config),
            cpal::SampleFormat::I16 => build!(i16, stream_config),
            cpal::SampleFormat::I32 => build!(i32, stream_config),
            cpal::SampleFormat::U16 => build!(u16, stream_config),
            cpal::SampleFormat::U8 => build!(u8, stream_config),
            cpal::SampleFormat::I8 => build!(i8, stream_config),
            cpal::SampleFormat::F64 => build!(f64, stream_config),
            f => return Err(anyhow!("format audio non pris en charge : {f}")),
        }
        .context("ouverture de l'entrée audio")?;
        stream.play().context("démarrage de l'entrée audio")?;
        let sample_rate = config.sample_rate() as f32;
        Ok(Self { _stream: stream, levels, error, band, device: device_name, wave, eq, sample_rate })
    }

    pub fn set_band(&self, band: Band) {
        self.band.store(band.to_u8(), Ordering::Relaxed);
    }

    pub fn levels(&self) -> Levels {
        *self.levels.lock().unwrap()
    }

    pub fn set_eq(&self, eq: Eq) {
        *self.eq.lock().unwrap() = eq;
    }

    /// Derniers échantillons et leur fréquence.
    pub fn wave(&self) -> (Vec<f32>, f32) {
        let all = self.wave.lock().unwrap();
        (all[all.len().saturating_sub(WAVE_LEN)..].to_vec(), self.sample_rate)
    }

    /// Échantillons du spectre de l'égaliseur (plus longs que `wave`) et leur fréquence.
    pub fn spectrum_samples(&self) -> (Vec<f32>, f32) {
        (self.wave.lock().unwrap().clone(), self.sample_rate)
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
}

// ------------------------------------------------------------------ tempo tapé

/// Tempo tapé à la main (bouton TAP) : la moyenne des derniers intervalles donne le BPM,
/// le dernier tap cale les temps.
#[derive(Clone, Debug, PartialEq)]
pub struct Tempo {
    pub bpm: f32,
    origin: f64,
    taps: Vec<f64>,
}

impl Default for Tempo {
    fn default() -> Self {
        Self { bpm: 120.0, origin: 0.0, taps: Vec::new() }
    }
}

impl Tempo {
    pub fn tap(&mut self, now: f64) {
        // Une pause de plus de 2 s recommence la mesure.
        if self.taps.last().is_some_and(|&t| now - t > 2.0) {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > 8 {
            self.taps.remove(0);
        }
        if self.taps.len() >= 2 {
            let span = self.taps[self.taps.len() - 1] - self.taps[0];
            let bpm = 60.0 * (self.taps.len() - 1) as f64 / span.max(1e-3);
            self.bpm = (bpm as f32).clamp(30.0, 300.0);
        }
        self.origin = now;
    }

    /// Change le BPM sans décaler le temps en cours.
    pub fn set_bpm(&mut self, bpm: f32, now: f64) {
        let beat = self.beat_at(now);
        self.bpm = bpm.clamp(30.0, 300.0);
        self.origin = now - beat * 60.0 / self.bpm as f64;
    }

    /// Position en temps (fractionnaire) à l'instant `now`.
    pub fn beat_at(&self, now: f64) -> f64 {
        (now - self.origin) * self.bpm as f64 / 60.0
    }
}

// ------------------------------------------------------------------ horloge commune

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    #[default]
    Off,
    /// Entrée audio (`None` : celle par défaut).
    Audio(Option<String>),
    /// Tempo tapé.
    Tempo,
    /// Manuel : chaque appui sur T donne un temps ; sans appui, plus rien ne bouge.
    Manual,
    /// Le son que joue l'ordinateur, sur la sortie nommée (`None` : celle par défaut).
    Output(Option<String>),
}

impl Source {
    /// La source est un son écouté (entrée audio ou son de l'ordinateur).
    pub fn is_sound(&self) -> bool {
        matches!(self, Source::Audio(_) | Source::Output(_))
    }
}

/// Rythme d'une bande du son (grosse caisse, médiums ou aigus) pour l'image en cours.
#[derive(Clone, Copy, Debug, Default)]
pub struct BandPulse {
    /// Une attaque de cette bande tombe sur cette image.
    pub beat: bool,
    /// Enveloppe de la dernière attaque : 1 à l'attaque, retombe vers 0.
    pub env: f32,
    /// Niveau continu de la bande.
    pub level: f32,
}

/// État du rythme pour l'image en cours.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pulse {
    /// Grosse caisse, médiums, aigus : chacun son rythme (réactions indépendantes des calques).
    pub bands: [BandPulse; 3],
    /// Un temps tombe sur cette image.
    pub beat: bool,
    /// Enveloppe du dernier temps : 1 au temps, retombe vers 0.
    pub env: f32,
    /// Intensité continue du son (le tempo tapé en donne une synthétique).
    pub level: f32,
    pub bass: f32,
    pub high: f32,
    /// Volume réel du son écouté, sans gain automatique (0 sans son écouté).
    pub raw: f32,
}

pub struct Rhythm {
    pub source: Source,
    pub band: Band,
    /// Égaliseur : bandes et sensibilités de la grosse caisse, des médiums et des aigus.
    pub eq: Eq,
    pub tempo: Tempo,
    pub input: Option<AudioInput>,
    pub error: Option<String>,
    seen_beats: i64,
    last_beat: f64,
    /// Attaques déjà vues de chaque bande, et instant de la dernière.
    seen_hits: Option<[u64; 3]>,
    last_hit: [f64; 3],
    /// Un tap demande un temps immédiat.
    forced_beat: bool,
    pub pulse: Pulse,
    /// Position continue dans les temps (un entier = un temps) : horloge des LFO calés sur le
    /// tempo. Suit le tempo tapé, ou la grosse caisse du son écouté (elle donne le tempo).
    pub beat_pos: f64,
    /// Cadence de la grosse caisse mesurée dans le son (secondes, 0 : inconnue).
    kick_period: f64,
    /// Instant de la dernière image, du dernier temps, et derniers écarts entre deux temps.
    last_update: Option<f64>,
    prev_beat: Option<f64>,
    intervals: Vec<f64>,
}

impl Default for Rhythm {
    fn default() -> Self {
        Self {
            source: Source::Off,
            band: Band::Bass,
            eq: Eq::default(),
            tempo: Tempo::default(),
            input: None,
            error: None,
            seen_beats: i64::MIN,
            last_beat: f64::MIN,
            seen_hits: None,
            last_hit: [f64::MIN; 3],
            forced_beat: false,
            pulse: Pulse::default(),
            beat_pos: 0.0,
            kick_period: 0.0,
            last_update: None,
            prev_beat: None,
            intervals: Vec::new(),
        }
    }
}

impl Rhythm {
    pub fn set_source(&mut self, source: Source) {
        self.input = None;
        self.error = None;
        let opened = match &source {
            Source::Audio(name) => Some(AudioInput::open(name.as_deref(), self.band)),
            Source::Output(name) => Some(AudioInput::open_output(name.as_deref(), self.band)),
            _ => None,
        };
        match opened {
            Some(Ok(input)) => {
                input.set_eq(self.eq);
                self.input = Some(input);
            }
            Some(Err(e)) => self.error = Some(format!("{e:#}")),
            None => {}
        }
        self.source = source;
        self.seen_beats = i64::MIN;
        self.seen_hits = None;
        self.prev_beat = None;
        self.intervals.clear();
        self.kick_period = 0.0;
    }

    pub fn set_eq(&mut self, eq: Eq) {
        self.eq = eq;
        if let Some(input) = &self.input {
            input.set_eq(eq);
        }
    }

    pub fn set_band(&mut self, band: Band) {
        self.band = band;
        if let Some(input) = &self.input {
            input.set_band(band);
        }
    }

    /// Tap : cale le tempo et donne un temps tout de suite (le tempo tapé devient la source
    /// si aucune n'est active).
    pub fn tap(&mut self, now: f64) {
        if self.source == Source::Off {
            self.set_source(Source::Tempo);
        }
        // En manuel, le tap ne cale aucun tempo : il donne juste un temps.
        if self.source != Source::Manual {
            self.tempo.tap(now);
        }
        self.forced_beat = true;
    }

    pub fn active(&self) -> bool {
        match self.source {
            Source::Off => false,
            Source::Audio(_) | Source::Output(_) => self.input.is_some(),
            Source::Tempo | Source::Manual => true,
        }
    }

    /// Avance d'une image : détecte les temps et met à jour `pulse`.
    pub fn update(&mut self, now: f64) -> Pulse {
        let mut pulse = Pulse::default();
        let beats = match self.source {
            Source::Off => None,
            Source::Audio(_) | Source::Output(_) => self.input.as_ref().map(|input| {
                if let Some(e) = input.error() {
                    self.error = Some(e);
                }
                let l = input.levels();
                (pulse.level, pulse.bass, pulse.high) = (l.level, l.bass, l.high);
                pulse.raw = l.raw;
                // Chaque bande a ses attaques, quelle que soit la bande des temps.
                let seen = self.seen_hits.unwrap_or(l.hits);
                for (k, level) in l.band_levels.into_iter().enumerate() {
                    pulse.bands[k].level = level;
                    if l.hits[k] > seen[k] {
                        pulse.bands[k].beat = true;
                        self.last_hit[k] = now;
                    }
                }
                self.seen_hits = Some(l.hits);
                self.kick_period = f64::from(l.kick_period);
                l.beats as i64
            }),
            Source::Tempo => Some(self.tempo.beat_at(now).floor() as i64),
            // Pas d'horloge : seuls les taps donnent des temps.
            Source::Manual => None,
        };
        if let Some(beats) = beats {
            if self.seen_beats != i64::MIN && beats > self.seen_beats {
                pulse.beat = true;
                self.last_beat = now;
            }
            self.seen_beats = beats;
        }
        if std::mem::take(&mut self.forced_beat) && self.active() {
            pulse.beat = true;
            self.last_beat = now;
        }
        if self.source.is_sound() {
            // L'intensité suit la bande choisie.
            pulse.level = match self.band {
                Band::Full => pulse.level,
                Band::Bass => pulse.bass,
                Band::High => pulse.high,
                Band::Mid => pulse.bands[1].level,
            };
            for k in 0..3 {
                pulse.bands[k].env = (-(now - self.last_hit[k]) as f32 * 7.0).exp();
            }
        }
        pulse.env = if self.active() { (-(now - self.last_beat) as f32 * 7.0).exp() } else { 0.0 };
        if matches!(self.source, Source::Tempo | Source::Manual) {
            // Pas de son : l'enveloppe du temps tient lieu d'intensité.
            pulse.level = pulse.env;
            pulse.bass = pulse.env;
            pulse.high = (-(now - self.last_beat) as f32 * 14.0).exp();
            // Sans son, la grosse caisse est le temps lui-même ; médiums et aigus se taisent.
            pulse.bands[0] = BandPulse { beat: pulse.beat, env: pulse.env, level: pulse.env };
        }
        // Avec un son, c'est la grosse caisse qui donne le tempo (et non la bande des temps).
        let tempo_beat = if self.source.is_sound() { pulse.bands[0].beat } else { pulse.beat };
        self.advance_beats(now, tempo_beat);
        self.pulse = pulse;
        pulse
    }

    /// Durée d'un temps en secondes : celle du tempo tapé, ou, avec un son, la cadence de la
    /// grosse caisse (l'écart habituel entre les appuis sur T en manuel) dès qu'elle est connue.
    /// Jamais plus rapide que le tempo maximum de l'égaliseur.
    pub fn beat_period(&self) -> f64 {
        let tapped = 60.0 / f64::from(self.tempo.bpm.max(1.0));
        if matches!(self.source, Source::Off | Source::Tempo) {
            return tapped;
        }
        let heard = if self.source.is_sound() && self.kick_period > 0.0 {
            self.kick_period
        } else if self.intervals.len() >= 3 {
            let mut sorted = self.intervals.clone();
            sorted.sort_by(f64::total_cmp);
            sorted[sorted.len() / 2]
        } else {
            return tapped;
        };
        let mut period = heard;
        let shortest = f64::from(self.eq.min_gap());
        while period < shortest * 0.98 {
            period *= 2.0;
        }
        period
    }

    /// Tempo de la grosse caisse entendue, s'il est connu.
    pub fn kick_bpm(&self) -> Option<f64> {
        (self.source.is_sound() && self.kick_period > 0.0).then(|| 60.0 / self.beat_period())
    }

    fn advance_beats(&mut self, now: f64, beat: bool) {
        let dt = self.last_update.map_or(0.0, |t| (now - t).clamp(0.0, 0.25));
        self.last_update = Some(now);
        if matches!(self.source, Source::Off | Source::Tempo) {
            self.beat_pos = self.tempo.beat_at(now);
            return;
        }
        if beat {
            if let Some(prev) = self.prev_beat {
                let gap = now - prev;
                // Entre 40 et 250 temps par minute : le reste est une pause ou un doublon.
                if (0.24..=1.5).contains(&gap) {
                    self.intervals.push(gap);
                    if self.intervals.len() > 8 {
                        self.intervals.remove(0);
                    }
                }
            }
            self.prev_beat = Some(now);
        }
        self.beat_pos += dt / self.beat_period();
        if beat {
            // Recalage en douceur sur le temps entendu : les cycles restent en place.
            self.beat_pos += (self.beat_pos.round() - self.beat_pos) * 0.5;
        }
    }
}

// ------------------------------------------------------------------ réaction d'un calque

/// Comment un calque réagit au rythme.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct React {
    pub enabled: bool,
    /// Coup de zoom sur chaque temps (0–1).
    pub zoom: f32,
    /// Flash de lumière sur chaque temps (0–1).
    pub flash: f32,
    /// Saut de teinte à chaque temps (fraction du cercle, 0–0,5).
    pub hue: f32,
    /// Décalage RVB sur les temps et les aigus (0–1).
    pub shake: f32,
    /// Les déformations (ondes, liquide, tourbillon) et la saturation suivent le volume (0–1).
    pub drive: f32,
    /// Négatif bref sur chaque temps (0–1).
    pub invert: f32,
    /// Noir entre les temps : l'image ne s'allume que sur le rythme (0–1).
    pub gate: f32,
    /// Pixels et couleurs qui se cassent sur chaque temps (0–1).
    pub glitch: f32,
    /// Quart de tour (×) à chaque temps, en glissant (0–1 = 0–90°).
    pub spin: f32,
    /// Onde de choc sur chaque temps (0–1).
    pub shock: f32,
    /// Kaléidoscope qui s'ouvre sur chaque temps (0–1).
    pub kaleido: f32,
    /// Image retournée en miroir un temps sur deux.
    pub flip: bool,
    /// Mode AUTO : effet suivant tous les N temps (0 : selon l'intervalle en secondes).
    pub auto_beats: u32,
    /// Mix auto : coupe tous les N temps (0 : selon les durées du mix).
    pub mix_beats: u32,
    /// Réactions indépendantes : aux coups de grosse caisse seulement, aux médiums, aux aigus.
    pub kick: BandReact,
    pub mid: BandReact,
    pub high: BandReact,
}

impl Default for React {
    fn default() -> Self {
        Self {
            enabled: false,
            zoom: 0.4,
            flash: 0.3,
            hue: 0.0,
            shake: 0.2,
            drive: 0.5,
            invert: 0.0,
            gate: 0.0,
            glitch: 0.0,
            spin: 0.0,
            shock: 0.0,
            kaleido: 0.0,
            flip: false,
            auto_beats: 0,
            mix_beats: 0,
            kick: BandReact::default(),
            mid: BandReact::default(),
            high: BandReact::default(),
        }
    }
}

/// Réaction à une bande du son (grosse caisse, médiums ou aigus) : les mêmes réglages que la
/// réaction aux temps, déclenchés par les attaques de cette bande seulement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BandReact {
    pub zoom: f32,
    pub flash: f32,
    pub hue: f32,
    pub shake: f32,
    pub drive: f32,
    pub invert: f32,
    pub gate: f32,
    pub glitch: f32,
    pub spin: f32,
    pub shock: f32,
    pub kaleido: f32,
    pub flip: bool,
}

impl BandReact {
    pub fn is_active(&self) -> bool {
        *self != BandReact::default()
    }
}

/// Valeurs d'une réaction qui s'accumulent d'une attaque à l'autre.
#[derive(Clone, Copy, Debug, Default)]
struct Accum {
    count: u64,
    hue_target: f32,
    hue: f32,
    spin_target: f32,
    spin: f32,
}

impl Accum {
    fn step(&mut self, hue: f32, spin: f32, beat: bool, dt: f32) {
        if beat {
            self.count += 1;
            self.hue_target += hue;
            self.spin_target += spin * 90.0;
            // Repli pour garder de la précision (même décalage visible).
            if self.hue_target >= 1.0 && self.hue >= 1.0 {
                self.hue_target -= 1.0;
                self.hue -= 1.0;
            }
            if self.spin_target >= 360.0 && self.spin >= 360.0 {
                self.spin_target -= 360.0;
                self.spin -= 360.0;
            }
        }
        let k = (dt * 12.0).min(1.0);
        self.hue += (self.hue_target - self.hue) * k;
        self.spin += (self.spin_target - self.spin) * k;
    }
}

/// État d'un calque entre les temps (valeurs qui s'accumulent d'un temps à l'autre), pour la
/// réaction aux temps et pour celle de chaque bande.
#[derive(Clone, Copy, Debug, Default)]
pub struct BeatState {
    main: Accum,
    bands: [Accum; 3],
}

impl BeatState {
    pub fn step(&mut self, react: &React, pulse: &Pulse, dt: f32) {
        self.main.step(react.hue, react.spin, pulse.beat, dt);
        for (k, b) in react.bands().into_iter().enumerate() {
            self.bands[k].step(b.hue, b.spin, pulse.bands[k].beat, dt);
        }
    }
}

/// Applique une réaction aux effets : `env` enveloppe de la dernière attaque, `level` niveau
/// continu, `shake` enveloppe de la secousse.
fn react_to(fx: &mut Effects, r: &BandReact, env: f32, level: f32, shake: f32, state: &Accum) {
    fx.zoom *= 1.0 + 0.25 * r.zoom * env;
    fx.brightness += 0.4 * r.flash * env;
    fx.rgb_shift += 0.025 * r.shake * shake;
    let d = r.drive * level;
    fx.wave_amp = fx.wave_amp * (1.0 + 2.0 * d) + 0.012 * r.drive * level;
    fx.liquid *= 1.0 + 1.5 * d;
    fx.swirl *= 1.0 + d;
    fx.saturation *= 1.0 + 0.6 * d;
    // Lumières de la forme : elles s'allument sur les temps (si elles sont déjà utilisées).
    fx.shape_glow *= 1.0 + 1.5 * r.flash * env + d;
    fx.shape_ripple *= 1.0 + d;
    fx.lines_glow *= 1.0 + 1.5 * r.flash * env + d;
    fx.lines_wobble *= 1.0 + 2.0 * d;
    fx.hue += state.hue;
    fx.rotate += state.spin;

    fx.invert = (fx.invert + r.invert * env).min(1.0);
    // Enveloppe plus longue pour le « gate » : l'image tient un peu après le temps.
    let hold = env.powf(0.35);
    fx.brightness -= r.gate * (1.0 - hold);
    if r.glitch > 0.0 {
        let g = r.glitch * env;
        fx.pixelate = fx.pixelate.max(0.85 * g);
        fx.rgb_shift += 0.04 * g;
        fx.posterize = if g > 0.3 && fx.posterize < 2.0 { 4.0 } else { fx.posterize };
    }
    fx.wave_amp += 0.06 * r.shock * env;
    fx.wave_freq = if r.shock > 0.0 && fx.wave_amp > 0.0 && fx.wave_freq < 2.0 { 4.0 } else { fx.wave_freq };
    if r.kaleido > 0.0 && fx.kaleido < 2.0 && env > 1.0 - r.kaleido {
        fx.kaleido = 6.0;
    }
    if r.flip && state.count % 2 == 1 {
        fx.flip_x = !fx.flip_x;
    }
}

impl React {
    /// Réaction aux temps de la source, sous la forme commune aux bandes.
    pub fn main(&self) -> BandReact {
        BandReact {
            zoom: self.zoom,
            flash: self.flash,
            hue: self.hue,
            shake: self.shake,
            drive: self.drive,
            invert: self.invert,
            gate: self.gate,
            glitch: self.glitch,
            spin: self.spin,
            shock: self.shock,
            kaleido: self.kaleido,
            flip: self.flip,
        }
    }

    pub fn set_main(&mut self, b: BandReact) {
        (self.zoom, self.flash, self.hue, self.shake, self.drive, self.invert) = (b.zoom, b.flash, b.hue, b.shake, b.drive, b.invert);
        (self.gate, self.glitch, self.spin, self.shock, self.kaleido, self.flip) = (b.gate, b.glitch, b.spin, b.shock, b.kaleido, b.flip);
    }

    /// Réactions par bande, dans l'ordre de `Pulse::bands` (grosse caisse, médiums, aigus).
    pub fn bands(&self) -> [BandReact; 3] {
        [self.kick, self.mid, self.high]
    }

    /// Réaction `slot` : 0 les temps de la source, 1 à 3 les bandes.
    pub fn slot(&self, slot: usize) -> BandReact {
        match slot {
            0 => self.main(),
            k => self.bands()[(k - 1).min(2)],
        }
    }

    pub fn set_slot(&mut self, slot: usize, b: BandReact) {
        match slot {
            0 => self.set_main(b),
            1 => self.kick = b,
            2 => self.mid = b,
            _ => self.high = b,
        }
    }

    /// Effets modulés par le rythme.
    pub fn apply(&self, fx: &Effects, p: &Pulse, state: &BeatState) -> Effects {
        let mut fx = *fx;
        react_to(&mut fx, &self.main(), p.env, p.level, p.env.max(p.high * 0.6), &state.main);
        for (k, b) in self.bands().iter().enumerate() {
            if b.is_active() {
                let bp = &p.bands[k];
                react_to(&mut fx, b, bp.env, bp.level, bp.env, &state.bands[k]);
            }
        }
        fx
    }

    /// Réactions toutes prêtes (garde l'activation et les enchaînements sur les temps).
    pub fn presets() -> Vec<(&'static str, &'static str, React)> {
        let base = React {
            enabled: true,
            zoom: 0.0,
            flash: 0.0,
            hue: 0.0,
            shake: 0.0,
            drive: 0.0,
            ..React::default()
        };
        vec![
            ("Pulsation", "Zoom franc sur chaque temps", React { zoom: 0.7, flash: 0.15, drive: 0.3, ..base }),
            ("Club", "Zoom, flash, secousse et couleurs qui tournent", React { zoom: 0.4, flash: 0.5, shake: 0.4, hue: 0.08, drive: 0.5, ..base }),
            ("Stroboscope", "Image allumée seulement sur les temps", React { gate: 0.9, flash: 0.5, ..base }),
            ("Glitch", "L'image se casse en pixels sur les temps", React { glitch: 0.9, shake: 0.8, ..base }),
            ("Rotation", "Un quart de tour à chaque temps", React { spin: 1.0, zoom: 0.3, ..base }),
            ("Miroir", "Retournement un temps sur deux", React { flip: true, zoom: 0.3, flash: 0.2, ..base }),
            ("Négatif", "Flash négatif sur les temps", React { invert: 0.9, zoom: 0.2, ..base }),
            ("Onde de choc", "Ondulation qui part sur chaque temps", React { shock: 0.9, zoom: 0.3, ..base }),
            ("Kaléido", "Le kaléidoscope s'ouvre sur les temps", React { kaleido: 0.6, zoom: 0.3, ..base }),
            ("Arc-en-ciel", "Saut de teinte et couleurs qui suivent le volume", React { hue: 0.17, drive: 0.7, ..base }),
            ("Douceur", "Respiration légère avec le volume", React { zoom: 0.15, drive: 0.8, ..base }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kicks_are_detected_as_beats() {
        // Grosse caisse synthétique (60 Hz, attaque sèche) à 120 BPM sur 4 s, sur un fond de bruit.
        let sr = 48_000.0;
        let mut a = Analyzer::new(sr);
        let mut seed = 1u32;
        for i in 0..(4 * sr as usize) {
            let t = i as f32 / sr;
            let tb = t % 0.5;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
            let kick = (std::f32::consts::TAU * 60.0 * tb).sin() * (-tb * 18.0).exp();
            a.push(0.8 * kick + 0.02 * noise);
        }
        assert!((7..=9).contains(&a.out.beats), "{} temps", a.out.beats);
    }

    #[test]
    fn kick_hits_ignore_the_bass_line() {
        // Grosse caisse à 120 BPM sur une ligne de basse tenue (note changée toutes les 0,75 s),
        // plus un charleston en croches : la bande « kick » ne compte que la grosse caisse.
        let sr = 48_000.0;
        let mut a = Analyzer::new(sr);
        let mut seed = 3u32;
        for i in 0..(6 * sr as usize) {
            let t = i as f32 / sr;
            let tb = t % 0.5;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
            let kick = (std::f32::consts::TAU * 55.0 * tb).sin() * (-tb * 16.0).exp();
            let note = [82.0, 98.0, 73.0][((t / 0.75) as usize) % 3];
            let bass = 0.12 * (std::f32::consts::TAU * note * t).sin();
            let hat = 0.25 * noise * (-(t % 0.25) * 70.0).exp();
            a.push(0.8 * kick + bass + hat + 0.01 * noise);
        }
        let [kicks, _, highs] = a.out.hits;
        assert!((10..=13).contains(&kicks), "{kicks} coups de grosse caisse pour 12 joués");
        assert!((18..=26).contains(&highs), "{highs} attaques d'aigus pour 24 jouées");
    }

    #[test]
    fn kick_keeps_its_rhythm_over_a_plucked_bass() {
        // Grosse caisse à 125 BPM, et une basse jouée aux doigts (note qui dure) à contretemps
        // irrégulier, à la moitié du niveau de la caisse : seule la caisse compte.
        let sr = 48_000.0;
        let mut a = Analyzer::new(sr);
        let plucks = [0.19f32, 0.83, 1.31, 1.77, 2.62, 3.11, 3.55, 4.21, 4.67, 5.58, 6.13, 6.59, 7.52];
        let mut seed = 5u32;
        for i in 0..(8 * sr as usize) {
            let t = i as f32 / sr;
            let tb = t % 0.48;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
            let kick = (std::f32::consts::TAU * 55.0 * tb).sin() * (-tb * 16.0).exp();
            let since = plucks.iter().filter(|p| **p <= t).map(|p| t - p).fold(f32::MAX, f32::min);
            // Attaque d'un doigt sur la corde : la note monte en une quinzaine de millisecondes.
            let bass = if since < 10.0 { (std::f32::consts::TAU * 82.0 * since).sin() * (-since * 4.0).exp() * (1.0 - (-since * 70.0).exp()) } else { 0.0 };
            a.push(0.7 * kick + 0.35 * bass + 0.01 * noise);
        }
        let kicks = a.out.hits[0];
        assert!((16..=18).contains(&kicks), "{kicks} coups comptés pour 17 joués");
    }

    #[test]
    fn equalizer_band_chooses_what_counts_as_a_kick() {
        // Un tom à 200 Hz toutes les 0,5 s, sans rien dans les graves : la bande d'origine
        // (40–120 Hz) ne l'entend pas ; déplacée sur 150–300 Hz à la main, elle le compte.
        let sr = 48_000.0;
        let run = |eq: Eq| {
            let mut a = Analyzer::new(sr);
            a.set_eq(&eq);
            let mut seed = 9u32;
            for i in 0..(5 * sr as usize) {
                let tb = (i as f32 / sr) % 0.5;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
                a.push(0.7 * (std::f32::consts::TAU * 200.0 * tb).sin() * (-tb * 18.0).exp() + 0.01 * noise);
            }
            a.out.hits[0]
        };
        let low = run(Eq::default());
        let mut moved = Eq::default();
        moved.bands[0] = BandEq { lo: 150.0, hi: 300.0, sens: 0.5 };
        let tom = run(moved);
        assert!(low <= 1, "{low} coups dans les graves");
        assert!((9..=11).contains(&tom), "{tom} coups pour 10 joués");
    }

    #[test]
    fn spectrum_shows_a_tone_at_its_frequency() {
        let sr = 48_000.0;
        let samples: Vec<f32> = (0..4096).map(|i| 0.5 * (std::f32::consts::TAU * 1000.0 * i as f32 / sr).sin()).collect();
        let bars = spectrum(&samples, sr, 60, EQ_RANGE.0, EQ_RANGE.1);
        let top = bars.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        let hz = EQ_RANGE.0 * (EQ_RANGE.1 / EQ_RANGE.0).powf((top as f32 + 0.5) / 60.0);
        assert!((850.0..1200.0).contains(&hz), "pic à {hz} Hz");
        assert!(bars[top] > 0.8 && bars[5] < 0.2, "{} / {}", bars[top], bars[5]);
    }

    #[test]
    fn kick_never_goes_faster_than_the_maximum_tempo() {
        // Coups doublés (un rebond 0,12 s après chaque coup) à 120 BPM : avec un maximum de
        // 200 BPM, seuls les coups principaux comptent et la cadence reste de 0,5 s.
        let sr = 48_000.0;
        let mut a = Analyzer::new(sr);
        for i in 0..(6 * sr as usize) {
            let tb = (i as f32 / sr) % 0.5;
            let hit = |t: f32| if t >= 0.0 { (std::f32::consts::TAU * 55.0 * t).sin() * (-t * 22.0).exp() } else { 0.0 };
            a.push(0.7 * hit(tb) + 0.6 * hit(tb - 0.12));
        }
        assert!((11..=13).contains(&a.out.hits[0]), "{} coups pour 12 joués", a.out.hits[0]);
        assert!((a.out.kick_period - 0.5).abs() < 0.02, "cadence {}", a.out.kick_period);
        // Tempo maximum relevé à 400 BPM : les rebonds comptent aussi.
        let mut a = Analyzer::new(sr);
        a.set_eq(&Eq { max_bpm: 400.0, kick_lock: false, ..Eq::default() });
        for i in 0..(6 * sr as usize) {
            let tb = (i as f32 / sr) % 0.5;
            let hit = |t: f32| if t >= 0.0 { (std::f32::consts::TAU * 55.0 * t).sin() * (-t * 22.0).exp() } else { 0.0 };
            a.push(0.7 * hit(tb) + 0.6 * hit(tb - 0.16));
        }
        assert!(a.out.hits[0] >= 20, "{} coups avec les rebonds", a.out.hits[0]);
    }

    #[test]
    fn locked_kick_reacts_only_on_the_tempo() {
        // Grosse caisse à 120 BPM, et un coup tout aussi sec et fort à contretemps (0,25 s après
        // chaque temps) à partir de la 4e seconde : une fois la cadence prise, il ne compte pas.
        let sr = 48_000.0;
        let mut a = Analyzer::new(sr);
        let mut on_beat = 0u64;
        let mut seen = 0;
        for i in 0..(10 * sr as usize) {
            let t = i as f32 / sr;
            let tb = t % 0.5;
            let hit = |x: f32| if x >= 0.0 { (std::f32::consts::TAU * 55.0 * x).sin() * (-x * 22.0).exp() } else { 0.0 };
            let off = if t > 4.0 { 0.7 * hit(tb - 0.25) } else { 0.0 };
            a.push(0.7 * hit(tb) + off);
            if a.out.hits[0] != seen {
                seen = a.out.hits[0];
                on_beat += (tb < 0.06) as u64;
            }
        }
        assert!((19..=21).contains(&seen), "{seen} coups pour 20 temps");
        assert!(seen - on_beat <= 1, "{} coups hors tempo", seen - on_beat);
        assert!((a.out.kick_period - 0.5).abs() < 0.02, "cadence {}", a.out.kick_period);
    }

    #[test]
    fn band_reactions_are_independent() {
        let react = React { enabled: true, zoom: 0.0, flash: 0.0, shake: 0.0, drive: 0.0, kick: BandReact { zoom: 1.0, ..Default::default() }, ..React::default() };
        let mut p = Pulse { beat: true, env: 1.0, level: 1.0, ..Default::default() };
        let base = Effects::default();
        // Un temps de la source sans coup de grosse caisse : rien ne bouge.
        assert_eq!(react.apply(&base, &p, &BeatState::default()).zoom, base.zoom);
        p.bands[0] = BandPulse { beat: true, env: 1.0, level: 1.0 };
        assert!(react.apply(&base, &p, &BeatState::default()).zoom > base.zoom * 1.2);
        // Les aigus ne déclenchent pas la réaction du kick.
        p.bands[0] = BandPulse::default();
        p.bands[2] = BandPulse { beat: true, env: 1.0, level: 1.0 };
        assert_eq!(react.apply(&base, &p, &BeatState::default()).zoom, base.zoom);
    }

    #[test]
    fn silence_has_no_beats_and_low_level() {
        let mut a = Analyzer::new(44_100.0);
        for i in 0..88_200 {
            a.push(0.0005 * (i as f32 * 0.3).sin());
        }
        assert_eq!(a.out.beats, 0);
        assert!(a.out.level < 0.1, "{}", a.out.level);
    }

    #[test]
    fn tapping_sets_the_tempo() {
        let mut t = Tempo::default();
        for k in 0..5 {
            t.tap(10.0 + k as f64 * 0.4); // 150 BPM
        }
        assert!((t.bpm - 150.0).abs() < 0.5, "{}", t.bpm);
        assert!(t.beat_at(11.6).abs() < 1e-6, "le dernier tap est un temps");
        assert!((t.beat_at(12.0) - 1.0).abs() < 1e-6);
        // Une longue pause recommence la mesure.
        t.tap(20.0);
        t.tap(20.5);
        assert!((t.bpm - 120.0).abs() < 0.5, "{}", t.bpm);
    }

    #[test]
    fn tap_gives_an_immediate_beat() {
        let mut r = Rhythm::default();
        let mut beats = 0;
        // Taps rapides à 0,3 s : chaque tap est un temps, sans attendre la fin des taps.
        for k in 0..6 {
            let now = 1.0 + k as f64 * 0.3;
            r.tap(now);
            beats += r.update(now).beat as usize;
            beats += r.update(now + 0.1).beat as usize;
        }
        assert_eq!(beats, 6);
        assert!((r.tempo.bpm - 200.0).abs() < 1.0, "{}", r.tempo.bpm);
    }

    #[test]
    fn hihats_count_on_high_band_only() {
        // Charleston (bruit très aigu, bref) toutes les 0,25 s, pas de graves.
        let sr = 48_000.0;
        let mut seed = 7u32;
        let mut run = |band: Band| {
            let mut a = Analyzer::new(sr);
            a.band = band;
            for i in 0..(2 * sr as usize) {
                let tb = (i as f32 / sr) % 0.25;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 0.5;
                a.push(0.6 * noise * (-tb * 60.0).exp());
            }
            a.out.beats
        };
        let high = run(Band::High);
        assert!((6..=9).contains(&high), "aigus : {high}");
    }

    #[test]
    fn beat_clock_follows_heard_beats() {
        // Appuis réguliers à 150 BPM (0,4 s) en manuel : l'horloge avance d'un temps par appui.
        let mut r = Rhythm::default();
        r.set_source(Source::Manual);
        let mut now = 0.0;
        for step in 0..(60 * 12) {
            now = step as f64 / 60.0;
            if step % 24 == 0 {
                r.tap(now);
            }
            r.update(now);
        }
        assert!((r.beat_period() - 0.4).abs() < 0.01, "{}", r.beat_period());
        let start = r.beat_pos;
        for step in 1..=240 {
            let t = now + step as f64 / 60.0;
            if step % 24 == 0 {
                r.tap(t);
            }
            r.update(t);
        }
        assert!((r.beat_pos - start - 10.0).abs() < 0.3, "{} temps en 4 s", r.beat_pos - start);
        // Sur un temps entendu, la position est proche d'un entier.
        assert!((r.beat_pos - r.beat_pos.round()).abs() < 0.15, "{}", r.beat_pos);
    }

    #[test]
    fn manual_beats_only_on_taps() {
        let mut r = Rhythm::default();
        r.set_source(Source::Manual);
        r.tap(0.0);
        assert!(r.update(0.0).beat, "un tap donne un temps");
        let later = (1..300).filter(|i| r.update(*i as f64 / 60.0).beat).count();
        assert_eq!(later, 0, "sans tap, plus aucun temps");
        assert!(r.update(5.0).env < 0.01, "la pulsation retombe");
        r.tap(5.0);
        assert!(r.update(5.0).beat);
    }

    #[test]
    fn tempo_clock_ticks_on_beats() {
        let mut r = Rhythm::default();
        r.set_source(Source::Tempo);
        r.tempo.tap(0.0);
        r.tempo.tap(0.5); // 120 BPM
        let beats = (0..120).filter(|i| r.update(0.5 + *i as f64 / 60.0).beat).count();
        assert_eq!(beats, 3, "temps à 1 s, 1,5 s et 2 s");
    }
}

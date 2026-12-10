//! LFO : oscillateurs lents qui font varier tout seuls un réglage d'un calque (effet, visuel
//! généré ou shader) autour de la valeur de son curseur.

use serde::{Deserialize, Serialize};

use crate::effects::Effects;
use crate::midi::{FX_PARAMS, fx_param};

/// Réglage que l'oscillateur fait varier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Target {
    /// Réglage d'effet (index dans `midi::FX_PARAMS`).
    Fx(usize),
    /// Réglage du visuel généré.
    Gen(GenParam),
    /// Réglage (nombre) d'un shader, par son nom.
    Shader { shader: String, input: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GenParam {
    Hue,
    Scale,
    Detail,
    Mix,
}

impl GenParam {
    pub const ALL: [GenParam; 4] = [GenParam::Hue, GenParam::Scale, GenParam::Detail, GenParam::Mix];

    /// Nom, minimum, maximum (ceux des curseurs de l'onglet Visuels).
    pub fn info(self) -> (&'static str, f32, f32) {
        match self {
            GenParam::Hue => ("Décalage des couleurs", 0.0, 1.0),
            GenParam::Scale => ("Taille du motif", 0.2, 5.0),
            GenParam::Detail => ("Détail", 0.0, 1.0),
            GenParam::Mix => ("Mélange avec la vidéo", 0.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    Sine,
    Triangle,
    /// Rampe qui monte puis retombe d'un coup.
    Saw,
    Square,
    /// Valeurs au hasard, enchaînées en douceur.
    Random,
}

impl Shape {
    pub const ALL: [Shape; 5] = [Shape::Sine, Shape::Triangle, Shape::Saw, Shape::Square, Shape::Random];

    pub fn label(self) -> &'static str {
        match self {
            Shape::Sine => "Sinus",
            Shape::Triangle => "Triangle",
            Shape::Saw => "Rampe",
            Shape::Square => "Carré",
            Shape::Random => "Hasard",
        }
    }

    /// Valeur (−1..1) à la position `x` comptée en cycles.
    pub fn at(self, x: f64) -> f32 {
        let f = x.rem_euclid(1.0) as f32;
        match self {
            Shape::Sine => (f * std::f32::consts::TAU).sin(),
            Shape::Triangle => 1.0 - 4.0 * (f - 0.5).abs(),
            Shape::Saw => 2.0 * f - 1.0,
            Shape::Square => {
                if f < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            Shape::Random => {
                // Une valeur par cycle (tirée du numéro du cycle), fondue vers la suivante.
                let value = |n: i64| {
                    let mut h = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    h ^= h >> 29;
                    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    h ^= h >> 32;
                    (h & 0xFFFF) as f32 / 32767.5 - 1.0
                };
                let n = x.floor() as i64;
                let s = f * f * (3.0 - 2.0 * f);
                value(n) + (value(n + 1) - value(n)) * s
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lfo {
    pub on: bool,
    pub target: Target,
    pub shape: Shape,
    /// Durée d'un cycle, en secondes.
    pub period: f32,
    /// Amplitude : part de la plage du réglage parcourue de chaque côté de sa valeur (0..1).
    pub depth: f32,
    /// Décalage dans le cycle (0..1) : deux LFO de même durée ne bougent pas ensemble.
    pub phase: f32,
    /// Calé sur le tempo : le cycle dure `beats` temps au lieu de `period` secondes.
    pub sync: bool,
    pub beats: f32,
}

/// Instant auquel les LFO sont évalués.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    /// Secondes depuis le lancement.
    pub time: f64,
    /// Position dans les temps du rythme (voir `Rhythm::beat_pos`).
    pub beat: f64,
}

/// Durées de cycle proposées aux LFO calés sur le tempo, en temps.
pub const BEAT_LENGTHS: [(f32, &str); 8] = [(0.25, "¼"), (0.5, "½"), (1.0, "1"), (2.0, "2"), (4.0, "4"), (8.0, "8"), (16.0, "16"), (32.0, "32")];

impl Default for Lfo {
    fn default() -> Self {
        Self { on: true, target: Target::Fx(0), shape: Shape::Sine, period: 4.0, depth: 0.25, phase: 0.0, sync: false, beats: 4.0 }
    }
}

impl Lfo {
    /// Position dans les cycles à l'instant `at` : en temps du rythme si le LFO est calé sur
    /// le tempo (un cycle commence alors sur un temps), en secondes sinon.
    pub fn cycle(&self, at: Clock) -> f64 {
        let turns = if self.sync { at.beat / f64::from(self.beats.max(0.05)) } else { at.time / f64::from(self.period.max(0.02)) };
        turns + f64::from(self.phase)
    }

    /// Valeur de l'oscillateur (−1..1) à l'instant `time`, amplitude comprise.
    pub fn value(&self, time: Clock) -> f32 {
        if !self.on {
            return 0.0;
        }
        self.shape.at(self.cycle(time)) * self.depth
    }

    /// `base` déplacé par l'oscillateur dans la plage `lo..hi`.
    pub fn moved(&self, base: f32, lo: f32, hi: f32, time: Clock) -> f32 {
        (base + self.value(time) * (hi - lo)).clamp(lo.min(hi), hi.max(lo))
    }
}

/// Effets du calque, déplacés par ses LFO.
pub fn apply_fx(lfos: &[Lfo], fx: &Effects, time: Clock) -> Effects {
    let mut fx = *fx;
    for l in lfos {
        if let Target::Fx(k) = l.target
            && let (Some(&(_, lo, hi)), Some(v)) = (FX_PARAMS.get(k), fx_param(&mut fx, k))
        {
            *v = l.moved(*v, lo, hi, time);
        }
    }
    fx
}

/// Réglage du visuel généré, déplacé par les LFO du calque.
pub fn apply_gen(lfos: &[Lfo], param: GenParam, base: f32, time: Clock) -> f32 {
    let (_, lo, hi) = param.info();
    let mut v = base;
    for l in lfos {
        if l.target == Target::Gen(param) {
            // La teinte tourne en rond : pas de butée.
            v = if param == GenParam::Hue { v + l.value(time) } else { l.moved(v, lo, hi, time) };
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_stay_in_range_and_loop() {
        for shape in Shape::ALL {
            for k in 0..200 {
                let v = shape.at(k as f64 * 0.013);
                assert!((-1.0..=1.0).contains(&v), "{shape:?} : {v}");
            }
            if shape != Shape::Random {
                assert!((shape.at(0.3) - shape.at(7.3)).abs() < 1e-4, "{shape:?} boucle");
            }
        }
    }

    #[test]
    fn effect_oscillates_around_its_slider_within_range() {
        let lfo = Lfo { target: Target::Fx(0), depth: 0.25, period: 2.0, ..Lfo::default() };
        let base = Effects::default();
        let (lo, hi) = (FX_PARAMS[0].1, FX_PARAMS[0].2);
        let at = |time: f64| Clock { time, beat: 0.0 };
        let values: Vec<f32> = (0..40).map(|k| apply_fx(std::slice::from_ref(&lfo), &base, at(k as f64 * 0.05)).brightness).collect();
        let (min, max) = values.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!((max - base.brightness - 0.25 * (hi - lo)).abs() < 0.02, "{max}");
        assert!((base.brightness - min - 0.25 * (hi - lo)).abs() < 0.02, "{min}");
        // Coupé : la valeur du curseur.
        let off = Lfo { on: false, ..lfo };
        assert_eq!(apply_fx(&[off], &base, at(0.5)).brightness, base.brightness);
    }

    #[test]
    fn synced_lfo_follows_the_beats_not_the_seconds() {
        let lfo = Lfo { sync: true, beats: 4.0, shape: Shape::Saw, depth: 1.0, ..Lfo::default() };
        // Même position dans les temps, à des heures différentes : même valeur.
        let a = lfo.value(Clock { time: 1.0, beat: 5.0 });
        let b = lfo.value(Clock { time: 99.0, beat: 5.0 });
        assert_eq!(a, b);
        // Un cycle de 4 temps : la rampe repart de zéro tous les 4 temps, et vaut 0 à mi-cycle.
        assert!((lfo.value(Clock { time: 0.0, beat: 8.0 }) + 1.0).abs() < 1e-5);
        assert!(lfo.value(Clock { time: 0.0, beat: 10.0 }).abs() < 1e-5);
    }
}

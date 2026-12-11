//! Palettes de couleurs des effets LED : dégradés nommés (feu, océan, forêt…), à la manière
//! des palettes des contrôleurs de LEDs. Une palette colore les scénarios : couleur de chaque
//! groupe, et couleurs qui défilent le long des bandeaux.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Palette {
    /// Couleurs propres à chaque scénario (une couleur par groupe, arc-en-ciel, feu…).
    #[default]
    Auto,
    Rainbow,
    Fire,
    Lava,
    Ocean,
    Forest,
    Sunset,
    Aurora,
    Neon,
    Ice,
    Party,
    Pastel,
    Sakura,
    Cyber,
    Retro,
    Embers,
    Lagoon,
    Desert,
    Galaxy,
    Candy,
    RedWhite,
    Gold,
}

/// Arrêts d'un dégradé : position (0-1) et couleur.
type Stops = &'static [(f32, [u8; 3])];

impl Palette {
    pub const ALL: [Palette; 22] = [
        Palette::Auto,
        Palette::Rainbow,
        Palette::Fire,
        Palette::Lava,
        Palette::Ocean,
        Palette::Forest,
        Palette::Sunset,
        Palette::Aurora,
        Palette::Neon,
        Palette::Ice,
        Palette::Party,
        Palette::Pastel,
        Palette::Sakura,
        Palette::Cyber,
        Palette::Retro,
        Palette::Embers,
        Palette::Lagoon,
        Palette::Desert,
        Palette::Galaxy,
        Palette::Candy,
        Palette::RedWhite,
        Palette::Gold,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Palette::Auto => "Automatique (couleurs du scénario)",
            Palette::Rainbow => "Arc-en-ciel",
            Palette::Fire => "Feu",
            Palette::Lava => "Lave",
            Palette::Ocean => "Océan",
            Palette::Forest => "Forêt",
            Palette::Sunset => "Coucher de soleil",
            Palette::Aurora => "Aurore boréale",
            Palette::Neon => "Néon",
            Palette::Ice => "Glace",
            Palette::Party => "Fête",
            Palette::Pastel => "Pastel",
            Palette::Sakura => "Sakura",
            Palette::Cyber => "Cyberpunk",
            Palette::Retro => "Rétro 80",
            Palette::Embers => "Braises",
            Palette::Lagoon => "Lagon",
            Palette::Desert => "Désert",
            Palette::Galaxy => "Galaxie",
            Palette::Candy => "Bonbon",
            Palette::RedWhite => "Rouge & blanc",
            Palette::Gold => "Or",
        }
    }

    fn stops(self) -> Stops {
        match self {
            Palette::Auto | Palette::Rainbow => &[
                (0.0, [255, 0, 0]),
                (0.17, [255, 200, 0]),
                (0.33, [0, 255, 0]),
                (0.5, [0, 255, 255]),
                (0.67, [0, 0, 255]),
                (0.83, [255, 0, 255]),
                (1.0, [255, 0, 0]),
            ],
            Palette::Fire => &[(0.0, [0, 0, 0]), (0.3, [160, 10, 0]), (0.6, [255, 90, 0]), (0.85, [255, 190, 30]), (1.0, [255, 245, 200])],
            Palette::Lava => &[(0.0, [20, 0, 0]), (0.35, [140, 0, 0]), (0.6, [255, 40, 0]), (0.8, [255, 120, 20]), (1.0, [120, 0, 30])],
            Palette::Ocean => &[(0.0, [0, 10, 60]), (0.35, [0, 70, 160]), (0.65, [0, 170, 210]), (0.85, [120, 230, 255]), (1.0, [0, 40, 120])],
            Palette::Forest => &[(0.0, [0, 40, 0]), (0.35, [20, 110, 20]), (0.6, [90, 170, 30]), (0.8, [180, 210, 60]), (1.0, [10, 70, 30])],
            Palette::Sunset => &[(0.0, [60, 0, 90]), (0.3, [200, 20, 90]), (0.55, [255, 90, 40]), (0.8, [255, 180, 60]), (1.0, [90, 20, 120])],
            Palette::Aurora => &[(0.0, [0, 30, 40]), (0.3, [0, 220, 120]), (0.55, [0, 160, 200]), (0.8, [140, 60, 220]), (1.0, [0, 120, 90])],
            Palette::Neon => &[(0.0, [255, 0, 150]), (0.33, [0, 255, 255]), (0.66, [180, 255, 0]), (1.0, [255, 0, 150])],
            Palette::Ice => &[(0.0, [0, 40, 120]), (0.4, [80, 160, 255]), (0.7, [200, 240, 255]), (1.0, [255, 255, 255])],
            Palette::Party => &[
                (0.0, [90, 0, 255]),
                (0.2, [255, 0, 120]),
                (0.4, [255, 80, 0]),
                (0.6, [255, 220, 0]),
                (0.8, [0, 200, 255]),
                (1.0, [90, 0, 255]),
            ],
            Palette::Pastel => &[(0.0, [255, 170, 190]), (0.25, [255, 220, 160]), (0.5, [170, 240, 200]), (0.75, [170, 200, 255]), (1.0, [230, 180, 255])],
            Palette::Sakura => &[(0.0, [255, 190, 210]), (0.4, [255, 110, 160]), (0.7, [255, 230, 240]), (1.0, [200, 60, 120])],
            Palette::Cyber => &[(0.0, [20, 0, 60]), (0.3, [255, 0, 200]), (0.6, [0, 230, 255]), (0.85, [255, 230, 0]), (1.0, [60, 0, 160])],
            Palette::Retro => &[(0.0, [255, 60, 160]), (0.35, [255, 150, 40]), (0.65, [40, 220, 255]), (1.0, [120, 40, 255])],
            Palette::Embers => &[(0.0, [10, 0, 0]), (0.5, [120, 15, 0]), (0.8, [220, 60, 0]), (1.0, [255, 140, 40])],
            Palette::Lagoon => &[(0.0, [0, 80, 90]), (0.35, [0, 200, 170]), (0.65, [80, 255, 220]), (1.0, [0, 120, 200])],
            Palette::Desert => &[(0.0, [120, 50, 10]), (0.35, [220, 120, 40]), (0.65, [250, 200, 120]), (1.0, [170, 70, 30])],
            Palette::Galaxy => &[(0.0, [5, 0, 30]), (0.3, [60, 0, 140]), (0.55, [180, 40, 220]), (0.75, [40, 120, 255]), (1.0, [255, 240, 255])],
            Palette::Candy => &[(0.0, [255, 80, 160]), (0.33, [120, 220, 255]), (0.66, [255, 240, 120]), (1.0, [190, 120, 255])],
            Palette::RedWhite => &[(0.0, [255, 0, 0]), (0.45, [255, 0, 0]), (0.55, [255, 255, 255]), (1.0, [255, 255, 255])],
            Palette::Gold => &[(0.0, [80, 40, 0]), (0.4, [200, 130, 20]), (0.7, [255, 210, 90]), (1.0, [255, 245, 200])],
        }
    }

    /// Couleur au point `x` du dégradé (0 : début, 1 : fin ; borné).
    pub fn at(self, x: f32) -> [f32; 3] {
        let stops = self.stops();
        let x = x.clamp(0.0, 1.0);
        let k = stops.iter().position(|s| s.0 >= x).unwrap_or(stops.len() - 1).max(1);
        let (a, b) = (stops[k - 1], stops[k]);
        let t = if b.0 > a.0 { ((x - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) } else { 0.0 };
        std::array::from_fn(|i| f32::from(a.1[i]) + (f32::from(b.1[i]) - f32::from(a.1[i])) * t)
    }

    /// Couleur pour une position qui défile sans fin (`x` quelconque) : le dégradé est parcouru
    /// aller-retour, sans saut de couleur au bout.
    pub fn cycle(self, x: f32) -> [f32; 3] {
        let y = x.rem_euclid(2.0);
        self.at(if y > 1.0 { 2.0 - y } else { y })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradients_hit_their_stops_and_stay_smooth() {
        assert_eq!(Palette::Fire.at(0.0), [0.0, 0.0, 0.0]);
        assert_eq!(Palette::Ice.at(1.0), [255.0, 255.0, 255.0]);
        assert_eq!(Palette::Ice.at(7.0), Palette::Ice.at(1.0));
        // Aller-retour : pas de saut quand le défilement repasse par le bout.
        let (a, b) = (Palette::Ocean.cycle(0.999), Palette::Ocean.cycle(1.001));
        assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 2.0));
        for p in Palette::ALL {
            let s = p.stops();
            assert!(s.first().unwrap().0 == 0.0 && s.last().unwrap().0 == 1.0, "{}", p.name());
            assert!(s.windows(2).all(|w| w[0].0 <= w[1].0), "{}", p.name());
        }
    }
}

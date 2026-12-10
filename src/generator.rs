//! Générateurs : visuels psychédéliques calculés par le shader, utilisables sans vidéo.
//!
//! Un générateur remplace (ou se mélange à) l'image de la vidéo du calque : tous les effets,
//! le masque et la déformation s'appliquent ensuite comme sur une vidéo.

use serde::{Deserialize, Serialize};

/// Motif généré. L'ordre (et donc le numéro envoyé au shader) ne doit pas changer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Pattern {
    #[default]
    Off,
    Plasma,
    Spiral,
    Tunnel,
    Julia,
    Mandala,
    Moire,
    Lava,
    Clouds,
    Crystals,
    OpArt,
    Hyperspace,
    Rays,
    Hive,
    Caustics,
    Aurora,
    Quasicrystal,
    Galaxy,
    Maze,
    Synthwave,
    Flames,
    Electric,
    Ripples,
    // Visuels 3D (lancer de rayons)
    Mandelbulb,
    Menger,
    CubeField,
    Gyroid,
    Kifs,
    SphereField,
    Pillars,
    Rings,
    // Simulation (garde son état d'une image à l'autre)
    Paint,
    // Scène 3D pilotée en direct (voir `road`)
    Road,
    TimeWarp,
    // Tête en 3D animée par l'application (voir `face`)
    Face,
    // Bassin de liquides rempli depuis l'iPad (voir `chem`)
    Chemistry,
    /// Shader ISF de la communauté (identifiant : voir `isf::id_of`).
    Isf(u32),
}

impl Pattern {
    pub const ALL: [Pattern; 36] = [
        Pattern::Off,
        Pattern::Plasma,
        Pattern::Spiral,
        Pattern::Tunnel,
        Pattern::Julia,
        Pattern::Mandala,
        Pattern::Moire,
        Pattern::Lava,
        Pattern::Clouds,
        Pattern::Crystals,
        Pattern::OpArt,
        Pattern::Hyperspace,
        Pattern::Rays,
        Pattern::Hive,
        Pattern::Caustics,
        Pattern::Aurora,
        Pattern::Quasicrystal,
        Pattern::Galaxy,
        Pattern::Maze,
        Pattern::Synthwave,
        Pattern::Flames,
        Pattern::Electric,
        Pattern::Ripples,
        Pattern::Mandelbulb,
        Pattern::Menger,
        Pattern::CubeField,
        Pattern::Gyroid,
        Pattern::Kifs,
        Pattern::SphereField,
        Pattern::Pillars,
        Pattern::Rings,
        Pattern::Paint,
        Pattern::Road,
        Pattern::TimeWarp,
        Pattern::Face,
        Pattern::Chemistry,
    ];

    /// Familles des visuels, dans l'ordre d'affichage.
    pub const FAMILIES: [&'static str; 6] = ["Hypnotiques", "Nature", "Fractales et 3D", "Cosmos", "Rétro", "Spéciaux"];

    /// Famille du visuel (indice dans `FAMILIES`).
    pub fn family(self) -> usize {
        match self {
            Pattern::Off | Pattern::Plasma | Pattern::Spiral | Pattern::Tunnel | Pattern::Moire | Pattern::OpArt | Pattern::Mandala | Pattern::Rings => 0,
            Pattern::Lava | Pattern::Clouds | Pattern::Aurora | Pattern::Flames | Pattern::Caustics | Pattern::Ripples | Pattern::Electric | Pattern::Crystals => 1,
            Pattern::Julia
            | Pattern::Quasicrystal
            | Pattern::Mandelbulb
            | Pattern::Menger
            | Pattern::CubeField
            | Pattern::Gyroid
            | Pattern::Kifs
            | Pattern::SphereField
            | Pattern::Pillars => 2,
            Pattern::Galaxy | Pattern::Hyperspace | Pattern::Rays => 3,
            Pattern::Synthwave | Pattern::Maze | Pattern::Hive => 4,
            Pattern::Paint | Pattern::Road | Pattern::TimeWarp | Pattern::Face | Pattern::Chemistry => 5,
            Pattern::Isf(_) => 6,
        }
    }

    /// Visuels (sans « Aucun ») rangés par famille : (nom de la famille, visuels).
    pub fn by_family() -> Vec<(&'static str, Vec<Pattern>)> {
        Self::FAMILIES
            .iter()
            .enumerate()
            .map(|(f, name)| (*name, Self::ALL.into_iter().filter(|p| *p != Pattern::Off && p.family() == f).collect()))
            .collect()
    }

    pub fn label(self) -> &'static str {
        match self {
            Pattern::Off => "Aucun",
            Pattern::Plasma => "Plasma",
            Pattern::Spiral => "Spirale hypnotique",
            Pattern::Tunnel => "Tunnel infini",
            Pattern::Julia => "Fractale",
            Pattern::Mandala => "Mandala",
            Pattern::Moire => "Moiré",
            Pattern::Lava => "Lampe à lave",
            Pattern::Clouds => "Nuages fractals",
            Pattern::Crystals => "Cristaux",
            Pattern::OpArt => "Op art",
            Pattern::Hyperspace => "Hyperespace",
            Pattern::Rays => "Soleil rayonnant",
            Pattern::Hive => "Ruche",
            Pattern::Caustics => "Caustiques",
            Pattern::Aurora => "Aurore boréale",
            Pattern::Quasicrystal => "Quasicristal",
            Pattern::Galaxy => "Galaxie",
            Pattern::Maze => "Labyrinthe",
            Pattern::Synthwave => "Grille rétro",
            Pattern::Flames => "Flammes",
            Pattern::Electric => "Électricité",
            Pattern::Ripples => "Gouttes",
            Pattern::Mandelbulb => "Mandelbulb 3D",
            Pattern::Menger => "Éponge de Menger",
            Pattern::CubeField => "Cubes infinis",
            Pattern::Gyroid => "Gyroïde",
            Pattern::Kifs => "Kaléidoscope 3D",
            Pattern::SphereField => "Sphères infinies",
            Pattern::Pillars => "Colonnes torsadées",
            Pattern::Rings => "Anneaux 3D",
            Pattern::Paint => "Taches de peinture",
            Pattern::Road => "Route cartoon",
            Pattern::TimeWarp => "Voyage temporel",
            Pattern::Face => "Visage qui parle",
            Pattern::Chemistry => "Chimie (iPad)",
            Pattern::Isf(id) => crate::isf::name(id),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Pattern::Off => "Pas de générateur : le calque affiche sa vidéo",
            Pattern::Plasma => "Ondes de couleurs qui se mélangent, façon démo des années 90",
            Pattern::Spiral => "Bras de spirale qui s'enroulent vers le centre",
            Pattern::Tunnel => "Anneaux et rayures qui défilent vers le fond",
            Pattern::Julia => "Ensemble de Julia qui se transforme en continu",
            Pattern::Mandala => "Pétales et anneaux symétriques qui pulsent",
            Pattern::Moire => "Interférences de cercles concentriques en mouvement",
            Pattern::Lava => "Bulles molles qui fusionnent et se séparent",
            Pattern::Clouds => "Volutes de fumée colorée qui se déforment",
            Pattern::Crystals => "Cellules cristallines qui dérivent",
            Pattern::OpArt => "Rayures noires et colorées qui ondulent",
            Pattern::Hyperspace => "Traînées d'étoiles qui jaillissent du centre",
            Pattern::Rays => "Rayons ondulants qui tournent autour d'un cœur lumineux",
            Pattern::Hive => "Alvéoles hexagonales qui s'allument en vagues",
            Pattern::Caustics => "Reflets de lumière dansants, comme au fond d'une piscine",
            Pattern::Aurora => "Voiles de lumière qui ondulent dans un ciel étoilé",
            Pattern::Quasicrystal => "Rosace d'ondes superposées, jamais tout à fait répétée",
            Pattern::Galaxy => "Bras spiraux poussiéreux autour d'un noyau brillant",
            Pattern::Maze => "Arcs entrelacés dont les tuiles basculent au fil du temps",
            Pattern::Synthwave => "Sol quadrillé qui défile vers un soleil couchant, façon années 80",
            Pattern::Flames => "Flammes qui montent et vacillent (idéal avec la palette Feu)",
            Pattern::Electric => "Arcs électriques qui crépitent et serpentent",
            Pattern::Ripples => "Ronds dans l'eau qui apparaissent et s'élargissent",
            Pattern::Mandelbulb => "Fractale 3D en volume qui tourne et se transforme (Détail = finesse)",
            Pattern::Menger => "Cube percé à l'infini, vu en rotation",
            Pattern::CubeField => "Vol à travers une forêt de cubes qui tournent",
            Pattern::Gyroid => "Vol dans des cavernes organiques sans fin",
            Pattern::Kifs => "Fractale 3D faite de reflets qui se replient, en rotation",
            Pattern::SphereField => "Vol au milieu de sphères qui ondulent",
            Pattern::Pillars => "Vol entre des piliers qui se tordent",
            Pattern::Rings => "Anneaux imbriqués qui tournent comme un gyroscope",
            Pattern::Paint => {
                "Gouttes et taches de peinture qui tombent au rythme du son et se mélangent \
                 (temps et basses = grosses taches, aigus = éclaboussures fines, volume = remous)"
            }
            Pattern::Road => {
                "Voyage en voiture sur une route de dessin animé psychédélique : virages, bosses, météo, \
                 éclairs, voiture et décor se pilotent en direct (Visuels › Route)"
            }
            Pattern::TimeWarp => {
                "Vortex du temps d'où jaillissent des horloges affolées et des compteurs d'années \
                 (vitesse négative = on remonte le temps, Détail = nombre d'horloges)"
            }
            Pattern::Face => {
                "Tête en 3D qui parle, cligne des yeux et regarde autour d'elle, à projeter sur une tête de \
                 mannequin ou une boule de cristal : âge, genre, cheveux, expression et parole se règlent \
                 dans Visuels › Visage"
            }
            Pattern::Chemistry => {
                "Bassin de liquides qu'on remplit depuis l'iPad (onglet Chimie) : eau, lait, encre, colorant, \
                 huile, essence, peintures, savon, alcool ; on touille au doigt, et le liquide coule ou \
                 s'agite quand on penche ou secoue l'iPad"
            }
            Pattern::Isf(_) => "Shader de la communauté (Visuels › Shader)",
        }
    }
}

/// Palette de couleurs du générateur (palettes « cosinus » : a + b·cos 2π(c·t + d)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Palette {
    #[default]
    Rainbow,
    Neon,
    Fire,
    Ocean,
    Acid,
    Pastel,
    Sunset,
    Mono,
}

impl Palette {
    pub const ALL: [Palette; 8] = [
        Palette::Rainbow,
        Palette::Neon,
        Palette::Fire,
        Palette::Ocean,
        Palette::Acid,
        Palette::Pastel,
        Palette::Sunset,
        Palette::Mono,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Palette::Rainbow => "Arc-en-ciel",
            Palette::Neon => "Néon",
            Palette::Fire => "Feu",
            Palette::Ocean => "Océan",
            Palette::Acid => "Acide",
            Palette::Pastel => "Pastel",
            Palette::Sunset => "Coucher de soleil",
            Palette::Mono => "Noir & blanc",
        }
    }

    /// Couleur de la palette en `t` (0..1, répété), comme dans le shader.
    pub fn color(self, t: f32) -> [f32; 3] {
        let [a, b, c, d] = self.coefs();
        std::array::from_fn(|k| (a[k] + b[k] * (std::f32::consts::TAU * (c[k] * t + d[k])).cos()).clamp(0.0, 1.0))
    }

    /// Coefficients a, b, c, d de la palette.
    pub fn coefs(self) -> [[f32; 3]; 4] {
        match self {
            Palette::Rainbow => [[0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [1.0, 1.0, 1.0], [0.0, 0.33, 0.67]],
            Palette::Neon => [[0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [1.0, 1.0, 0.5], [0.8, 0.9, 0.3]],
            Palette::Fire => [[0.6, 0.3, 0.1], [0.5, 0.35, 0.15], [1.0, 1.0, 1.0], [0.0, 0.1, 0.2]],
            Palette::Ocean => [[0.1, 0.4, 0.6], [0.15, 0.35, 0.4], [1.0, 1.0, 1.0], [0.5, 0.6, 0.7]],
            Palette::Acid => [[0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [2.0, 1.0, 0.0], [0.5, 0.2, 0.25]],
            Palette::Pastel => [[0.8, 0.75, 0.8], [0.2, 0.25, 0.2], [1.0, 1.0, 1.0], [0.0, 0.33, 0.67]],
            Palette::Sunset => [[0.6, 0.35, 0.4], [0.4, 0.3, 0.3], [1.0, 0.8, 0.6], [0.0, 0.15, 0.4]],
            Palette::Mono => [[0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]],
        }
    }
}

/// Réglages du générateur d'un calque.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Generator {
    pub pattern: Pattern,
    pub palette: Palette,
    /// Part du générateur par-dessus la vidéo (1 = la remplace). Sans vidéo, il est toujours entier.
    pub mix: f32,
    /// Vitesse d'animation (1 = normale, négative = à l'envers).
    pub speed: f32,
    /// Taille du motif (plus grand = motif plus serré).
    pub scale: f32,
    /// Finesse du motif (0..1) : nombre de bras, de pétales, d'itérations…
    pub detail: f32,
    /// Décalage de la palette (0..1), et sa rotation (tours/s).
    pub hue: f32,
    pub color_speed: f32,
    /// Enchaînement automatique de motifs et de palettes au hasard.
    pub auto: bool,
    /// Durée d'un motif en mode auto, et du fondu vers le suivant, en secondes.
    pub interval: f32,
    pub transition: f32,
    /// Réglages du visuel « Route cartoon ».
    pub road: crate::road::RoadSettings,
    /// Réglages du visuel « Visage qui parle ».
    pub face: crate::face::FaceSettings,
}

impl Default for Generator {
    fn default() -> Self {
        Self {
            pattern: Pattern::Off,
            palette: Palette::Rainbow,
            mix: 1.0,
            speed: 1.0,
            scale: 1.0,
            detail: 0.5,
            hue: 0.0,
            color_speed: 0.05,
            auto: false,
            interval: 15.0,
            transition: 3.0,
            road: Default::default(),
            face: Default::default(),
        }
    }
}

/// Qualité d'image des visuels générés : part de la définition de la surface projetée à
/// laquelle ils sont calculés (réglage de la machine, pas du projet).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GenQuality {
    /// Pleine définition tant que l'image reste fluide, réduite sinon.
    #[default]
    Auto,
    Fast,
    Balanced,
    Sharp,
    /// Calculé plus grand que l'affichage puis réduit : contours lissés.
    Smooth,
}

impl GenQuality {
    pub const ALL: [GenQuality; 5] = [GenQuality::Auto, GenQuality::Fast, GenQuality::Balanced, GenQuality::Sharp, GenQuality::Smooth];

    pub fn label(self) -> &'static str {
        match self {
            GenQuality::Auto => "Automatique",
            GenQuality::Fast => "Rapide (½)",
            GenQuality::Balanced => "Équilibrée (¾)",
            GenQuality::Sharp => "Nette (1:1)",
            GenQuality::Smooth => "Lissée (×1,5)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            GenQuality::Auto => "Pleine définition de la sortie tant que l'image reste fluide ; réduite toute seule si la machine peine",
            GenQuality::Fast => "Moitié de la définition de la sortie : pour les machines modestes",
            GenQuality::Balanced => "Trois quarts de la définition de la sortie",
            GenQuality::Sharp => "Un pixel calculé par pixel projeté",
            GenQuality::Smooth => "Calculé une fois et demie plus grand puis réduit : contours lissés, pour les cartes graphiques puissantes",
        }
    }

    /// Part de la définition affichée à calculer. `auto` : part du mode automatique (0..1) ;
    /// `heavy` : visuel coûteux (lancer de rayons), calculé un cran en dessous.
    pub fn scale(self, auto: f32, heavy: bool) -> f32 {
        let (normal, slow) = match self {
            GenQuality::Auto => (auto, auto * 0.75),
            GenQuality::Fast => (0.5, 0.4),
            GenQuality::Balanced => (0.75, 0.55),
            GenQuality::Sharp => (1.0, 0.8),
            GenQuality::Smooth => (1.5, 1.0),
        };
        if heavy { slow } else { normal }
    }
}

impl Generator {
    pub fn is_active(&self) -> bool {
        self.pattern != Pattern::Off
    }
}

impl Pattern {
    /// Visuels 3D (lancer de rayons), calculés en plus basse définition.
    pub fn is_3d(self) -> bool {
        (Pattern::Mandelbulb.index()..=Pattern::Rings.index()).contains(&self.index())
    }

    /// Numéro du motif envoyé au shader (les shaders ISF partagent le dernier).
    pub fn index(self) -> i32 {
        match self {
            Pattern::Isf(_) => Self::ALL.len() as i32,
            p => Self::ALL.iter().position(|q| *q == p).unwrap_or(0) as i32,
        }
    }

    pub fn isf(self) -> Option<u32> {
        match self {
            Pattern::Isf(id) => Some(id),
            _ => None,
        }
    }
}

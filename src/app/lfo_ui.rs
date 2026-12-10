//! LFO : oscillateurs qui font varier tout seuls les réglages du calque sélectionné.

use super::*;
use crate::lfo::{GenParam, Lfo, Shape, Target};

/// Réglages proposés à l'endroit où la liste des LFO est montrée.
pub(super) enum LfoScope {
    /// Réglages d'effets (onglet Effets).
    Fx,
    /// Réglages du visuel généré (onglet Visuels › Réglages).
    Gen,
    /// Réglages du shader `id` (onglet Visuels › Réglages du shader).
    Shader(u32),
}

/// Dessin d'un cycle de l'oscillateur, avec sa position actuelle.
fn wave_preview(ui: &mut egui::Ui, l: &Lfo, time: crate::lfo::Clock) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(64.0, 20.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, theme::WIDGET);
    let at = |x: f32, v: f32| egui::pos2(rect.left() + 2.0 + x * (rect.width() - 4.0), rect.center().y - v * (rect.height() * 0.5 - 3.0));
    let cycle = l.cycle(time);
    // Le hasard n'a pas de cycle qui se répète : on montre celui en cours.
    let start = if l.shape == Shape::Random { cycle.floor() } else { 0.0 };
    let points: Vec<egui::Pos2> = (0..=32).map(|k| at(k as f32 / 32.0, l.shape.at(start + f64::from(k) / 32.0 * 0.999))).collect();
    let color = if l.on { ACCENT } else { TEXT_WEAK };
    painter.add(egui::Shape::line(points, Stroke::new(1.2, color.gamma_multiply(0.7))));
    if l.on {
        let x = cycle.rem_euclid(1.0) as f32;
        painter.circle_filled(at(x, l.shape.at(cycle)), 2.5, TEXT);
    }
}

impl OzApp {
    /// Liste des LFO du calque sélectionné pour les réglages de `scope`, à ajouter et régler.
    pub(super) fn lfo_ui(&mut self, ui: &mut egui::Ui, scope: LfoScope) {
        let sel = self.sel();
        let time = crate::lfo::Clock { time: self.clock(), beat: self.rhythm.beat_pos };
        let bpm = 60.0 / self.rhythm.beat_period();
        let heard = !matches!(self.rhythm.source, rhythm::Source::Off | rhythm::Source::Tempo);
        let targets: Vec<(String, Target)> = match scope {
            LfoScope::Fx => crate::midi::FX_PARAMS.iter().enumerate().map(|(k, p)| (p.0.to_owned(), Target::Fx(k))).collect(),
            LfoScope::Gen => GenParam::ALL.iter().map(|p| (p.info().0.to_owned(), Target::Gen(*p))).collect(),
            LfoScope::Shader(id) => crate::isf::get(id).map_or(Vec::new(), |s| {
                s.inputs
                    .iter()
                    .filter(|i| matches!(i.kind, crate::isf::InputKind::Float))
                    .map(|i| (i.label.clone(), Target::Shader { shader: s.name.clone(), input: i.name.clone() }))
                    .collect()
            }),
        };
        ui.add_space(6.0);
        family_title(ui, "LFO");
        if targets.is_empty() {
            ui.label(egui::RichText::new("Ce shader n'a pas de réglage qu'un LFO puisse faire varier.").small().color(TEXT_WEAK));
            return;
        }
        ui.label(
            egui::RichText::new(match scope {
                LfoScope::Fx => "Un LFO fait osciller un réglage tout seul, autour de la valeur de son curseur. Tous les réglages d'effets sont proposés, y compris ceux du masque, des contours lumineux, de la 3D et de la destruction.",
                _ => "Un LFO fait osciller un réglage tout seul, autour de la valeur de son curseur.",
            })
                .small()
                .color(TEXT_WEAK),
        );
        let lfos = &mut self.project.layers[sel].lfos;
        let mut remove = None;
        for (k, l) in lfos.iter_mut().enumerate() {
            // Seulement les LFO des réglages montrés ici.
            let Some(current) = targets.iter().position(|t| t.1 == l.target) else { continue };
            egui::Frame::group(ui.style()).inner_margin(6.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut l.on, "").on_hover_text("Activer ce LFO");
                    egui::ComboBox::from_id_salt(("lfo_target", k)).selected_text(&targets[current].0).width(190.0).height(360.0).show_ui(ui, |ui| {
                        for (name, t) in &targets {
                            if ui.selectable_label(l.target == *t, name).clicked() {
                                l.target = t.clone();
                            }
                        }
                    });
                    egui::ComboBox::from_id_salt(("lfo_shape", k)).selected_text(l.shape.label()).width(70.0).show_ui(ui, |ui| {
                        for s in Shape::ALL {
                            ui.selectable_value(&mut l.shape, s, s.label());
                        }
                    });
                    wave_preview(ui, l, time);
                    if ui.add(theme::icon_button(ic::TRASH).small().frame(false)).on_hover_text("Supprimer ce LFO").clicked() {
                        remove = Some(k);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.checkbox(&mut l.sync, "Calé sur le tempo").on_hover_text(if heard {
                        "Le cycle dure un nombre de temps et suit le kick du son écouté : son tempo, et un départ sur ses coups"
                    } else {
                        "Le cycle dure un nombre de temps du tempo tapé (bouton TAP ou touche T) et repart sur un temps"
                    });
                    if l.sync {
                        for (beats, name) in crate::lfo::BEAT_LENGTHS {
                            ui.selectable_value(&mut l.beats, beats, name).on_hover_text(format!("Un cycle tous les {name} temps"));
                        }
                        ui.label(egui::RichText::new(format!("temps · {bpm:.0} BPM")).small().color(TEXT_WEAK));
                    }
                });
                if !l.sync {
                    fit_slider(ui, "Durée du cycle", egui::Slider::new(&mut l.period, 0.1..=60.0).logarithmic(true).suffix(" s"))
                        .on_hover_text("Temps d'un aller-retour complet");
                }
                percent_slider(ui, &mut l.depth, "Amplitude").on_hover_text("Part de la plage du réglage parcourue de chaque côté de sa valeur");
                percent_slider(ui, &mut l.phase, "Décalage").on_hover_text("Départ dans le cycle : pour que deux LFO ne bougent pas ensemble");
            });
        }
        if let Some(k) = remove {
            lfos.remove(k);
        }
        if ui.button(with_icon(ic::PLUS, "Ajouter un LFO")).on_hover_text("Faire osciller un réglage de plus").clicked() {
            // Le premier réglage qui n'a pas encore son LFO.
            let target = targets.iter().map(|t| &t.1).find(|t| !lfos.iter().any(|l| l.target == **t)).unwrap_or(&targets[0].1).clone();
            lfos.push(Lfo { target, ..Lfo::default() });
        }
        // Un LFO actif anime l'image : on redessine en continu.
        if lfos.iter().any(|l| l.on) {
            ui.ctx().request_repaint();
        }
    }
}

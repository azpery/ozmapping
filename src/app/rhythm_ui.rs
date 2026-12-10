//! Onglet Rythme : source audio, tempo tapé, réactions au rythme.

use super::*;

impl OzApp {
    /// Voyant de temps + bouton TAP (barre du haut).
    pub(super) fn tap_widget(&mut self, ui: &mut egui::Ui) {
        let pulse = self.rhythm.pulse;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
        let on = self.rhythm.active();
        let color = if on { ACCENT.gamma_multiply(0.25 + 0.75 * pulse.env) } else { theme::BORDER };
        ui.painter().circle_filled(rect.center(), 5.0, color);
        let label = match self.rhythm.source {
            rhythm::Source::Audio(_) | rhythm::Source::Output(_) if on => "SON".to_owned(),
            rhythm::Source::Manual => "MANUEL".to_owned(),
            _ => format!("{:.0} BPM", self.rhythm.tempo.bpm),
        };
        if ui
            .button(with_icon(ic::WAVES, &format!("TAP (T) · {label}")))
            .on_hover_text("Taper en rythme pour donner le tempo (T). Réglages dans l'onglet Rythme.")
            .clicked()
        {
            self.tap();
        }
    }

    pub(super) fn rhythm_ui(&mut self, ui: &mut egui::Ui) {
        if self.section().0 == 0 {
            self.rhythm_source_ui(ui);
        } else {
            self.rhythm_react_ui(ui);
        }
    }

    pub(super) fn rhythm_source_ui(&mut self, ui: &mut egui::Ui) {
        let current = match &self.rhythm.source {
            rhythm::Source::Off => "Aucune".to_owned(),
            rhythm::Source::Audio(None) => match &self.rhythm.input {
                Some(input) => format!("Par défaut ({})", input.device),
                None => "Entrée audio par défaut".to_owned(),
            },
            rhythm::Source::Audio(Some(n)) => n.clone(),
            rhythm::Source::Output(None) => match &self.rhythm.input {
                Some(input) => format!("Son de l'ordinateur ({})", input.device),
                None => "Son de l'ordinateur".to_owned(),
            },
            rhythm::Source::Output(Some(n)) => format!("Son de l'ordinateur ({n})"),
            rhythm::Source::Tempo => "Tempo tapé (BPM)".to_owned(),
            rhythm::Source::Manual => "Manuel (touche T)".to_owned(),
        };
        let mut chosen = None;
        let combo = egui::ComboBox::from_id_salt("rhythm_source").selected_text(current).width(220.0).show_ui(ui, |ui| {
            if ui.selectable_label(self.rhythm.source == rhythm::Source::Off, "Aucune").clicked() {
                chosen = Some(rhythm::Source::Off);
            }
            if ui.selectable_label(self.rhythm.source == rhythm::Source::Tempo, "Tempo tapé (BPM)").clicked() {
                chosen = Some(rhythm::Source::Tempo);
            }
            if ui
                .selectable_label(self.rhythm.source == rhythm::Source::Manual, "Manuel (touche T)")
                .on_hover_text("Chaque appui sur T donne une pulsation ; sans appui, plus rien ne bouge")
                .clicked()
            {
                chosen = Some(rhythm::Source::Manual);
            }
            ui.separator();
            if ui
                .selectable_label(self.rhythm.source == rhythm::Source::Output(None), with_icon(ic::SPEAKER_HIGH, "Son de l'ordinateur"))
                .on_hover_text("Ce que l'ordinateur joue sur sa sortie par défaut : lecteur de musique, logiciel de mix, navigateur…")
                .clicked()
            {
                chosen = Some(rhythm::Source::Output(None));
            }
            for name in rhythm::output_devices() {
                let source = rhythm::Source::Output(Some(name.clone()));
                if ui
                    .selectable_label(self.rhythm.source == source, with_icon(ic::SPEAKER_HIGH, &format!("Son de l'ordinateur : {name}")))
                    .on_hover_text("Ce que l'ordinateur joue sur cette sortie")
                    .clicked()
                {
                    chosen = Some(source);
                }
            }
            ui.separator();
            if ui.selectable_label(self.rhythm.source == rhythm::Source::Audio(None), "Entrée audio par défaut").clicked() {
                chosen = Some(rhythm::Source::Audio(None));
            }
            for name in rhythm::input_devices() {
                let source = rhythm::Source::Audio(Some(name.clone()));
                if ui.selectable_label(self.rhythm.source == source, &name).clicked() {
                    chosen = Some(source);
                }
            }
        });
        combo.response.on_hover_text(
            "Son de l'ordinateur : ce qu'il joue sur ses haut-parleurs ou sa carte son, sans câble (macOS 14.2 ou plus, \
             autorisation « Enregistrement audio du système » demandée la première fois ; Windows).\n\
             Entrée audio : micro ou entrée de la carte son.\nTempo : taper le rythme avec le bouton TAP ou la touche T.\nManuel : une pulsation à chaque appui sur T, rien sans appui.",
        );
        if let Some(source) = chosen {
            self.rhythm.set_source(source);
        }
        if let Some(e) = &self.rhythm.error {
            ui.colored_label(WARN, e);
        }
        if self.rhythm.source.is_sound() {
            ui.horizontal(|ui| {
                ui.label("Temps donnés par")
                    .on_hover_text("Bande du son qui donne les temps (réaction « Temps », AUTO, mix). Le kick, les médiums et les aigus ont en plus chacun leur réaction, dans l'onglet Réaction.");
                for band in rhythm::Band::ALL {
                    if ui
                        .selectable_label(self.rhythm.band == band, band.label())
                        .on_hover_text(band.description())
                        .clicked()
                    {
                        self.rhythm.set_band(band);
                    }
                }
            });
        }

        let pulse = self.rhythm.pulse;
        match self.rhythm.source {
            rhythm::Source::Audio(_) | rhythm::Source::Output(_) if self.rhythm.input.is_some() => {
                let bands = pulse.bands;
                // Niveau de chaque bande ; la pastille s'allume sur ses attaques.
                for (label, v, hit) in [
                    ("Intensité", pulse.level, pulse.env),
                    ("Kick", bands[0].level, bands[0].env),
                    ("Médiums", bands[1].level, bands[1].env),
                    ("Aigus", bands[2].level, bands[2].env),
                ] {
                    ui.horizontal(|ui| {
                        ui.add_sized([56.0, 14.0], egui::Label::new(egui::RichText::new(label).small().color(TEXT_WEAK)));
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.0, ACCENT.gamma_multiply(0.15 + 0.85 * hit));
                        ui.add(egui::ProgressBar::new(v).desired_height(8.0).fill(ACCENT.gamma_multiply(0.8)));
                    });
                }
            }
            rhythm::Source::Tempo => {
                ui.horizontal(|ui| {
                    if ui.add(theme::primary_button(with_icon(ic::WAVES, "TAP"))).on_hover_text("Touche T").clicked() {
                        self.tap();
                    }
                    let mut bpm = self.rhythm.tempo.bpm;
                    if ui.add(egui::DragValue::new(&mut bpm).range(30.0..=300.0).speed(0.2).max_decimals(1).suffix(" BPM")).changed() {
                        self.rhythm.tempo.set_bpm(bpm, self.clock());
                    }
                    if ui.small_button("÷2").clicked() {
                        let b = self.rhythm.tempo.bpm / 2.0;
                        self.rhythm.tempo.set_bpm(b, self.clock());
                    }
                    if ui.small_button("×2").clicked() {
                        let b = self.rhythm.tempo.bpm * 2.0;
                        self.rhythm.tempo.set_bpm(b, self.clock());
                    }
                });
            }
            rhythm::Source::Manual => {
                ui.horizontal(|ui| {
                    if ui.add(theme::primary_button(with_icon(ic::LIGHTNING, "PULSE"))).on_hover_text("Touche T").clicked() {
                        self.tap();
                    }
                    ui.label(
                        egui::RichText::new("Une pulsation par appui sur T ; sans appui, plus rien ne bouge.")
                            .small()
                            .color(TEXT_WEAK),
                    );
                });
            }
            _ => {}
        }
        if self.rhythm.source.is_sound() && self.rhythm.input.is_some() {
            self.rhythm_eq_ui(ui);
        }
        if self.rhythm.active() {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
            ui.painter().rect_filled(rect, 3.0, ACCENT.gamma_multiply(0.1 + 0.9 * pulse.env));
        }

    }

    /// Égaliseur : le spectre du son, avec les trois bandes (kick, médiums, aigus) dont on règle
    /// à la main les bords (à faire glisser) et la sensibilité.
    fn rhythm_eq_ui(&mut self, ui: &mut egui::Ui) {
        const BARS: usize = 72;
        const NAMES: [&str; 3] = ["Kick", "Médiums", "Aigus"];
        let colors = [ACCENT, WARN, Color32::from_rgb(90, 170, 255)];
        let (f_lo, f_hi) = rhythm::EQ_RANGE;
        let Some(input) = &self.rhythm.input else { return };
        let (samples, sample_rate) = input.spectrum_samples();
        let now = rhythm::spectrum(&samples, sample_rate, BARS, f_lo, f_hi);
        if self.eq_bars.len() != BARS {
            self.eq_bars = vec![0.0; BARS];
        }
        for (bar, v) in self.eq_bars.iter_mut().zip(&now) {
            *bar = v.max(*bar - 0.035);
        }
        let pulse = self.rhythm.pulse;
        let before = self.rhythm.eq;
        let mut eq = before;

        ui.add_space(6.0);
        family_title(ui, "Égaliseur");
        ui.label(
            egui::RichText::new(
                "Le spectre du son, des graves (à gauche) aux aigus. Faites glisser les bords d'une bande pour choisir ce que sa \
                 réaction écoute : pour le kick, serrez la bande sur la bosse qui saute à chaque coup de grosse caisse.",
            )
            .small()
            .color(TEXT_WEAK),
        );
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width().clamp(200.0, 560.0), 120.0), Sense::click_and_drag());
        let span = (f_hi / f_lo).ln();
        let x_of = |f: f32| rect.left() + (f.clamp(f_lo, f_hi) / f_lo).ln() / span * rect.width();
        let f_of = |x: f32| f_lo * (((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * span).exp();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, theme::WIDGET);
        // Bandes : zone colorée qui s'allume quand la bande frappe.
        for k in 0..3 {
            let band = Rect::from_min_max(egui::pos2(x_of(eq.bands[k].lo), rect.top()), egui::pos2(x_of(eq.bands[k].hi), rect.bottom()));
            painter.rect_filled(band, 0.0, colors[k].gamma_multiply(0.10 + 0.30 * pulse.bands[k].env));
            for x in [band.left(), band.right()] {
                painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], Stroke::new(1.5, colors[k]));
            }
            painter.text(band.center_top() + Vec2::new(0.0, 3.0), egui::Align2::CENTER_TOP, NAMES[k], egui::FontId::proportional(10.5), colors[k]);
        }
        // Spectre.
        let w = rect.width() / BARS as f32;
        for (b, v) in self.eq_bars.iter().enumerate() {
            let x = rect.left() + b as f32 * w;
            let h = v * (rect.height() - 26.0);
            let bar = Rect::from_min_max(egui::pos2(x + 0.5, rect.bottom() - 12.0 - h), egui::pos2(x + w - 0.5, rect.bottom() - 12.0));
            painter.rect_filled(bar, 1.0, TEXT.gamma_multiply(0.75));
        }
        for (f, name) in [(50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1000.0, "1k"), (2000.0, "2k"), (5000.0, "5k"), (10_000.0, "10k")] {
            painter.text(egui::pos2(x_of(f), rect.bottom() - 1.0), egui::Align2::CENTER_BOTTOM, name, egui::FontId::proportional(9.0), TEXT_WEAK);
        }
        // Bords à faire glisser : celui le plus proche du pointeur.
        let grabbed = ui.scope_id().with("eq_edge");
        let nearest = |x: f32, eq: &rhythm::Eq| {
            (0..6).map(|e| (e, (x_of(if e % 2 == 0 { eq.bands[e / 2].lo } else { eq.bands[e / 2].hi }) - x).abs())).min_by(|a, b| a.1.total_cmp(&b.1)).filter(|e| e.1 < 12.0)
        };
        if let Some(pos) = resp.hover_pos()
            && nearest(pos.x, &eq).is_some()
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if resp.drag_started()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let edge = nearest(pos.x, &eq).map(|e| e.0);
            ui.data_mut(|d| d.insert_temp(grabbed, edge));
        }
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(edge) = ui.data(|d| d.get_temp::<Option<usize>>(grabbed)).flatten()
        {
            let band = &mut eq.bands[edge / 2];
            let f = f_of(pos.x).round();
            if edge % 2 == 0 {
                band.lo = f.clamp(f_lo, band.hi / 1.25);
            } else {
                band.hi = f.clamp(band.lo * 1.25, f_hi);
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        // Réglages au chiffre près, et sensibilité de chaque bande.
        for k in 0..3 {
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, colors[k].gamma_multiply(0.2 + 0.8 * pulse.bands[k].env));
                ui.add_sized([54.0, 16.0], egui::Label::new(egui::RichText::new(NAMES[k]).color(colors[k])));
                let band = &mut eq.bands[k];
                let (max_lo, min_hi) = (band.hi / 1.25, band.lo * 1.25);
                ui.add(egui::DragValue::new(&mut band.lo).range(f_lo..=max_lo).speed(1.0).max_decimals(0).suffix(" Hz"));
                ui.label("–");
                ui.add(egui::DragValue::new(&mut band.hi).range(min_hi..=f_hi).speed(4.0).max_decimals(0).suffix(" Hz"));
                ui.spacing_mut().slider_width = 90.0;
                ui.add(
                    egui::Slider::new(&mut band.sens, 0.0..=1.0)
                        .text("Sensibilité")
                        .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
                        .custom_parser(|s| s.trim().trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0)),
                )
                .on_hover_text("Plus haut : des attaques plus faibles comptent. Plus bas : seulement les coups les plus francs.");
            });
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut eq.kick_lock, "Le kick ne réagit qu'au tempo").on_hover_text(
                "Une fois le tempo pris (trois ou quatre coups réguliers), seuls les coups qui tombent sur les temps comptent : la ligne \
                 de basse et les contretemps sont ignorés. À décocher si le kick n'est pas régulier : chaque coup sec compte alors.",
            );
            if eq != rhythm::Eq::default() && ui.button(with_icon(ic::ARROW_COUNTER_CLOCKWISE, "Réglages d'origine")).clicked() {
                eq = rhythm::Eq::default();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Tempo maximum");
            ui.add(egui::DragValue::new(&mut eq.max_bpm).range(80.0..=400.0).speed(1.0).max_decimals(0).suffix(" BPM")).on_hover_text(
                "Le kick donne le tempo, jamais plus vite que cette valeur : deux coups plus rapprochés ne comptent que pour un.",
            );
            let tempo = match self.rhythm.kick_bpm() {
                Some(bpm) => format!("Tempo du kick : {bpm:.0} BPM (suivi par les LFO calés sur le tempo)"),
                None => "Tempo du kick : en écoute…".to_owned(),
            };
            ui.label(egui::RichText::new(tempo).small().color(TEXT_WEAK));
        });
        if eq != before {
            self.rhythm.set_eq(eq);
        }
    }

    pub(super) fn rhythm_react_ui(&mut self, ui: &mut egui::Ui) {
        let sel = self.sel();
        let react = &mut self.project.layers[sel].react;
        if reset_button(ui, "Ne plus réagir au rythme", "Coupe toutes les réactions au rythme de ce calque", react.enabled) {
            react.enabled = false;
        }
        ui.toggle_value(&mut react.enabled, with_icon(ic::LIGHTNING, "Réagir au rythme"))
            .on_hover_text("Les effets de ce calque bougent avec le son ou le tempo");
        // Quatre réactions indépendantes : aux temps de la source, et à chaque bande du son.
        let pulse = self.rhythm.pulse;
        let slot = self.react_slot.min(3);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let tabs = [
                ("Temps", "Réaction aux temps de la source (bande choisie dans Source, tempo tapé ou touche T)", pulse.env),
                ("Kick", "Réaction aux seuls coups de grosse caisse", pulse.bands[0].env),
                ("Médiums", "Réaction aux médiums seulement : caisse claire, voix, synthés", pulse.bands[1].env),
                ("Aigus", "Réaction aux aigus seulement : charleston, cymbales", pulse.bands[2].env),
            ];
            for (k, (name, hover, env)) in tabs.into_iter().enumerate() {
                let used = if k == 0 { react.main().is_active() } else { react.slot(k).is_active() };
                let text = egui::RichText::new(name).strong().color(if used { TEXT } else { TEXT_WEAK });
                let resp = ui.selectable_label(slot == k, text).on_hover_text(hover);
                // Pastille : la bande frappe en ce moment (pleine si cette réaction a des réglages).
                let c = resp.rect.right_top() + Vec2::new(-4.0, 4.0);
                ui.painter().circle_filled(c, 2.5, ACCENT.gamma_multiply(if used { 0.25 + 0.75 * env } else { 0.5 * env }));
                if resp.clicked() {
                    self.react_slot = k;
                }
            }
        });
        let slot = self.react_slot.min(3);
        ui.label(
            egui::RichText::new(match slot {
                0 => "Sur chaque temps de la source.",
                1 => "Uniquement sur le kick : la ligne de basse et le reste du son ne déclenchent rien.",
                2 => "Uniquement sur les médiums, indépendamment du kick et des aigus.",
                _ => "Uniquement sur les aigus, indépendamment du kick et des médiums.",
            })
            .small()
            .color(TEXT_WEAK),
        );
        let mut band = react.slot(slot);
        let before = band;
        ui.label(egui::RichText::new("Réactions toutes prêtes").small().color(TEXT_WEAK));
        ui.horizontal_wrapped(|ui| {
            for (name, desc, preset) in rhythm::React::presets() {
                let on = react.enabled && band == preset.main();
                if ui.selectable_label(on, name).on_hover_text(desc).clicked() {
                    band = preset.main();
                    react.enabled = true;
                }
            }
            if slot > 0 && band.is_active() && ui.selectable_label(false, with_icon(ic::PROHIBIT, "Aucune")).clicked() {
                band = rhythm::BandReact::default();
            }
        });
        ui.add_space(4.0);
        ui.add_enabled_ui(react.enabled, |ui| {
            let r = &mut band;
            percent_slider(ui, &mut r.zoom, "Coup de zoom").on_hover_text("Zoom bref sur chaque temps");
            percent_slider(ui, &mut r.flash, "Flash").on_hover_text("Éclair de lumière sur chaque temps");
            percent_slider(ui, &mut r.shake, "Secousse RVB").on_hover_text("Décalage des couleurs sur les temps");
            percent_slider(ui, &mut r.drive, "Suit le volume")
                .on_hover_text("Ondes, liquide, tourbillon et saturation s'amplifient avec le volume de cette bande (avec le tempo : sur les temps)");
            fit_slider(
                ui,
                "Saut de teinte",
                egui::Slider::new(&mut r.hue, 0.0..=0.5)
                    .custom_formatter(|v, _| format!("{:.0}°", v * 360.0)),
            )
            .on_hover_text("La teinte tourne d'autant à chaque temps");
            percent_slider(ui, &mut r.invert, "Négatif").on_hover_text("Flash négatif sur chaque temps");
            percent_slider(ui, &mut r.gate, "Stroboscope")
                .on_hover_text("Noir entre les temps : l'image ne s'allume que sur le rythme");
            percent_slider(ui, &mut r.glitch, "Glitch").on_hover_text("L'image se casse en pixels sur chaque temps");
            percent_slider(ui, &mut r.shock, "Onde de choc").on_hover_text("Ondulation qui part sur chaque temps");
            percent_slider(ui, &mut r.kaleido, "Kaléido").on_hover_text("Le kaléidoscope s'ouvre sur chaque temps");
            fit_slider(
                ui,
                "Rotation par temps",
                egui::Slider::new(&mut r.spin, 0.0..=1.0)
                    .custom_formatter(|v, _| format!("{:.0}°", v * 90.0)),
            )
            .on_hover_text("L'image tourne d'autant à chaque temps, en glissant");
            ui.checkbox(&mut r.flip, "Miroir un temps sur deux");
        });
        if band != before {
            react.set_slot(slot, band);
        }
        ui.add_enabled_ui(react.enabled, |ui| {

            ui.add_space(4.0);
            ui.label(egui::RichText::new("Enchaînements sur les temps (0 = désactivé)").small().color(TEXT_WEAK));
            fit_slider(ui, "Effet AUTO tous les", egui::Slider::new(&mut react.auto_beats, 0..=32).suffix(" temps"))
                .on_hover_text("Remplace l'intervalle en secondes du mode AUTO (onglet Effets)");
            fit_slider(ui, "Coupe du mix tous les", egui::Slider::new(&mut react.mix_beats, 0..=32).suffix(" temps"))
                .on_hover_text("Remplace les durées de séquence du mix auto (onglet Mix)");
        });
        if self.rhythm.source == rhythm::Source::Manual {
            ui.label(
                egui::RichText::new("Mode manuel : AUTO et mix gardent leur durée en secondes ; T ne pilote que les réactions.")
                    .small()
                    .color(TEXT_WEAK),
            );
        }
        if self.react_slot > 1 && self.rhythm.active() && !self.rhythm.source.is_sound() {
            ui.label(egui::RichText::new("Médiums et aigus demandent un son (entrée audio ou son de l'ordinateur) comme source.").small().color(WARN));
        }
        if !self.rhythm.active() {
            ui.label(egui::RichText::new("Choisir une source du rythme (onglet Source) pour activer les réactions.").small().color(WARN));
        }
    }
}

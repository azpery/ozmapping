//! Mise en page : barre du haut, panneau des médias, pré-visualisation, panneau de droite.

use super::*;

impl OzApp {
    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal_top(|ui| {
            // Place réservée à droite pour la charge et les images/s ; les boutons passent
            // sur une deuxième ligne plutôt que de les recouvrir.
            const RIGHT_W: f32 = 230.0;
            let left_w = (ui.available_width() - RIGHT_W).max(240.0);
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, 0.0),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.set_max_width(left_w);
                    ui.label(egui::RichText::new(ic::PROJECTOR_SCREEN).size(22.0).color(ACCENT));
                    ui.label(egui::RichText::new("OZ Mapping").size(18.0).strong().color(TEXT));
                    ui.add_space(6.0);
                    ui.menu_button(with_icon(ic::FOLDER_OPEN, "Projet"), |ui| {
                        if ui.button(with_icon(ic::FILE_PLUS, &format!("Nouveau          {CMD}+N"))).clicked() {
                            ui.close();
                            self.new_project(&ctx);
                        }
                        if ui.button(with_icon(ic::FOLDER_OPEN, &format!("Ouvrir…           {CMD}+O"))).clicked() {
                            ui.close();
                            self.open_project(&ctx);
                        }
                        ui.separator();
                        if ui
                            .add_enabled(self.history.can_undo(), egui::Button::new(with_icon(ic::ARROW_COUNTER_CLOCKWISE, &format!("Annuler            {CMD}+Z"))))
                            .clicked()
                        {
                            ui.close();
                            self.undo(&ctx);
                        }
                        if ui
                            .add_enabled(self.history.can_redo(), egui::Button::new(with_icon(ic::ARROWS_CLOCKWISE, &format!("Rétablir     Maj+{CMD}+Z"))))
                            .clicked()
                        {
                            ui.close();
                            self.redo(&ctx);
                        }
                        ui.separator();
                        if ui.button(with_icon(ic::FLOPPY_DISK, &format!("Enregistrer       {CMD}+S"))).clicked() {
                            ui.close();
                            self.save(false);
                        }
                        if ui.button(with_icon(ic::FLOPPY_DISK, &format!("Enregistrer sous…  Maj+{CMD}+S"))).clicked() {
                            ui.close();
                            self.save(true);
                        }
                    });
                    ui.separator();
                    ui.toggle_value(&mut self.output_open, with_icon(ic::MONITOR, "Sortie"))
                        .on_hover_text("Ouvrir / fermer la fenêtre de sortie");
                    self.screen_menu(ui);
                    ui.separator();
                    self.tap_widget(ui);
                    let mut fs = self.output_fullscreen;
                    if ui
                        .toggle_value(&mut fs, with_icon(ic::CORNERS_OUT, "Plein écran"))
                        .on_hover_text("Sortie en plein écran (F)")
                        .changed()
                    {
                        self.set_fullscreen(&ctx, fs);
                    }
                    self.record_widget(ui);
                    self.net_widget(ui);
                    if ui
                        .selectable_label(self.settings_open, with_icon(ic::GEAR, "Paramètres"))
                        .on_hover_text("Paramètres vidéo de cette machine : définition des vidéos, qualité et fluidité des visuels")
                        .clicked()
                    {
                        self.settings_open = !self.settings_open;
                    }
                    ui.separator();
                    let bo = ui
                        .toggle_value(&mut self.blackout, with_icon(ic::MOON, "Blackout"))
                        .on_hover_text("Fondu au noir (B)");
                    if self.blackout {
                        bo.highlight();
                    }
                    let white = ui
                        .toggle_value(&mut self.white_screen, with_icon(ic::SUN, "Blanc"))
                        .on_hover_text("Projeter un écran blanc (W) : pour photographier l'image projetée ou régler le projecteur");
                    if self.white_screen {
                        white.highlight();
                    }
                    let bypass = ui
                        .toggle_value(&mut self.bypass_fx, with_icon(ic::PROHIBIT, "Sans effets"))
                        .on_hover_text("Affiche les vidéos sans aucun effet, sur tous les calques (E).\nLes réglages sont conservés.");
                    if self.bypass_fx {
                        bypass.highlight();
                    }
                    ui.toggle_value(&mut self.grid, with_icon(ic::GRID_FOUR, "Mire"))
                        .on_hover_text("Mire de calibration (G)");
                    if ui
                        .toggle_value(&mut self.edit_mapping, with_icon(ic::POLYGON, "Forme"))
                        .on_hover_text("Éditer la déformation ou le masque sur l'aperçu et la sortie (M)")
                        .clicked()
                        && self.edit_mapping
                    {
                        self.show_shape_tab(self.edit_target);
                    }
                    ui.separator();
                    ui.label(egui::RichText::new(ic::SUN).size(15.0)).on_hover_text("Luminosité générale (master)");
                    ui.add(egui::Slider::new(&mut self.project.master, 0.0..=1.0).show_value(false));
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(format!("{:.0} i/s", self.fps)).small().color(TEXT_WEAK))
                    .on_hover_text("Images par seconde de l'interface");
                ui.separator();
                let stats = *self.cpu.lock().unwrap();
                cpu_gauge(ui, stats);
            });
        });
    }

    pub(super) fn media_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            theme::section(ui, ic::FILM_STRIP, "Médias");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(with_icon(ic::PLUS, "Ajouter")).on_hover_text("Ajouter des vidéos ou des photos (ou glisser-déposer)").clicked()
                && let Some(files) = rfd::FileDialog::new()
                    .add_filter("Vidéos et photos", &[VIDEO_EXTENSIONS, crate::mask::IMAGE_EXTENSIONS].concat())
                    .add_filter("Vidéos", VIDEO_EXTENSIONS)
                    .add_filter("Photos", crate::mask::IMAGE_EXTENSIONS)
                    .add_filter("Tous les fichiers", &["*"])
                    .pick_files()
            {
                self.add_media(files);
            }
            if ui
                .button(with_icon(ic::FOLDER, "Dossier"))
                .on_hover_text("Ajouter un dossier par référence : ses vidéos et photos, sous-dossiers compris, apparaissent ici et suivent ce qu'on y dépose ou retire (rien n'est copié). On peut aussi glisser un dossier sur la fenêtre.")
                .clicked()
                && let Some(dir) = rfd::FileDialog::new().pick_folder()
            {
                self.add_media_folder(dir);
            }
            });
        });
        ui.label(
            egui::RichText::new("Clic : aperçu · Double-clic, lecture ou 1-9 : envoyer sur le calque")
                .small()
                .color(TEXT_WEAK),
        );
        ui.add_space(2.0);

        let media = self.project.media.clone();
        let cue_path = self.cue.as_ref().map(|c| c.path.clone());
        let mut to_cue = None;
        let mut to_launch = None;
        let mut to_remove = None;
        let mut to_toggle_mix = None;
        let mix_clips = self.project.layers[self.sel()].mix.clips.clone();
        egui::ScrollArea::vertical()
            .id_salt("media")
            .max_height(ui.available_height() * 0.5)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if media.is_empty() && self.project.media_folders.is_empty() {
                    theme::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.label(egui::RichText::new(ic::VIDEO).size(28.0).color(TEXT_WEAK));
                            ui.label(egui::RichText::new("Glissez-déposez vos vidéos et photos ici").color(TEXT_WEAK));
                            ui.label(egui::RichText::new("mp4, mov, webm… jpg, png, heic…").small().color(TEXT_WEAK));
                        });
                    });
                }
                for (i, path) in media.iter().enumerate() {
                    // Calques qui jouent ce média.
                    let on_layers: Vec<String> = self
                        .layers
                        .iter()
                        .enumerate()
                        .filter(|(_, rt)| rt.active().is_some_and(|p| p.path == *path))
                        .map(|(k, _)| format!("C{}", k + 1))
                        .collect();
                    let is_cue = cue_path.as_deref() == Some(path.as_path());
                    let in_mix = mix_clips.contains(path);
                    let thumb = self.thumbs.get(&ctx, path);

                    let playing = !on_layers.is_empty();
                    let row = theme::card()
                        .inner_margin(egui::Margin::same(6))
                        .stroke(Stroke::new(
                            1.0,
                            if is_cue { WARN } else if playing { ACCENT.gamma_multiply(0.6) } else { theme::BORDER },
                        ))
                        .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                        let size = Vec2::new(86.0, 48.0);
                        let img = match &thumb {
                            Some(t) => ui.add(
                                egui::Image::new(t)
                                    .fit_to_exact_size(size)
                                    .corner_radius(4.0)
                                    .sense(Sense::click_and_drag()),
                            ),
                            None => {
                                let (r, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                                ui.painter().rect_filled(r, 4.0, theme::WIDGET);
                                ui.painter().text(
                                    r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    if video::is_still_image(path) { ic::IMAGE } else { ic::FILM_SLATE },
                                    egui::FontId::proportional(18.0),
                                    TEXT_WEAK,
                                );
                                resp
                            }
                        };
                        if i < 9 {
                            // Numéro de raccourci clavier en pastille sur la miniature.
                            let badge = egui::Rect::from_min_size(img.rect.min + Vec2::splat(3.0), Vec2::splat(16.0));
                            ui.painter().rect_filled(badge, 4.0, Color32::from_black_alpha(170));
                            ui.painter().text(
                                badge.center(),
                                egui::Align2::CENTER_CENTER,
                                (i + 1).to_string(),
                                egui::FontId::proportional(10.5),
                                TEXT,
                            );
                        }
                        ui.vertical(|ui| {
                            let name = egui::RichText::new(file_name(path)).strong();
                            let name = if playing { name.color(ACCENT) } else { name.color(TEXT) };
                            let label = ui
                                .add(egui::Label::new(name).truncate().sense(Sense::click_and_drag()))
                                .on_hover_text(format!("{}\nGlisser vers une case du tableau pour en faire un preset", path.display()));
                            ui.horizontal(|ui| {
                                if ui
                                    .add(theme::primary_button(ic::PLAY).small())
                                    .on_hover_text("Envoyer sur le calque sélectionné")
                                    .clicked()
                                {
                                    to_launch = Some(i);
                                }
                                if playing {
                                    ui.label(
                                        egui::RichText::new(with_icon(ic::STACK, &on_layers.join(" ")))
                                            .small()
                                            .color(ACCENT),
                                    )
                                    .on_hover_text("Calques qui jouent ce média");
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .add(theme::icon_button(ic::TRASH).small().frame(false))
                                        .on_hover_text("Retirer de la liste")
                                        .clicked()
                                    {
                                        to_remove = Some(i);
                                    }
                                    let mix_icon = egui::RichText::new(ic::FILM_REEL)
                                        .color(if in_mix { ACCENT } else { TEXT_WEAK });
                                    if ui
                                        .add(egui::Button::new(mix_icon).small().frame(false))
                                        .on_hover_text(if in_mix {
                                            "Dans le mix auto du calque sélectionné (cliquer pour retirer)"
                                        } else {
                                            "Ajouter au mix auto du calque sélectionné"
                                        })
                                        .clicked()
                                    {
                                        to_toggle_mix = Some(i);
                                    }
                                });
                            });
                            label
                        })
                        .inner
                        .union(img)
                        })
                        .inner
                    });
                    let resp = row.inner;
                    // Glisser le média : on peut le déposer sur une case du tableau.
                    if resp.drag_started() {
                        egui::DragAndDrop::set_payload(&ctx, MediaDrag::File(path.clone()));
                    }
                    if resp.double_clicked() {
                        to_launch = Some(i);
                    } else if resp.clicked() {
                        to_cue = Some(i);
                    }
                }
                // Dossiers suivis, sous les médias ajoutés un par un.
                self.media_folders_ui(ui);
            });
        if let Some(i) = to_cue {
            self.cue_media(&ctx, &media[i]);
        }
        if let Some(i) = to_launch {
            self.launch_media(&ctx, i);
        }
        if let Some(i) = to_toggle_mix {
            let sel = self.sel();
            let clips = &mut self.project.layers[sel].mix.clips;
            if clips.contains(&media[i]) {
                clips.retain(|p| *p != media[i]);
            } else {
                clips.push(media[i].clone());
            }
        }
        if let Some(i) = to_remove {
            if cue_path.as_deref() == Some(media[i].as_path()) {
                self.cue = None;
            }
            self.project.media.remove(i);
        }

        ui.add_space(6.0);
        self.generated_media_ui(ui);
        ui.add_space(6.0);
        self.cue_ui(ui);
    }

    /// Visuels générés, présentés comme des médias : les favoris (visuels fournis et shaders),
    /// ou tous les visuels fournis. Clic : envoyer sur le calque ; à glisser vers un calque ou
    /// une case. Un visuel ou un shader glissé ici depuis l'onglet Visuels devient un favori.
    pub(super) fn generated_media_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let top = ui.cursor().top();
        theme::section(ui, ic::SUN, "Visuels générés");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.gen_show_all, false, with_icon(ic::HEART, "Favoris"))
                .on_hover_text("Vos visuels et shaders favoris");
            ui.selectable_value(&mut self.gen_show_all, true, "Tous").on_hover_text("Tous les visuels fournis avec l'app");
        });
        let palette = self.project.layers[self.sel()].generator.palette;
        let size = Vec2::new(70.0, 40.0);
        let mut launch = None;
        let mut favorite = None;
        let on_layers = |p: Pattern| -> Vec<String> {
            self.project.layers.iter().enumerate().filter(|(_, l)| l.generator.pattern == p).map(|(k, _)| format!("C{}", k + 1)).collect()
        };
        let favorites = &self.gen_favorites;
        let mut tile = |ui: &mut egui::Ui, p: Pattern| {
            let fav = favorites.contains(&p);
            let resp = pattern_tile(ui, size, p, palette, &on_layers(p));
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(&ctx, MediaDrag::Pattern(p));
            }
            if resp.clicked() {
                launch = Some(MediaDrag::Pattern(p));
            }
            resp.context_menu(|ui| {
                if ui.button(with_icon(ic::HEART, if fav { "Retirer des favoris" } else { "Ajouter aux favoris" })).clicked() {
                    favorite = Some(p);
                    ui.close();
                }
            });
        };
        let mut drawing = false;
        egui::ScrollArea::vertical().id_salt("generated").max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
            if !self.gen_show_all {
                if favorites.is_empty() {
                    ui.label(
                        egui::RichText::new(
                            "Aucun favori. Glissez ici un visuel ou un shader depuis l'onglet Visuels (ou clic droit, ou le cœur des shaders).",
                        )
                        .small()
                        .color(TEXT_WEAK),
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    for p in favorites.iter().copied() {
                        tile(ui, p);
                    }
                });
                return;
            }
            for (title, patterns) in Pattern::by_family() {
                family_title(ui, title);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    let has_chem = patterns.contains(&Pattern::Chemistry);
                    for p in patterns {
                        tile(ui, p);
                    }
                    // Avec la chimie de l'iPad : son dessin, à poser aussi sur une case.
                    if has_chem {
                        let on_layers: Vec<String> =
                            self.project.layers.iter().enumerate().filter(|(_, l)| l.sketch).map(|(k, _)| format!("C{}", k + 1)).collect();
                        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                        let painter = ui.painter();
                        paint_drawing_swatch(painter, rect);
                        let band = Rect::from_min_max(egui::pos2(rect.min.x, rect.max.y - 14.0), rect.max);
                        painter.rect_filled(band, 0.0, Color32::from_black_alpha(170));
                        painter.text(band.left_center() + Vec2::new(3.0, 0.0), egui::Align2::LEFT_CENTER, DRAWING_NAME, egui::FontId::proportional(10.0), TEXT);
                        let stroke = if !on_layers.is_empty() { Stroke::new(2.0, ACCENT) } else if resp.hovered() { Stroke::new(1.0, TEXT) } else { Stroke::new(1.0, theme::BORDER) };
                        painter.rect_stroke(rect, 4.0, stroke, egui::StrokeKind::Inside);
                        let mut hover = format!("{DRAWING_NAME}\nLe dessin fait sur l'iPad (traits et photos posées dedans), en direct. À glisser sur une case du tableau.");
                        if !on_layers.is_empty() {
                            hover.push_str(&format!("\nSur : {}", on_layers.join(" ")));
                        }
                        let resp = resp.on_hover_text(hover);
                        if resp.drag_started() {
                            egui::DragAndDrop::set_payload(&ctx, MediaDrag::Drawing);
                        }
                        if resp.clicked() {
                            drawing = true;
                        }
                    }
                });
            }
        });
        if drawing {
            launch = Some(MediaDrag::Drawing);
        }
        // Visuel ou shader glissé sur cette partie : il devient un favori.
        let zone = Rect::from_min_max(egui::pos2(ui.min_rect().left(), top), egui::pos2(ui.min_rect().right(), ui.cursor().top().max(top + 60.0)));
        let dragged = egui::DragAndDrop::payload::<MediaDrag>(&ctx).and_then(|m| match &*m {
            MediaDrag::Pattern(p) if !self.gen_favorites.contains(p) => Some(*p),
            _ => None,
        });
        if let Some(p) = dragged
            && ctx.pointer_interact_pos().is_some_and(|pos| zone.contains(pos))
        {
            ui.painter().rect_stroke(zone, 6.0, Stroke::new(2.0, WARN), egui::StrokeKind::Inside);
            ui.painter().text(zone.right_top() + Vec2::new(-6.0, 6.0), egui::Align2::RIGHT_TOP, with_icon(ic::HEART, "Ajouter aux favoris"), egui::FontId::proportional(11.0), WARN);
            if ui.input(|inp| inp.pointer.any_released()) {
                egui::DragAndDrop::clear_payload(&ctx);
                favorite = Some(p);
            }
        }
        if let Some(p) = favorite {
            self.toggle_favorite(p);
        }
        if let Some(m) = launch {
            let sel = self.sel();
            self.launch_any(&ctx, sel, &m);
        }
    }

    pub(super) fn cue_ui(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, ic::EYE, "Aperçu");
        let Some(cue) = &self.cue else {
            ui.label(
                egui::RichText::new("Cliquez sur un média pour le regarder ici, sans l'envoyer sur la sortie.")
                    .small()
                    .color(TEXT_WEAK),
            );
            return;
        };
        let w = ui.available_width();
        let aspect = cue.info.width as f32 / cue.info.height.max(1) as f32;
        let size = Vec2::new(w, (w / aspect).min(ui.available_height() * 0.6));
        match (&self.cue_tex, cue.has_frame()) {
            (Some(t), true) => {
                ui.add(
                    egui::Image::new(t)
                        .fit_to_exact_size(size)
                        .maintain_aspect_ratio(true)
                        .corner_radius(6.0),
                );
            }
            _ => {
                let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect_filled(r, 6.0, Color32::BLACK);
            }
        }
        ui.label(egui::RichText::new(file_name(&cue.path)).strong().color(TEXT));
        let details = if cue.info.still {
            format!("Photo  ·  {}×{}", cue.info.width, cue.info.height)
        } else {
            format!(
                "{}×{}  ·  {:.2} i/s  ·  {}",
                cue.info.width,
                cue.info.height,
                cue.info.fps,
                fmt_time(cue.info.duration)
            )
        };
        ui.label(egui::RichText::new(details).small().color(TEXT_WEAK));

        let path = cue.path.clone();
        let mut pos = cue.position() as f32;
        let duration = cue.info.duration;
        let paused = cue.is_paused();
        let mut send = false;
        let mut close = false;
        let mut toggle = false;
        let mut seek = None;
        ui.horizontal(|ui| {
            toggle = ui
                .add(theme::icon_button(if paused { ic::PLAY } else { ic::PAUSE }))
                .on_hover_text(if paused { "Lecture" } else { "Pause" })
                .clicked();
            if duration > 0.0 {
                let resp = ui.add(egui::Slider::new(&mut pos, 0.0..=duration as f32).show_value(false));
                ui.label(egui::RichText::new(fmt_time(pos as f64)).small().color(TEXT_WEAK));
                if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                    seek = Some(pos as f64);
                }
            }
        });
        ui.horizontal(|ui| {
            let target = &self.project.layers[self.sel()].name;
            send = ui
                .add(theme::primary_button(with_icon(ic::PAPER_PLANE_RIGHT, &format!("Envoyer sur « {target} »"))))
                .clicked();
            close = ui.add(theme::icon_button(ic::X)).on_hover_text("Fermer l'aperçu").clicked();
        });

        if toggle {
            cue.set_paused(!paused);
        }
        if let Some(t) = seek {
            cue.seek(t);
        }
        if send {
            let ctx = ui.ctx().clone();
            self.launch_on(&ctx, self.sel(), &path);
        }
        if close {
            self.cue = None;
        }
    }

    pub(super) fn right_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        // Réglages à gauche (largeur fixée : le panneau ne doit pas s'élargir), onglets collés au bord droit.
        const STRIP_W: f32 = 62.0;
        let content_w = (ui.available_width() - STRIP_W - 14.0).max(120.0);
        let h = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(Vec2::new(content_w, h), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(content_w);
                self.settings_pane(ui);
            });
            ui.separator();
            // Onglets latéraux : les grandes familles de réglages.
            ui.vertical(|ui| {
                ui.set_width(STRIP_W);
                let tab_h = ((ui.available_height() - 4.0) / RightTab::COUNT as f32 - ui.spacing().item_spacing.y).clamp(34.0, 50.0);
                for (tab, icon, name) in [
                    (RightTab::Effects, ic::SPARKLE, "Effets"),
                    (RightTab::Visuals, ic::SUN, "Visuels"),
                    (RightTab::Sketch, ic::PENCIL_SIMPLE, "Dessin"),
                    (RightTab::Camera, ic::VIDEO_CAMERA, "Caméra"),
                    (RightTab::Photo, ic::IMAGE, "Photo"),
                    (RightTab::Shape, ic::POLYGON, "Forme"),
                    (RightTab::Layout, ic::PROJECTOR_SCREEN, "Dispo."),
                    (RightTab::Mix, ic::FILM_REEL, "Mix"),
                    (RightTab::Rhythm, ic::WAVES, "Rythme"),
                    (RightTab::Leds, ic::LIGHTBULB, "LEDs"),
                    (RightTab::Dmx, ic::LIGHTNING, "DMX"),
                    (RightTab::Laser, ic::CROSSHAIR, "Laser"),
                    (RightTab::Midi, ic::SQUARES_FOUR, "MIDI"),
                ] {
                    if side_tab(ui, icon, name, self.right_tab == tab, tab_h).clicked() {
                        self.right_tab = tab;
                    }
                }
            });
        });
    }

    /// Contenu de l'onglet latéral choisi, avec ses onglets horizontaux.
    pub(super) fn settings_pane(&mut self, ui: &mut egui::Ui) {
        // Les LEDs ne dépendent pas du calque sélectionné.
        if !matches!(self.right_tab, RightTab::Leds | RightTab::Dmx | RightTab::Laser | RightTab::Midi | RightTab::Layout) {
            self.layer_badge(ui);
        }
        self.settings_body(ui);
    }

    fn layer_badge(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new(with_icon(ic::STACK, &self.project.layers[self.sel()].name))
                .color(ACCENT)
                .small(),
        )
        .on_hover_text("Calque sélectionné : les réglages ci-dessous s'appliquent à lui");
    }

    fn settings_body(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        // Onglets horizontaux : les sections de l'onglet latéral.
        let sections = self.right_tab.sections();
        if !sections.is_empty() {
            let current = &mut self.sub_tab[self.right_tab as usize];
            *current = (*current).min(sections.len() - 1);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for k in self.right_tab.section_order() {
                    let (icon, name) = &sections[k];
                    let text = egui::RichText::new(with_icon(icon, name)).size(13.0);
                    let text = if *current == k { text.strong().color(TEXT) } else { text.color(TEXT_WEAK) };
                    if ui.selectable_label(*current == k, text).clicked() {
                        *current = k;
                    }
                }
            });
            ui.separator();
        }
        let fx_tab = matches!(self.right_tab, RightTab::Effects | RightTab::Visuals | RightTab::Photo);
        if fx_tab {
            self.hidden_fx_banner(ui);
        }
        let sel = self.sel();
        let before = self.fx_target(sel);
        // Défilement horizontal en dernier recours : un réglage trop large reste dans
        // sa colonne au lieu d'élargir le panneau et de décaler tout son contenu.
        // Barre de défilement à côté du contenu (pas par-dessus) : les boutons alignés à droite
        // restent cliquables.
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        // La bibliothèque de shaders a sa propre liste défilante, à la hauteur du panneau : pas
        // de seconde barre autour d'elle.
        // Idem pour l'onglet LEDs > LEDs : page fixe, la liste et les réglages défilent chacun seul.
        let own_scroll = (self.right_tab == RightTab::Visuals && self.sub_tab[RightTab::Visuals as usize] == 8)
            || (self.right_tab == RightTab::Leds && self.sub_tab[RightTab::Leds as usize] == 1);
        let mut area = egui::ScrollArea::new([true, !own_scroll]).id_salt("right").auto_shrink([false, false]);
        // OZ_RIGHT_SCROLL=pixels : panneau tenu à cette hauteur de défilement (essais de l'interface).
        if let Some(y) = self.test_scroll {
            area = area.vertical_scroll_offset(y);
        }
        area.show(ui, |ui| match self.right_tab {
                RightTab::Effects => self.effects_ui(ui),
                RightTab::Visuals => self.generator_ui(ui),
                RightTab::Photo => self.photo_ui(ui),
                RightTab::Shape => self.shape_ui(ui),
                RightTab::Mix => self.mix_ui(ui),
                RightTab::Rhythm => self.rhythm_ui(ui),
                RightTab::Leds => self.leds_ui(ui),
                RightTab::Dmx => self.dmx_ui(ui),
                RightTab::Laser => self.laser_ui(ui),
                RightTab::Midi => self.midi_ui(ui),
                RightTab::Sketch => self.sketch_ui(ui),
                RightTab::Layout => self.layout_ui(ui),
                RightTab::Camera => self.camera_ui(ui),
            });
        // Un effet vient d'être choisi sur un calque qui ne se voit pas : on le signale.
        // (« Aucun » ne compte pas : retirer les effets d'un calque caché n'a rien d'étonnant.)
        if fx_tab && sel == self.sel() {
            let after = self.fx_target(sel);
            if after != before && after.0 != Effects::default() && self.hidden_reason(sel).is_some() {
                self.fx_hidden_alert = Some(sel);
            }
        }
    }
}

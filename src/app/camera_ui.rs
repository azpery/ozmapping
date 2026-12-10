//! Onglet « Caméra » : mapping par caméra. Une webcam, un iPhone (Caméra de continuité) ou la
//! caméra de l'iPad regarde la scène ; les éléments détectés sont colorés à leur place dans la
//! sortie, sur les calques reliés à la caméra.

use std::time::Duration;

use super::*;
use crate::camera::{self, CamSource, Capture, Status};
use crate::camtrack::{self, Average, Detect, Detection, Show, Style, Tracker};

/// Attente après un changement de la sortie (latence de la caméra et du projecteur), puis
/// durée pendant laquelle on moyenne les images.
const SETTLE_SECS: f64 = 0.9;
const SAMPLE_SECS: f64 = 0.5;
/// Sans image de l'iPad depuis ce délai, il est considéré comme déconnecté.
const IPAD_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Black,
    White,
}

/// Calage automatique en cours : sortie noire, puis blanche, la caméra regarde.
struct Calib {
    step: Step,
    since: f64,
    black: Average,
    white: Average,
}

/// Mémorisation du fond en cours.
struct Learn {
    since: f64,
    asked: bool,
}

#[derive(Default)]
pub(super) struct CameraRuntime {
    capture: Option<Capture>,
    tracker: Option<Tracker>,
    /// Caméras du système (None : pas encore listées), liste en cours en arrière-plan.
    devices: Option<Vec<String>>,
    devices_rx: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    /// Image des éléments colorés : source des calques reliés à la caméra.
    out_slot: crate::video::FrameSlot,
    out_uid: u64,
    det: Option<Arc<Detection>>,
    pixels: Vec<u8>,
    calib: Option<Calib>,
    learn: Option<Learn>,
    /// Aperçu de l'onglet : image de la caméra et éléments détectés (avec leur numéro d'image).
    cam_tex: Option<(egui::TextureHandle, u64)>,
    overlay_tex: Option<(egui::TextureHandle, u64)>,
    /// Coin du calage en cours de déplacement.
    drag: Option<usize>,
    message: Option<(String, bool)>,
}

impl CameraRuntime {
    /// Sortie forcée en noir (false) ou en blanc (true) pendant le calage et la mémorisation.
    pub(super) fn forced(&self, out: usize, setup: &camtrack::CamSetup) -> Option<bool> {
        if out != setup.output {
            return None;
        }
        if let Some(c) = &self.calib {
            return Some(c.step == Step::White);
        }
        self.learn.as_ref().filter(|_| setup.learn_dark).map(|_| false)
    }

    /// Un calque relié à la caméra a quelque chose à montrer.
    pub(super) fn has_picture(&self) -> bool {
        self.det.is_some() || self.capture.is_some()
    }
}

impl OzApp {
    /// Images de la caméra choisie (None : aucune).
    fn camera_input(&self) -> Option<(u64, crate::video::FrameSlot)> {
        match &self.project.camera.source {
            CamSource::None => None,
            CamSource::Device(_) => self.camera.capture.as_ref().map(Capture::source),
            CamSource::Ipad => Some(camera::remote_source()),
        }
    }

    /// Calques reliés à la caméra et visibles.
    fn camera_layers_shown(&self) -> bool {
        let p = &self.project;
        (0..p.layers.len()).any(|i| p.layers[i].camera && p.layer_visible(i) && p.layer_opacity(i) > 0.0)
    }

    /// Le serveur de l'iPad doit tourner pour recevoir sa caméra.
    pub(super) fn camera_wants_server(&self) -> bool {
        self.project.camera.source == CamSource::Ipad && (self.right_tab == RightTab::Camera || self.camera_layers_shown())
    }

    /// Sortie dont les proportions servent à la carte des éléments : celle du premier calque
    /// relié à la caméra, sinon celle du calage.
    fn camera_output(&self) -> usize {
        let n = self.project.outputs.len().max(1);
        self.project.layers.iter().find(|l| l.camera).map_or(self.project.camera.output, |l| l.output).min(n - 1)
    }

    /// Source des calques reliés à la caméra : (image, alpha prémultiplié).
    pub(super) fn camera_source(&mut self) -> Option<(SourceRef, bool)> {
        match self.project.camera.show {
            Show::Camera => self.camera_input().map(|(key, frame)| (SourceRef { key, frame }, false)),
            Show::Elements => {
                self.camera.det.as_ref()?;
                if self.camera.out_uid == 0 {
                    self.camera.out_uid = crate::video::new_source_uid();
                }
                Some((SourceRef { key: self.camera.out_uid, frame: self.camera.out_slot.clone() }, true))
            }
        }
    }

    pub(super) fn camera_tick(&mut self, ctx: &egui::Context) {
        let tab = self.right_tab == RightTab::Camera;
        let shown = self.camera_layers_shown();
        let busy = self.camera.calib.is_some() || self.camera.learn.is_some();
        let wanted = self.project.camera.source != CamSource::None && (tab || shown || busy);

        // Liste des caméras (ffmpeg met un moment à répondre : en arrière-plan).
        if let Some(rx) = &self.camera.devices_rx {
            if let Ok(list) = rx.try_recv() {
                self.camera.devices = Some(list);
                self.camera.devices_rx = None;
            }
        }
        if tab && self.camera.devices.is_none() && self.camera.devices_rx.is_none() {
            self.camera_refresh_devices(ctx);
        }

        // Caméra du système : lancée tant qu'on en a besoin.
        let device = match &self.project.camera.source {
            CamSource::Device(name) if wanted => Some(name.clone()),
            _ => None,
        };
        if self.camera.capture.as_ref().map(|c| c.name().to_string()) != device {
            self.camera.capture = device.map(|name| {
                let repaint = ctx.clone();
                Capture::start(&name, move || repaint.request_repaint())
            });
        }

        // Détection : pour les calques qui montrent les éléments, l'aperçu de l'onglet, le fond.
        let need_tracker = wanted && (tab || self.camera.learn.is_some() || shown && self.project.camera.show == Show::Elements);
        if !need_tracker {
            self.camera.tracker = None;
            if !wanted {
                self.camera.det = None;
            }
        } else {
            let out = self.camera_output();
            let size = self.out_size(out);
            let params = camtrack::Params { setup: self.project.camera.clone(), aspect: size.x / size.y.max(1.0) };
            let input = self.camera_input().map(|s| s.1);
            match &self.camera.tracker {
                Some(t) => t.set_params(params),
                None => {
                    let repaint = ctx.clone();
                    self.camera.tracker = Some(Tracker::start(params, move || repaint.request_repaint()));
                }
            }
            if let Some(t) = &self.camera.tracker {
                t.set_input(input);
                self.camera.det = t.result().1;
            }
        }

        self.camera_learn_tick(ctx);
        self.camera_calib_tick(ctx);

        // Couleurs des éléments, à chaque image (animations au tempo).
        if shown && self.project.camera.show == Show::Elements {
            if let Some(det) = self.camera.det.clone() {
                let setup = &self.project.camera;
                let now = self.clock();
                let phase = if setup.fx.sync { self.rhythm.tempo.beat_at(now) } else { now } * f64::from(setup.fx.speed.max(0.01));
                let sound = if self.rhythm.active() { self.rhythm.pulse.level } else { 0.0 };
                let lights = camtrack::lights(&det, &setup.fx, phase, sound);
                let mut pixels = std::mem::take(&mut self.camera.pixels);
                camtrack::colorize(&det, setup.style, setup.fill_level, &lights, &mut pixels);
                let mut slot = self.camera.out_slot.lock().unwrap();
                let recycled = slot.take().map(|f| f.data).unwrap_or_default();
                *slot = Some(crate::video::Frame { data: pixels, width: det.w as u32, height: det.h as u32, id: crate::video::new_frame_id() });
                drop(slot);
                self.camera.pixels = recycled;
                if setup.fx.kind != crate::group_fx::GroupFx::Off {
                    ctx.request_repaint();
                }
            }
        }
    }

    fn camera_refresh_devices(&mut self, ctx: &egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(camera::list_devices());
            repaint.request_repaint();
        });
        self.camera.devices_rx = Some(rx);
    }

    fn camera_learn_tick(&mut self, ctx: &egui::Context) {
        let Some(learn) = &mut self.camera.learn else { return };
        ctx.request_repaint();
        let now = self.start.elapsed().as_secs_f64();
        let Some(tracker) = &self.camera.tracker else {
            if now - learn.since > 3.0 {
                self.camera.learn = None;
                self.camera.message = Some(("Pas d'image de la caméra : fond non mémorisé".into(), true));
            }
            return;
        };
        let settle = if self.project.camera.learn_dark { SETTLE_SECS } else { 0.0 };
        if !learn.asked {
            if now - learn.since >= settle {
                tracker.learn_background();
                learn.asked = true;
            }
        } else if !tracker.learning() {
            self.camera.learn = None;
            self.camera.message = Some(("Fond mémorisé : tout ce qui arrive maintenant est détecté".into(), false));
        } else if now - learn.since > settle + 6.0 {
            // La caméra ne donne plus d'images.
            self.camera.learn = None;
            self.camera.message = Some(("La caméra ne répond pas : fond non mémorisé".into(), true));
        }
    }

    fn camera_calib_tick(&mut self, ctx: &egui::Context) {
        if self.camera.calib.is_none() {
            return;
        }
        ctx.request_repaint();
        let now = self.start.elapsed().as_secs_f64();
        let input = self.camera_input();
        let Some(c) = &mut self.camera.calib else { return };
        let elapsed = now - c.since;
        if elapsed < SETTLE_SECS {
            return;
        }
        if let Some((_, slot)) = &input {
            if let Some(f) = slot.lock().unwrap().as_ref() {
                match c.step {
                    Step::Black => c.black.add(f),
                    Step::White => c.white.add(f),
                }
            }
        }
        if elapsed < SETTLE_SECS + SAMPLE_SECS {
            return;
        }
        match c.step {
            Step::Black => {
                c.step = Step::White;
                c.since = now;
            }
            Step::White => {
                let found = camtrack::find_projection(&c.black, &c.white);
                let no_image = c.white.count == 0;
                self.camera.calib = None;
                self.camera.message = Some(match found {
                    Some(q) => {
                        self.project.camera.corners = q;
                        self.project.camera.calibrated = true;
                        // Nouveau cadre : le fond mémorisé reste valable (la caméra n'a pas bougé).
                        ("Calage fait : l'image projetée est repérée".into(), false)
                    }
                    None if no_image => ("Pas d'image de la caméra pendant le calage".into(), true),
                    None => (
                        "Image projetée introuvable : la caméra voit-elle la projection ? Placez les 4 coins à la main sur l'aperçu."
                            .into(),
                        true,
                    ),
                });
            }
        }
    }

    // ------------------------------------------------------------------ interface

    pub(super) fn camera_ui(&mut self, ui: &mut egui::Ui) {
        match self.section().0 {
            0 => self.camera_source_ui(ui),
            1 => self.camera_calib_ui(ui),
            2 => self.camera_detect_ui(ui),
            _ => self.camera_colors_ui(ui),
        }
        if let Some((text, error)) = &self.camera.message {
            ui.add_space(6.0);
            let color = if *error { theme::WARN } else { ACCENT };
            if ui.label(egui::RichText::new(text).small().color(color)).on_hover_text("Clic : effacer").clicked() {
                self.camera.message = None;
            }
        }
    }

    fn camera_source_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(with_icon(ic::VIDEO_CAMERA, "Mapping par caméra")).strong().color(TEXT));
        ui.label(
            egui::RichText::new(
                "Une caméra regarde la scène : les objets et les personnes sont détectés en direct et colorés \
                 à leur place exacte. Un iPhone posé près du Mac apparaît dans la liste (Caméra de continuité).",
            )
            .small()
            .color(TEXT_WEAK),
        );
        ui.add_space(6.0);

        let mut source = self.project.camera.source.clone();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("camera_source")
                .selected_text(source.label())
                .width((ui.available_width() - 40.0).max(120.0))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut source, CamSource::None, "Aucune");
                    match &self.camera.devices {
                        Some(list) => {
                            for name in list {
                                ui.selectable_value(&mut source, CamSource::Device(name.clone()), with_icon(ic::WEBCAM, name));
                            }
                            if list.is_empty() {
                                ui.label(egui::RichText::new("Aucune caméra trouvée").small().color(TEXT_WEAK));
                            }
                        }
                        None => {
                            ui.label(egui::RichText::new("Recherche des caméras…").small().color(TEXT_WEAK));
                        }
                    }
                    ui.selectable_value(&mut source, CamSource::Ipad, with_icon(ic::WIFI_HIGH, "iPad (app OZ Mapping)"));
                });
            if ui
                .add(theme::icon_button(ic::ARROWS_CLOCKWISE).small())
                .on_hover_text("Chercher à nouveau les caméras (caméra branchée, iPhone approché)")
                .clicked()
            {
                self.camera.devices = None;
                let ctx = ui.ctx().clone();
                self.camera_refresh_devices(&ctx);
            }
        });
        if source != self.project.camera.source {
            // Autre caméra : le fond et le calage ne correspondent plus.
            self.project.camera.source = source;
            self.camera.tracker = None;
            self.camera.det = None;
        }
        self.camera_status_ui(ui);
        if self.project.camera.source == CamSource::None {
            return;
        }
        ui.add_space(4.0);
        self.camera_preview(ui, false);

        // Calque qui affiche la caméra.
        ui.add_space(8.0);
        let i = self.sel();
        let name = self.project.layers[i].name.clone();
        let mut on = self.project.layers[i].camera;
        if ui.checkbox(&mut on, format!("Le calque « {name} » affiche la caméra")).changed() {
            self.project.layers[i].camera = on;
            if on {
                self.project.layers[i].sketch = false;
            }
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Il montre").small().color(TEXT_WEAK));
            ui.selectable_value(&mut self.project.camera.show, Show::Elements, "Les éléments colorés");
            ui.selectable_value(&mut self.project.camera.show, Show::Camera, "L'image de la caméra");
        });
        let others: Vec<String> =
            self.project.layers.iter().enumerate().filter(|(k, l)| *k != i && l.camera).map(|(_, l)| l.name.clone()).collect();
        if !others.is_empty() {
            ui.label(egui::RichText::new(format!("Aussi sur : {}", others.join(", "))).small().color(TEXT_WEAK));
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(
                "Étapes : 1. Calage (repérer l'image projetée) · 2. Détection (mémoriser la scène vide) · 3. Couleurs.",
            )
            .small()
            .color(TEXT_WEAK),
        );
    }

    fn camera_status_ui(&mut self, ui: &mut egui::Ui) {
        let (text, color) = match &self.project.camera.source {
            CamSource::None => return,
            CamSource::Device(_) => match self.camera.capture.as_ref().map(Capture::status) {
                None => ("En attente".to_string(), TEXT_WEAK),
                Some(Status::Starting) => ("Ouverture de la caméra…".to_string(), TEXT_WEAK),
                Some(Status::Running) => ("Caméra active".to_string(), ACCENT),
                Some(Status::Failed(e)) => (e, theme::WARN),
            },
            CamSource::Ipad => match camera::remote_age() {
                Some(age) if age < IPAD_TIMEOUT => ("Caméra de l'iPad reçue".to_string(), ACCENT),
                _ => (
                    "En attente de l'iPad : dans l'app OZ Mapping (même Wi-Fi), ouvrez Caméra et lancez l'envoi.".to_string(),
                    TEXT_WEAK,
                ),
            },
        };
        ui.label(egui::RichText::new(text).small().color(color));
        if let Some(t) = &self.camera.tracker {
            if let Some(e) = t.error() {
                ui.label(egui::RichText::new(format!("Détection : {e}")).small().color(theme::WARN));
            }
        }
    }

    /// Aperçu de la caméra, avec les éléments détectés et le cadre de l'image projetée
    /// (coins déplaçables quand `edit` est vrai).
    fn camera_preview(&mut self, ui: &mut egui::Ui, edit: bool) {
        let ctx = ui.ctx().clone();
        let Some((_, slot)) = self.camera_input() else { return };
        let mut size = None;
        {
            let frame = slot.lock().unwrap();
            if let Some(f) = frame.as_ref() {
                size = Some((f.width, f.height));
                if self.camera.cam_tex.as_ref().is_none_or(|t| t.1 != f.id) {
                    let image = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.data);
                    match &mut self.camera.cam_tex {
                        Some((t, id)) => {
                            t.set(image, egui::TextureOptions::LINEAR);
                            *id = f.id;
                        }
                        None => self.camera.cam_tex = Some((ctx.load_texture("camera", image, egui::TextureOptions::LINEAR), f.id)),
                    }
                }
            }
        }
        let Some((fw, fh)) = size else {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui.available_width() * 9.0 / 16.0), Sense::hover());
            ui.painter().rect_filled(rect, 4.0, CARD);
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "Pas encore d'image", egui::FontId::proportional(13.0), TEXT_WEAK);
            return;
        };
        if let Some(det) = &self.camera.det {
            if self.camera.overlay_tex.as_ref().is_none_or(|t| t.1 != det.frame_id) {
                let (w, h, px) = &det.overlay;
                let image = egui::ColorImage::from_rgba_unmultiplied([*w, *h], px);
                match &mut self.camera.overlay_tex {
                    Some((t, id)) => {
                        t.set(image, egui::TextureOptions::LINEAR);
                        *id = det.frame_id;
                    }
                    None => self.camera.overlay_tex = Some((ctx.load_texture("camera-overlay", image, egui::TextureOptions::LINEAR), det.frame_id)),
                }
            }
        }
        let w = ui.available_width();
        let h = (w * fh as f32 / fw.max(1) as f32).min(480.0);
        let w = h * fw as f32 / fh.max(1) as f32;
        let (rect, response) = ui.allocate_exact_size(Vec2::new(w, h), if edit { Sense::click_and_drag() } else { Sense::hover() });
        let painter = ui.painter_at(rect);
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        if let Some((t, _)) = &self.camera.cam_tex {
            painter.image(t.id(), rect, uv, Color32::WHITE);
        }
        if let (Some((t, _)), true) = (&self.camera.overlay_tex, self.camera.det.is_some()) {
            painter.image(t.id(), rect, uv, Color32::WHITE);
        }
        // Cadre de l'image projetée.
        let setup = &mut self.project.camera;
        let to_screen = |p: [f32; 2]| rect.min + Vec2::new(p[0] * rect.width(), p[1] * rect.height());
        if setup.calibrated || edit {
            let corners = if setup.calibrated { setup.corners } else { camtrack::FULL_FRAME };
            let pts: Vec<egui::Pos2> = corners.iter().map(|&c| to_screen(c)).collect();
            painter.add(egui::Shape::closed_line(pts.clone(), Stroke::new(1.5, ACCENT)));
            if edit {
                for (k, p) in pts.iter().enumerate() {
                    let hot = self.camera.drag == Some(k);
                    painter.circle(*p, if hot { 8.0 } else { 6.0 }, ACCENT.gamma_multiply(0.35), Stroke::new(1.5, ACCENT));
                    let label = ["HG", "HD", "BD", "BG"][k];
                    painter.text(*p + Vec2::new(10.0, -10.0), egui::Align2::LEFT_BOTTOM, label, egui::FontId::proportional(11.0), ACCENT);
                }
                if response.drag_started() {
                    if let Some(at) = response.interact_pointer_pos() {
                        self.camera.drag = pts
                            .iter()
                            .enumerate()
                            .map(|(k, p)| (k, p.distance(at)))
                            .filter(|&(_, d)| d < 24.0)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(k, _)| k);
                    }
                }
                if let (Some(k), Some(at)) = (self.camera.drag, response.interact_pointer_pos()) {
                    if response.dragged() {
                        if !setup.calibrated {
                            setup.corners = camtrack::FULL_FRAME;
                            setup.calibrated = true;
                        }
                        setup.corners[k] = [
                            ((at.x - rect.min.x) / rect.width()).clamp(0.0, 1.0),
                            ((at.y - rect.min.y) / rect.height()).clamp(0.0, 1.0),
                        ];
                    }
                }
                if response.drag_stopped() {
                    self.camera.drag = None;
                }
            }
        }
        if let Some(det) = &self.camera.det {
            let n = det.elements.len();
            let text = match n {
                0 => "Aucun élément".to_string(),
                1 => "1 élément".to_string(),
                n => format!("{n} éléments"),
            };
            let cost = self.camera.tracker.as_ref().map_or(0, Tracker::cost_ms);
            painter.text(
                rect.left_bottom() + Vec2::new(6.0, -6.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{text} · {cost} ms"),
                egui::FontId::proportional(11.0),
                Color32::WHITE,
            );
        }
    }

    fn camera_calib_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(with_icon(ic::FRAME_CORNERS, "Où est l'image projetée ?")).strong().color(TEXT));
        ui.label(
            egui::RichText::new(
                "La caméra doit voir toute la projection. « Caler » projette du noir puis du blanc sur la sortie \
                 choisie et repère la zone éclairée. On peut ensuite déplacer les 4 coins à la main.",
            )
            .small()
            .color(TEXT_WEAK),
        );
        ui.add_space(4.0);
        if self.project.outputs.len() > 1 {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Sortie").small().color(TEXT_WEAK));
                for (k, o) in self.project.outputs.iter().enumerate() {
                    ui.selectable_value(&mut self.project.camera.output, k, &o.name);
                }
            });
        }
        let calibrating = self.camera.calib.is_some();
        ui.horizontal(|ui| {
            let ready = self.camera_input().is_some() && !calibrating && self.camera.learn.is_none();
            if ui
                .add_enabled(ready, theme::primary_button(with_icon(ic::CROSSHAIR, if calibrating { "Calage…" } else { "Caler" })))
                .on_hover_text("Projette du noir puis du blanc (environ 3 s) et repère l'image projetée")
                .clicked()
            {
                self.camera.message = None;
                self.camera.calib = Some(Calib {
                    step: Step::Black,
                    since: self.start.elapsed().as_secs_f64(),
                    black: Average::default(),
                    white: Average::default(),
                });
            }
            if ui
                .add_enabled(self.project.camera.calibrated, egui::Button::new("Toute l'image"))
                .on_hover_text("Oublier le calage : toute l'image de la caméra correspond à toute la sortie")
                .clicked()
            {
                self.project.camera.calibrated = false;
                self.project.camera.corners = camtrack::FULL_FRAME;
            }
        });
        ui.add_space(4.0);
        self.camera_preview(ui, true);
        ui.label(
            egui::RichText::new("Glissez les coins (HG : haut-gauche de la sortie…) sur les coins de l'image projetée.")
                .small()
                .color(TEXT_WEAK),
        );
    }

    fn camera_detect_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(with_icon(ic::MAGIC_WAND, "Que détecter ?")).strong().color(TEXT));
        let setup = &mut self.project.camera;
        for d in Detect::ALL {
            ui.radio_value(&mut setup.detect, d, d.label()).on_hover_text(d.description());
        }
        ui.label(egui::RichText::new(setup.detect.description()).small().color(TEXT_WEAK));
        ui.add_space(4.0);
        if setup.detect == Detect::Background {
            let has = self.camera.tracker.as_ref().is_some_and(Tracker::has_background);
            let learning = self.camera.learn.is_some();
            ui.horizontal(|ui| {
                let ready = self.camera.tracker.is_some() && !learning && self.camera.calib.is_none();
                if ui
                    .add_enabled(ready, theme::primary_button(with_icon(ic::CAMERA, if learning { "Mémorisation…" } else { "Mémoriser le fond" })))
                    .on_hover_text("Videz la scène, puis cliquez : la caméra prend la scène vide comme référence")
                    .clicked()
                {
                    self.camera.message = None;
                    self.camera.learn = Some(Learn { since: self.start.elapsed().as_secs_f64(), asked: false });
                }
                let (text, color) = if has { ("Fond mémorisé", ACCENT) } else { ("Pas encore de fond", theme::WARN) };
                ui.label(egui::RichText::new(text).small().color(color));
            });
            let setup = &mut self.project.camera;
            ui.checkbox(&mut setup.learn_dark, "Éteindre la sortie pendant la mémorisation")
                .on_hover_text("Le fond est pris sans projection : la même lumière que là où rien n'est coloré pendant le spectacle");
            ui.checkbox(&mut setup.adapt, "Suivre les changements de lumière")
                .on_hover_text("Le fond s'ajuste lentement là où rien n'est détecté (lumière du jour, projecteurs)");
        }
        let setup = &mut self.project.camera;
        ui.add_space(4.0);
        fx_slider(ui, "Sensibilité", &mut setup.sensitivity, 0.0..=1.0, 0.5);
        let mut min = setup.min_size * 100.0;
        if ui
            .horizontal(|ui| {
                fit_slider(
                    ui,
                    "Taille minimale",
                    egui::Slider::new(&mut min, 0.05..=10.0).logarithmic(true).suffix(" %").max_decimals(2),
                )
            })
            .inner
            .on_hover_text("Plus petit élément gardé, en pourcentage de l'image de la caméra")
            .changed()
        {
            setup.min_size = min / 100.0;
        }
        ui.horizontal(|ui| {
            fit_slider(ui, "Éléments au plus", egui::Slider::new(&mut setup.max_elements, 1..=camtrack::MAX_ELEMENTS))
        });
        fx_slider(ui, "Lissage", &mut setup.smooth, 0.0..=0.95, 0.5);
        let mut margin = setup.margin * 100.0;
        if ui
            .horizontal(|ui| fit_slider(ui, "Marge", egui::Slider::new(&mut margin, -3.0..=3.0).suffix(" %").max_decimals(1)))
            .inner
            .on_hover_text(
                "Négatif : éléments un peu rétrécis. La lumière projetée qui déborde sur le fond n'est alors \
                 pas prise pour un objet (conseillé). Positif : éléments élargis.",
            )
            .changed()
        {
            setup.margin = margin / 100.0;
        }
        fx_slider(ui, "Bords doux", &mut setup.softness, 0.0..=1.0, 0.3);
        ui.checkbox(&mut setup.fill_holes, "Boucher les trous des éléments");
        ui.add_space(4.0);
        self.camera_preview(ui, false);
        ui.label(
            egui::RichText::new(
                "Astuce : la caméra voit aussi ce qui est projeté. Gardez une marge négative, évitez de projeter \
                 autre chose sur le fond, ou utilisez une caméra infrarouge.",
            )
            .small()
            .color(TEXT_WEAK),
        );
    }

    fn camera_colors_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(with_icon(ic::PALETTE, "Couleurs des éléments")).strong().color(TEXT));
        ui.label(
            egui::RichText::new(
                "Chaque élément garde sa couleur tant qu'il est suivi. Les animations le parcourent de gauche à \
                 droite ; les effets du calque s'ajoutent.",
            )
            .small()
            .color(TEXT_WEAK),
        );
        let setup = &mut self.project.camera;
        ui.horizontal(|ui| {
            for s in Style::ALL {
                ui.selectable_value(&mut setup.style, s, s.label());
            }
        });
        if setup.style != Style::Fill {
            let mut w = setup.outline * 100.0;
            if ui
                .horizontal(|ui| fit_slider(ui, "Épaisseur du contour", egui::Slider::new(&mut w, 0.2..=8.0).suffix(" %").max_decimals(1)))
                .inner
                .changed()
            {
                setup.outline = w / 100.0;
            }
        }
        if setup.style == Style::Both {
            percent_slider(ui, &mut setup.fill_level, "Intérieur");
        }
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Animation").small().color(TEXT_WEAK));
        super::layers::group_fx_ui(ui, &mut setup.fx, u32::MAX, true);
        if setup.show == Show::Camera {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Les calques montrent l'image de la caméra (onglet Caméra) : ces couleurs ne s'y voient pas.")
                    .small()
                    .color(theme::WARN),
            );
        }
    }
}

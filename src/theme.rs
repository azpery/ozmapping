//! Apparence de l'interface : palette, police d'icônes, espacements et petits composants.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke, TextStyle};

pub use crate::surface::ACCENT;

pub const BG: Color32 = Color32::from_rgb(13, 15, 19);
pub const PANEL: Color32 = Color32::from_rgb(21, 24, 30);
pub const CARD: Color32 = Color32::from_rgb(27, 31, 38);
pub const WIDGET: Color32 = Color32::from_rgb(36, 41, 50);
pub const WIDGET_HOVER: Color32 = Color32::from_rgb(46, 52, 63);
pub const WIDGET_ACTIVE: Color32 = Color32::from_rgb(56, 64, 78);
pub const BORDER: Color32 = Color32::from_rgb(40, 45, 55);
pub const TEXT: Color32 = Color32::from_rgb(222, 226, 233);
pub const TEXT_WEAK: Color32 = Color32::from_rgb(132, 140, 154);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(26, 92, 64);
pub const WARN: Color32 = Color32::from_rgb(255, 170, 60);
pub const DANGER: Color32 = Color32::from_rgb(255, 95, 95);

pub fn apply(ctx: &egui::Context) {
    // Police d'icônes Phosphor en repli : les icônes s'utilisent directement dans le texte.
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "phosphor".into(),
        Arc::new(FontData::from_static(include_bytes!("../assets/Phosphor.ttf")).tweak(egui::FontTweak {
            y_offset_factor: 0.08,
            ..Default::default()
        })),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("phosphor".into());
    }
    // Flèches (→ ← ↔ ↑ ↓) : les polices d'egui ne les ont pas, et nos libellés s'en servent
    // (« Balayage bas → haut », « Gauche ↔ droite ») : sans elles, un carré vide. La police de
    // symboles du système les fournit, en tout dernier recours : rien d'autre ne change.
    const SYMBOLS: [&str; 3] = ["/System/Library/Fonts/Apple Symbols.ttf", "C:\\Windows\\Fonts\\seguisym.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"];
    if let Some(bytes) = SYMBOLS.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert("symbols".into(), Arc::new(FontData::from_owned(bytes)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("symbols".into());
        }
    }
    ctx.set_fonts(fonts);

    // Toujours sombre, quel que soit le thème de Windows ou de macOS : sinon egui suit le
    // système et, en mode clair, écrit en gris foncé et en noir sur nos fonds sombres.
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::proportional(17.0)),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Button, FontId::proportional(13.5)),
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();

        let s = &mut style.spacing;
        s.item_spacing = egui::vec2(8.0, 7.0);
        s.button_padding = egui::vec2(9.0, 4.0);
        s.interact_size.y = 24.0;
        s.slider_width = 130.0;
        s.combo_width = 110.0;
        s.window_margin = egui::Margin::same(12);
        s.indent = 14.0;

        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = CARD;
        v.extreme_bg_color = BG;
        v.faint_bg_color = CARD;
        v.override_text_color = None;
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = ACCENT_DIM;
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.slider_trailing_fill = true;

        let radius = CornerRadius::same(6);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = PANEL;
        w.noninteractive.weak_bg_fill = PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = radius;
        for (state, fill) in [
            (&mut w.inactive, WIDGET),
            (&mut w.hovered, WIDGET_HOVER),
            (&mut w.active, WIDGET_ACTIVE),
            (&mut w.open, WIDGET_HOVER),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.corner_radius = radius;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0, TEXT);
            state.expansion = 0.0;
        }
        w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(70, 78, 92));
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    });
}

/// Interrupteur bien visible (case cochée verte quand il est actif), là où une case à cocher
/// grise sur fond gris se verrait mal. Renvoie la réponse : `changed()` au clic.
pub fn toggle(ui: &mut egui::Ui, on: &mut bool, text: &str) -> egui::Response {
    let (icon, color) = if *on { (crate::icons::CHECK_SQUARE, ACCENT) } else { (crate::icons::SQUARE, TEXT_WEAK) };
    let label = egui::RichText::new(with_icon(icon, text)).color(if *on { TEXT } else { TEXT_WEAK });
    let mut resp = ui.add(
        egui::Button::new(label)
            .fill(if *on { ACCENT_DIM } else { WIDGET })
            .stroke(Stroke::new(1.0, if *on { color } else { Color32::from_rgb(70, 78, 92) })),
    );
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp
}

/// Interrupteur ON/OFF (pastille qui glisse, vert allumé, gris éteint). Renvoie la réponse :
/// `changed()` au clic.
pub fn switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = egui::vec2(58.0, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, *on);
        let fill = if *on { ACCENT_DIM } else { WIDGET };
        let stroke = Stroke::new(1.0, if *on { ACCENT } else { Color32::from_rgb(90, 98, 112) });
        let p = ui.painter();
        let r = rect.height() / 2.0;
        p.rect(rect, r, fill, stroke, egui::StrokeKind::Inside);
        let knob_x = egui::lerp((rect.left() + r)..=(rect.right() - r), t);
        p.circle_filled(egui::pos2(knob_x, rect.center().y), r - 4.0, if *on { ACCENT } else { TEXT_WEAK });
        let (text, x, align) = if *on {
            ("ON", rect.left() + 9.0, egui::Align2::LEFT_CENTER)
        } else {
            ("OFF", rect.right() - 8.0, egui::Align2::RIGHT_CENTER)
        };
        p.text(egui::pos2(x, rect.center().y), align, text, FontId::proportional(11.0), if *on { TEXT } else { TEXT_WEAK });
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Icône suivie d'un texte.
pub fn with_icon(icon: &str, text: &str) -> String {
    format!("{icon}  {text}")
}

/// Titre de section : icône colorée + texte.
pub fn section(ui: &mut egui::Ui, icon: &str, title: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(17.0).color(ACCENT));
        ui.label(RichText::new(title).size(15.5).strong().color(TEXT));
    });
}

/// Bouton principal (fond vert).
pub fn primary_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(BG).strong()).fill(ACCENT)
}

/// Bouton icône seul, discret.
pub fn icon_button(icon: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(icon).size(15.0))
}

/// Bloc à fond légèrement plus clair, pour regrouper des réglages.
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(10))
        .stroke(Stroke::new(1.0, BORDER))
}

/// Couleur selon un niveau de charge en % (vert, orange, rouge).
pub fn load_color(percent: f32) -> Color32 {
    if percent < 50.0 {
        ACCENT
    } else if percent < 80.0 {
        WARN
    } else {
        DANGER
    }
}

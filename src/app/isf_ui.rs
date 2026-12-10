//! Onglets Visuels › Shader et Réglages du shader : shaders de la communauté au format ISF
//! (bibliothèque installée, favoris, réglages du shader en cours, dépôts GitHub à installer).

use super::*;
use crate::isf::{self, InputKind};
use crate::isf_store::{self, Store};

pub(super) struct IsfUi {
    /// Dépôts GitHub suivis (`auteur/depot`).
    pub repos: Vec<String>,
    store: Store,
    /// Vue : shaders installés, ou dépôts en ligne.
    online: bool,
    search: String,
    /// Filtre de la liste installée : type (tous, visuels, filtres) et catégorie.
    kind: Kind,
    category: Option<String>,
    /// Dépôt affiché dans la vue en ligne.
    repo: usize,
    online_search: String,
    new_repo: String,
    message: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    All,
    Favorites,
    Visuals,
    Filters,
    Transitions,
}

impl Default for IsfUi {
    fn default() -> Self {
        Self {
            repos: isf_store::DEFAULT_REPOS.iter().map(|r| (*r).to_owned()).collect(),
            store: Store::default(),
            online: false,
            search: String::new(),
            kind: Kind::All,
            category: None,
            repo: 0,
            online_search: String::new(),
            new_repo: String::new(),
            message: None,
        }
    }
}

/// « GENERATOR », « color effect » → « Generator », « Color effect ».
fn tidy_category(c: &str) -> String {
    let c = c.trim().to_lowercase();
    let mut chars = c.chars();
    chars.next().map_or(String::new(), |f| f.to_uppercase().chain(chars).collect())
}

/// Hauteur restante du panneau sous le curseur (moins `reserve` pour ce qui suit la liste) :
/// la liste occupe toute la place visible au lieu d'une petite fenêtre dans la page.
fn fill_height(ui: &egui::Ui, reserve: f32) -> f32 {
    (ui.clip_rect().bottom() - ui.cursor().top() - reserve).max(120.0)
}

/// Ligne de liste sur toute la largeur : titre, puis précision discrète coupée si elle déborde.
fn row(ui: &mut egui::Ui, selected: bool, icon: Option<(&str, Color32)>, title: &str, detail: &str) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    let font = egui::TextStyle::Body.resolve(ui.style());
    if let Some((icon, color)) = icon {
        job.append(&format!("{icon}  "), 0.0, egui::TextFormat { font_id: font.clone(), color, ..Default::default() });
    }
    job.append(title, 0.0, egui::TextFormat { font_id: font.clone(), color: TEXT, ..Default::default() });
    if !detail.is_empty() {
        let small = egui::FontId::new(font.size * 0.85, font.family.clone());
        job.append(&format!("   {}", detail.replace('\n', " ")), 0.0, egui::TextFormat { font_id: small, color: TEXT_WEAK, ..Default::default() });
    }
    ui.add_sized(
        [ui.available_width(), 22.0],
        egui::Button::selectable(selected, job).wrap_mode(egui::TextWrapMode::Truncate).right_text(""),
    )
}

fn matches(search: &str, texts: &[&str]) -> bool {
    let s = search.trim().to_lowercase();
    s.is_empty() || texts.iter().any(|t| t.to_lowercase().contains(&s))
}

fn weak(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).small().color(TEXT_WEAK)
}

impl OzApp {
    /// Shader installé depuis un dépôt « pour l'essayer » : dès qu'il est lu, il va sur le calque.
    pub(super) fn isf_tick(&mut self) {
        if let Some(id) = self.isf.store.take_ready() {
            let sel = self.sel();
            self.project.layers[sel].generator.pattern = Pattern::Isf(id);
        }
    }

    /// Qualité d'image des visuels générés (réglage de la machine).
    pub(super) fn gen_quality_ui(&mut self, ui: &mut egui::Ui) {
        use crate::generator::GenQuality;
        let sel = self.sel();
        ui.add_space(6.0);
        family_title(ui, "Qualité d'image");
        egui::ComboBox::from_id_salt("gen_quality").selected_text(self.gen_quality.label()).width(150.0).show_ui(ui, |ui| {
            for q in GenQuality::ALL {
                ui.selectable_value(&mut self.gen_quality, q, q.label()).on_hover_text(q.description());
            }
        });
        let size = self.renderer.as_ref().and_then(|r| r.lock().unwrap().gen_size(self.layers[sel].uid));
        if let Some((w, h)) = size.filter(|_| self.project.layers[sel].generator.is_active()) {
            let scale = self.layers[sel].gen_res.unwrap_or(self.gen_auto);
            let auto = if self.gen_quality == GenQuality::Auto && scale < 0.999 {
                format!(" (réduit à {} % pour rester fluide)", (scale * 100.0).round())
            } else {
                String::new()
            };
            ui.label(weak(format!("Ce visuel est calculé en {w} × {h} px{auto}")));
            // Visuel trop lourd pour la définition minimale : elle a cédé, on le dit.
            let got = self.layers[sel].gen_res.unwrap_or(1.0);
            if self.gen_quality == GenQuality::Auto && self.layers[sel].gen_want > 0.0 && got < self.gen_min_scale * 0.93 {
                ui.label(weak(format!(
                    "Ce visuel est trop lourd pour la définition minimale ({:.0} %) : il est calculé à {:.0} % pour que l'image reste fluide.",
                    self.gen_min_scale * 100.0,
                    got * 100.0
                )));
            }
        }
        ui.label(weak(
            "Les visuels sont calculés à la définition réelle de la surface sur la sortie : ils restent nets en 4K. \
             Ce réglage est celui de cette machine, pas du projet.",
        ));
    }

    /// Fenêtre des paramètres vidéo de la machine (bouton « Paramètres » de la barre du haut).
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        egui::Window::new(with_icon(ic::GEAR, "Paramètres vidéo")).open(&mut open).collapsible(false).resizable(false).default_width(420.0).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.label(weak("Réglages de cette machine (gardés d'un lancement à l'autre), pas du projet."));

            family_title(ui, "Vidéos et photos");
            let current = crate::video::output_max().1;
            ui.horizontal_wrapped(|ui| {
                ui.label("Définition maximale");
                for (h, name) in crate::video::OUTPUT_HEIGHTS {
                    if ui.selectable_label(current == h, name).clicked() {
                        crate::video::set_output_max(h);
                    }
                }
            });
            ui.label(weak(
                "Les vidéos et photos plus grandes sont réduites à cette définition au décodage. Plus haut : image plus fine sur une \
                 sortie 4K, mais plus de travail pour le processeur. S'applique aux médias lancés ensuite.",
            ));

            self.gen_quality_ui(ui);
            if self.gen_quality == crate::generator::GenQuality::Auto {
                ui.add_space(4.0);
                fit_slider(
                    ui,
                    "Fluidité ↔ netteté",
                    egui::Slider::new(&mut self.gen_share, 0.2..=0.95).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                )
                .on_hover_text(
                    "Part de la durée d'une image que les visuels et shaders peuvent prendre. Plus bas : image toujours fluide, visuels \
                     lourds moins nets. Plus haut : visuels plus nets, au risque de saccades.",
                );
                fit_slider(
                    ui,
                    "Définition minimale",
                    egui::Slider::new(&mut self.gen_min_scale, 0.1..=1.0).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                )
                .on_hover_text(
                    "Un visuel n'est pas calculé en dessous de cette part de la définition de la sortie, tant que les visuels tiennent dans la \
                     durée d'une image de l'écran. Un shader trop lourd passe quand même en dessous pour rester fluide.",
                );
                if (self.gen_share, self.gen_min_scale) != (GEN_SHARE, GEN_MIN_SCALE) && ui.button(with_icon(ic::ARROW_COUNTER_CLOCKWISE, "Réglages d'origine")).clicked() {
                    (self.gen_share, self.gen_min_scale) = (GEN_SHARE, GEN_MIN_SCALE);
                }
            }
            ui.add_space(4.0);
            ui.separator();
            ui.label(weak(format!("En ce moment : {:.0} images par seconde (écran estimé à {:.0}).", self.fps, self.fps_top)));
        });
        self.settings_open = open;
    }

    /// Réglages du shader ISF `id` sur le calque sélectionné.
    pub(super) fn isf_settings_ui(&mut self, ui: &mut egui::Ui, id: u32) {
        let Some(shader) = isf::get(id) else {
            ui.colored_label(WARN, with_icon(ic::WARNING, "Ce shader n'est pas installé sur cette machine"));
            return;
        };
        self.isf_about_ui(ui, &shader);
        self.isf_inputs_ui(ui, &shader);
    }

    /// Présentation d'un shader : nom, description, auteur, avertissements.
    fn isf_about_ui(&mut self, ui: &mut egui::Ui, shader: &isf::Shader) {
        let id = shader.id;
        if !shader.description.is_empty() {
            ui.label(weak(&shader.description));
        }
        if !shader.credit.is_empty() {
            ui.label(weak(format!("Auteur : {}", shader.credit)));
        }
        if let Some(e) = self.renderer.as_ref().and_then(|r| r.lock().unwrap().isf_error(id)) {
            ui.colored_label(theme::DANGER, with_icon(ic::WARNING, "Ce shader ne compile pas sur cette carte graphique"));
            egui::ScrollArea::vertical().id_salt("isf_error").max_height(90.0).show(ui, |ui| {
                ui.label(egui::RichText::new(e).monospace().size(10.5).color(TEXT_WEAK));
            });
        }
    }

    /// Réglages d'un shader sur le calque sélectionné.
    fn isf_inputs_ui(&mut self, ui: &mut egui::Ui, shader: &isf::Shader) {
        let sel = self.sel();
        let id = shader.id;
        if shader.transition {
            ui.label(weak("« Progress » fait des allers-retours tout seul tant qu'il reste à sa valeur d'origine ; réglez-le pour le piloter."));
        }
        if !shader.inputs.iter().any(|i| !matches!(i.kind, InputKind::Image)) {
            ui.label(weak("Ce shader n'a pas de réglage."));
        }
        let saved = self.project.layers[sel].isf_params.get(&shader.name).cloned().unwrap_or_default();
        let mut values = saved.clone();
        for input in &shader.inputs {
            let before = saved.get(&input.name).copied().unwrap_or(input.default);
            let mut v = before;
            let d = input.default;
            let range = |k: usize| {
                let (lo, hi) = (input.min[k], input.max[k]);
                if hi > lo { lo..=hi } else { lo..=lo + 1.0 }
            };
            match &input.kind {
                InputKind::Float => {
                    fx_slider(ui, &input.label, &mut v[0], range(0), d[0]);
                }
                InputKind::Bool => {
                    let mut on = v[0] > 0.5;
                    ui.checkbox(&mut on, &input.label);
                    v[0] = on as i32 as f32;
                }
                InputKind::Long { values: choices, labels } => {
                    let current = choices.iter().position(|c| *c == v[0].round() as i32).unwrap_or(0);
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt(("isf_long", id, &input.name))
                            .selected_text(labels.get(current).cloned().unwrap_or_default())
                            .show_ui(ui, |ui| {
                                for (c, l) in choices.iter().zip(labels) {
                                    if ui.selectable_label(*c == v[0].round() as i32, l).clicked() {
                                        v[0] = *c as f32;
                                    }
                                }
                            });
                        ui.label(&input.label);
                    });
                }
                InputKind::Color => {
                    ui.horizontal(|ui| {
                        // Le sélecteur arrondit la couleur : on ne la reprend que s'il a servi.
                        let mut c = v;
                        if ui.color_edit_button_rgba_unmultiplied(&mut c).changed() {
                            v = c;
                        }
                        ui.label(&input.label);
                        if v != d && ui.add(theme::icon_button(ic::ARROW_COUNTER_CLOCKWISE).small().frame(false)).on_hover_text("Réinitialiser").clicked() {
                            v = d;
                        }
                    });
                }
                InputKind::Point2D => {
                    fx_slider(ui, &format!("{} X", input.label), &mut v[0], range(0), d[0]);
                    fx_slider(ui, &format!("{} Y", input.label), &mut v[1], range(1), d[1]);
                }
                InputKind::Event => {
                    ui.label(weak(format!("{} : déclenché sur les temps (onglet Rythme)", input.label)));
                }
                InputKind::Image => {
                    ui.label(weak(format!("{} : la vidéo du calque", input.label)));
                }
                InputKind::Audio | InputKind::AudioFft => {
                    ui.label(weak(format!("{} : le son de l'onglet Rythme", input.label)));
                }
            }
            if v != before {
                if v == d {
                    values.remove(&input.name);
                } else {
                    values.insert(input.name.clone(), v);
                }
            }
        }
        if values != saved {
            let params = &mut self.project.layers[sel].isf_params;
            if values.is_empty() {
                params.remove(&shader.name);
            } else {
                params.insert(shader.name.clone(), values);
            }
        }
        if !saved.is_empty() && ui.button(with_icon(ic::ARROW_COUNTER_CLOCKWISE, "Réglages d'origine")).clicked() {
            self.project.layers[sel].isf_params.remove(&shader.name);
        }
    }

    pub(super) fn isf_ui(&mut self, ui: &mut egui::Ui) {
        let sel = self.sel();
        let current = self.project.layers[sel].generator.pattern.isf();
        let shaders = isf::all();

        // Shader en cours : son nom, et l'accès à ses réglages (onglet voisin).
        if let Some(shader) = current.and_then(isf::get) {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(with_icon(ic::ATOM, &shader.name)).strong().color(TEXT));
                let fav = self.gen_favorites.contains(&Pattern::Isf(shader.id));
                let heart = egui::RichText::new(ic::HEART).color(if fav { ACCENT } else { TEXT_WEAK });
                if ui.add(egui::Button::new(heart).small().frame(false)).on_hover_text(if fav { "Retirer des favoris" } else { "Ajouter aux favoris" }).clicked() {
                    self.toggle_favorite(Pattern::Isf(shader.id));
                }
                if ui.button(with_icon(ic::FADERS, "Réglages")).on_hover_text("Réglages de ce shader (onglet voisin)").clicked() {
                    self.sub_tab[RightTab::Visuals as usize] = 9;
                }
            });
            if shader.filter && self.layers[sel].active().is_none() {
                ui.label(weak(if shader.transition {
                    "Transition entre deux images : sans vidéo sur ce calque, elle est montrée sur deux visuels de démonstration."
                } else {
                    "Filtre : il transforme la vidéo du calque. Sans vidéo, il est montré sur un visuel de démonstration : \
                     envoyez une vidéo ou une photo sur ce calque pour l'appliquer dessus."
                }));
            }
            if self.renderer.as_ref().is_some_and(|r| r.lock().unwrap().isf_error(shader.id).is_some()) {
                ui.colored_label(theme::DANGER, egui::RichText::new("Ce shader ne compile pas sur cette carte graphique (détail dans ses réglages)").small());
            }
        } else if current.is_some() {
            ui.colored_label(WARN, with_icon(ic::WARNING, "Le shader de ce calque n'est pas installé sur cette machine"));
        } else {
            ui.label(weak(
                "Shaders de la communauté (format ISF, celui de VDMX, MadMapper, Millumin…). Ils s'utilisent comme les \
                 autres visuels : effets, masque et déformation s'appliquent dessus. Cœur : favori, montré à gauche \
                 sous les médias. Ils se glissent sur un calque ou une case du tableau.",
            ));
        }
        ui.add_space(4.0);

        // Deux vues.
        ui.horizontal(|ui| {
            let tab = |ui: &mut egui::Ui, on: bool, text: String| ui.selectable_label(on, egui::RichText::new(text).strong());
            if tab(ui, !self.isf.online, with_icon(ic::FOLDER_OPEN, &format!("Installés · {}", shaders.len()))).clicked() {
                self.isf.online = false;
            }
            if tab(ui, self.isf.online, with_icon(ic::DOWNLOAD_SIMPLE, "En ligne")).clicked() {
                self.isf.online = true;
            }
        });
        ui.separator();
        if self.isf.online {
            self.isf_online_ui(ui, current);
        } else {
            self.isf_installed_ui(ui, current, &shaders);
        }
    }

    /// Vue « Installés » : recherche, filtres, liste.
    fn isf_installed_ui(&mut self, ui: &mut egui::Ui, current: Option<u32>, shaders: &[std::sync::Arc<isf::Shader>]) {
        let sel = self.sel();
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 190.0).max(90.0);
            ui.add(egui::TextEdit::singleline(&mut self.isf.search).hint_text(with_icon(ic::MAGNIFYING_GLASS, "Rechercher")).desired_width(w));
            if ui.button(with_icon(ic::FILE_PLUS, "Importer…")).on_hover_text("Copier des shaders (fichiers ISF, .fs) dans le dossier de l'app").clicked()
                && let Some(files) = rfd::FileDialog::new().add_filter("Shader (ISF)", &["fs"]).pick_files()
            {
                self.isf.message = Some(match isf::import(&files) {
                    Ok(n) => format!("{n} shader(s) importé(s)"),
                    Err(e) => format!("Import impossible : {e}"),
                });
            }
            if ui.add(theme::icon_button(ic::FOLDER_OPEN)).on_hover_text("Ouvrir le dossier des shaders de l'app : les fichiers .fs qu'on y dépose apparaissent ici").clicked()
                && let Some(dir) = isf::user_folder()
            {
                reveal_in_file_manager(&dir);
            }
        });
        // Catégories présentes, de la plus fournie à la moins fournie.
        let mut categories: Vec<(String, usize)> = Vec::new();
        for s in shaders {
            for c in s.categories.iter().map(|c| tidy_category(c)) {
                match categories.iter_mut().find(|(n, _)| *n == c) {
                    Some(e) => e.1 += 1,
                    None => categories.push((c, 1)),
                }
            }
        }
        categories.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ui.horizontal_wrapped(|ui| {
            let kinds =
                [(Kind::All, "Tous"), (Kind::Favorites, "Favoris"), (Kind::Visuals, "Visuels"), (Kind::Filters, "Filtres"), (Kind::Transitions, "Transitions")];
            for (kind, label) in kinds {
                let hover = match kind {
                    Kind::All => "Tous les shaders",
                    Kind::Favorites => "Vos shaders favoris (le cœur de chaque ligne)",
                    Kind::Visuals => "Visuels : ils se suffisent à eux-mêmes",
                    Kind::Filters => "Filtres : ils transforment la vidéo du calque",
                    Kind::Transitions => "Transitions : elles passent de la vidéo du calque à la suivante",
                };
                if ui.selectable_label(self.isf.kind == kind, label).on_hover_text(hover).clicked() {
                    self.isf.kind = kind;
                }
            }
            if !categories.is_empty() {
                let shown = self.isf.category.clone().unwrap_or_else(|| "Toutes les catégories".into());
                egui::ComboBox::from_id_salt("isf_category").selected_text(shown).width(150.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.isf.category, None, "Toutes les catégories");
                    for (c, n) in &categories {
                        ui.selectable_value(&mut self.isf.category, Some(c.clone()), format!("{c} ({n})"));
                    }
                });
            }
        });
        if let Some(m) = &self.isf.message {
            ui.label(weak(m.clone()));
        }
        let broken = self.renderer.as_ref().map_or(Vec::new(), |r| r.lock().unwrap().isf_broken());
        let list: Vec<_> = shaders
            .iter()
            .filter(|s| match self.isf.kind {
                Kind::All => true,
                Kind::Favorites => self.gen_favorites.contains(&Pattern::Isf(s.id)),
                Kind::Visuals => !s.filter,
                Kind::Filters => s.filter && !s.transition,
                Kind::Transitions => s.transition,
            })
            .filter(|s| self.isf.category.as_ref().is_none_or(|c| s.categories.iter().any(|x| tidy_category(x) == *c)))
            .filter(|s| matches(&self.isf.search, &[&s.name, &s.description, &s.credit, &s.categories.join(" ")]))
            .collect();
        let mut pick = None;
        let mut favorite = None;
        let ctx = ui.ctx().clone();
        if list.is_empty() {
            ui.label(weak(if shaders.is_empty() { "Aucun shader installé." } else { "Aucun shader ne correspond." }));
        }
        let h = fill_height(ui, 30.0);
        // Lignes serrées : plus de shaders visibles d'un coup.
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical().id_salt("isf_local").max_height(h).min_scrolled_height(h).auto_shrink([false, false]).show_rows(ui, 22.0, list.len(), |ui, rows| {
            for s in &list[rows] {
                let icon = if broken.contains(&s.id) {
                    Some((ic::WARNING, theme::DANGER))
                } else if s.transition {
                    Some((ic::SHUFFLE, TEXT_WEAK))
                } else if s.filter {
                    Some((ic::SLIDERS_HORIZONTAL, TEXT_WEAK))
                } else {
                    Some((ic::ATOM, ACCENT))
                };
                let mut hover = if s.description.is_empty() { s.name.clone() } else { s.description.clone() };
                if !s.credit.is_empty() {
                    hover.push_str(&format!("\nAuteur : {}", s.credit));
                }
                if !s.categories.is_empty() {
                    hover.push_str(&format!("\n{}", s.categories.iter().map(|c| tidy_category(c)).collect::<Vec<_>>().join(", ")));
                }
                hover.push_str(if s.transition {
                    "\nTransition : passe de la vidéo du calque à la suivante"
                } else if s.filter {
                    "\nFiltre : transforme la vidéo du calque"
                } else {
                    "\nVisuel"
                });
                if broken.contains(&s.id) {
                    hover.push_str("\nNe compile pas sur cette carte graphique");
                }
                hover.push_str("\nÀ glisser sur un calque, une case du tableau ou « Visuels générés » à gauche");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let fav = self.gen_favorites.contains(&Pattern::Isf(s.id));
                    let heart = egui::RichText::new(ic::HEART).color(if fav { ACCENT } else { TEXT_WEAK });
                    if ui
                        .add_sized([20.0, 22.0], egui::Button::new(heart).frame(false))
                        .on_hover_text(if fav { "Retirer des favoris" } else { "Ajouter aux favoris" })
                        .clicked()
                    {
                        favorite = Some(s.id);
                    }
                    let resp = row(ui, current == Some(s.id), icon, &s.name, &s.description).interact(Sense::click_and_drag()).on_hover_text(hover);
                    if resp.drag_started() {
                        egui::DragAndDrop::set_payload(&ctx, MediaDrag::Pattern(Pattern::Isf(s.id)));
                    }
                    if resp.clicked() {
                        pick = Some(s.id);
                    }
                });
            }
        });
        if let Some(id) = favorite {
            self.toggle_favorite(Pattern::Isf(id));
        }
        if let Some(id) = pick {
            self.project.layers[sel].generator.pattern = Pattern::Isf(id);
        }
        if list.len() < shaders.len() {
            ui.label(weak(format!("{} sur {}", list.len(), shaders.len())));
        }
        let problems = isf::problems();
        if !problems.is_empty() {
            egui::CollapsingHeader::new(weak(format!("{} fichier(s) illisible(s)", problems.len()))).id_salt("isf_problems").show(ui, |ui| {
                for p in &problems {
                    ui.label(weak(format!("{} : {}", file_name(&p.path), p.error)));
                }
            });
        }
    }

    /// Vue « En ligne » : un dépôt GitHub à la fois, ses shaders à installer d'un clic.
    fn isf_online_ui(&mut self, ui: &mut egui::Ui, current: Option<u32>) {
        let ctx = ui.ctx().clone();
        let sel = self.sel();
        self.isf.repo = self.isf.repo.min(self.isf.repos.len().saturating_sub(1));
        let repo = self.isf.repos.get(self.isf.repo).cloned();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("isf_repo").selected_text(repo.clone().unwrap_or_else(|| "Aucun dépôt".into())).width(190.0).show_ui(ui, |ui| {
                for (k, r) in self.isf.repos.iter().enumerate() {
                    ui.selectable_value(&mut self.isf.repo, k, r);
                }
            });
            if let Some(repo) = &repo {
                let loading = self.isf.store.state(repo).loading;
                if ui.add_enabled(!loading, theme::icon_button(ic::ARROWS_CLOCKWISE)).on_hover_text("Relire la liste des shaders du dépôt").clicked() {
                    self.isf.store.fetch(repo, &ctx);
                }
                if ui.button("GitHub").on_hover_text("Ouvrir le dépôt dans le navigateur").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(format!("https://github.com/{repo}")));
                }
                if ui.add(theme::icon_button(ic::TRASH)).on_hover_text("Retirer ce dépôt de la liste (les shaders installés restent)").clicked() {
                    self.isf.repos.retain(|r| r != repo);
                }
            }
        });
        if let Some(repo) = repo.filter(|r| self.isf.repos.contains(r)) {
            self.isf.store.load_cached(&repo);
            let state = self.isf.store.state(&repo);
            match &state.info {
                None if state.loading => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(weak("Lecture du dépôt…"));
                    });
                }
                None => {
                    ui.label(weak("Dépôt GitHub de shaders open source. Rien n'est téléchargé sans votre demande."));
                    if ui.button(with_icon(ic::DOWNLOAD_SIMPLE, "Charger la liste des shaders")).clicked() {
                        self.isf.store.fetch(&repo, &ctx);
                    }
                }
                Some(info) => {
                    let missing: Vec<String> =
                        info.shaders.iter().filter(|p| !isf_store::installed_path(&repo, p).is_some_and(|f| f.exists())).cloned().collect();
                    if !info.description.is_empty() {
                        ui.label(weak(info.description.trim()));
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label(weak(format!("{} shaders, {} installés ·", info.shaders.len(), info.shaders.len() - missing.len())));
                        match &info.license {
                            Some(l) => ui.label(weak(format!("licence {l}"))),
                            None => ui
                                .colored_label(WARN, egui::RichText::new("licence non précisée").small())
                                .on_hover_text("Le dépôt ne déclare pas de licence : voyez l'auteur de chaque shader avant un usage commercial"),
                        };
                    });
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 200.0).max(90.0);
                        ui.add(egui::TextEdit::singleline(&mut self.isf.online_search).hint_text(with_icon(ic::MAGNIFYING_GLASS, "Rechercher")).desired_width(w));
                        if ui
                            .add_enabled(
                                !missing.is_empty() && state.progress.is_none(),
                                egui::Button::new(with_icon(ic::DOWNLOAD_SIMPLE, &format!("Tout installer ({})", missing.len()))),
                            )
                            .clicked()
                        {
                            self.isf.store.install(&repo, missing.clone(), false, &ctx);
                        }
                    });
                    if let Some((done, total)) = state.progress {
                        ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).text(format!("{done} / {total}")).desired_height(14.0));
                    }
                    let list: Vec<&String> = info.shaders.iter().filter(|p| matches(&self.isf.online_search, &[p])).collect();
                    let h = fill_height(ui, 44.0);
                    // Lignes serrées : plus de shaders visibles d'un coup.
                    ui.spacing_mut().item_spacing.y = 2.0;
                    egui::ScrollArea::vertical().id_salt("isf_repo_list").max_height(h).min_scrolled_height(h).auto_shrink([false, false]).show_rows(ui, 22.0, list.len(), |ui, rows| {
                        for path in &list[rows] {
                            let name = isf_store::stem(path);
                            let installed = !missing.contains(path);
                            let id = isf::id_of(name);
                            let folder = path.rsplit_once('/').map_or("", |(d, _)| d);
                            let (icon, hover) = if installed {
                                ((ic::ATOM, ACCENT), "Installé : cliquez pour le mettre sur le calque")
                            } else {
                                ((ic::DOWNLOAD_SIMPLE, TEXT_WEAK), "Cliquez pour l'installer et l'essayer sur le calque")
                            };
                            if row(ui, installed && current == Some(id), Some(icon), name, folder).on_hover_text(hover).clicked() {
                                if installed && isf::get(id).is_some() {
                                    self.project.layers[sel].generator.pattern = Pattern::Isf(id);
                                } else {
                                    self.isf.store.install(&repo, vec![(*path).clone()], true, &ctx);
                                }
                            }
                        }
                    });
                }
            }
            if let Some(e) = &state.error {
                ui.colored_label(theme::DANGER, egui::RichText::new(e).small());
            }
        }
        ui.add_space(4.0);
        egui::CollapsingHeader::new("Ajouter un dépôt GitHub").id_salt("isf_add_repo").show(ui, |ui| {
            ui.label(weak("Adresse d'un dépôt public qui contient des fichiers ISF (.fs)."));
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 90.0).max(120.0);
                ui.add(egui::TextEdit::singleline(&mut self.isf.new_repo).hint_text("https://github.com/auteur/depot").desired_width(w));
                if ui.button(with_icon(ic::PLUS, "Ajouter")).clicked() {
                    match isf_store::parse_repo(&self.isf.new_repo) {
                        Some(repo) => {
                            if !self.isf.repos.contains(&repo) {
                                self.isf.repos.push(repo.clone());
                            }
                            self.isf.repo = self.isf.repos.iter().position(|r| *r == repo).unwrap_or(0);
                            self.isf.store.fetch(&repo, &ctx);
                            self.isf.new_repo.clear();
                            self.isf.message = None;
                        }
                        None => self.isf.message = Some("Adresse de dépôt GitHub non reconnue".into()),
                    }
                }
            });
            if let Some(m) = self.isf.message.as_ref().filter(|m| m.starts_with("Adresse")) {
                ui.colored_label(WARN, egui::RichText::new(m).small());
            }
        });
    }
}

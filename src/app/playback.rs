//! Lecture : lancement des médias sur les calques, fondus, mix et générateur automatiques, boucle d'animation.

use super::*;

impl OzApp {
    pub(super) fn launch_on(&mut self, ctx: &egui::Context, layer: usize, path: &Path) {
        let opts = video::PlayOptions::new(self.project.looping, video::output_max());
        self.launch_with(ctx, layer, path, opts, None, true);
    }

    /// Lance une vidéo sur un calque, en fondu depuis la vidéo actuelle.
    /// `fade` remplace la durée de fondu générale ; `remember` l'enregistre comme vidéo du calque
    /// dans le projet (pas pour le mix auto, qui change de vidéo en permanence).
    pub(super) fn launch_with(
        &mut self,
        ctx: &egui::Context,
        layer: usize,
        path: &Path,
        opts: video::PlayOptions,
        fade: Option<f32>,
        remember: bool,
    ) {
        let Some(rt) = self.layers.get_mut(layer) else {
            return;
        };
        // Un fondu est déjà en cours : on le termine net.
        if let Some(next) = rt.next.take() {
            rt.current = Some(next);
        }
        rt.fade = 0.0;
        rt.fade_secs = fade;
        let repaint_ctx = ctx.clone();
        match VideoPlayer::open(path, opts, move || repaint_ctx.request_repaint()) {
            Ok(player) => {
                rt.next = Some(player);
                if remember {
                    self.project.layers[layer].clip = Some(path.to_path_buf());
                }
                self.status = None;
            }
            Err(e) => self.status = Some(format!("{} : {e:#}", file_name(path))),
        }
    }

    /// Mix auto : passe le calque `i` à la séquence suivante.
    pub(super) fn mix_next(&mut self, ctx: &egui::Context, i: usize) {
        let mix = self.project.layers[i].mix.clone();
        let current = self.layers[i].active().map(|p| p.path.clone());
        let mut seed = self.next_random();
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f32 / (1u64 << 53) as f32
        };
        let Some(seg) = automix::next_segment(&mix, current.as_deref(), &mut rnd) else {
            return;
        };
        let rt = &mut self.layers[i];
        rt.mix_timer = 0.0;
        rt.mix_len = seg.length;
        let duration = match video::probe(&seg.clip) {
            Ok(info) => info.duration,
            Err(e) => {
                self.status = Some(format!("{} : {e:#}", file_name(&seg.clip)));
                rt.mix_len = 0.5; // on réessaiera avec une autre vidéo
                return;
            }
        };
        // Point de départ : la séquence doit tenir dans la vidéo, dans un sens comme dans l'autre.
        let span = (seg.length * seg.speed) as f64;
        let (lo, hi) = if seg.reverse { (span, duration) } else { (0.0, duration - span) };
        let start = if hi > lo { lo + (hi - lo) * seg.start } else { duration * seg.start };

        match rt.active() {
            Some(p) if seg.same_clip => {
                p.set_reverse(seg.reverse);
                p.set_speed(seg.speed);
                p.seek(start);
            }
            _ => {
                let opts = video::PlayOptions {
                    looping: true,
                    max_size: video::output_max(),
                    start,
                    reverse: seg.reverse,
                    speed: seg.speed,
                };
                let clip = seg.clip.clone();
                self.launch_with(ctx, i, &clip, opts, Some(seg.fade), false);
            }
        }
        self.layers[i].mix_seg = Some(seg);
    }

    pub(super) fn toggle_reverse(&mut self) {
        let rt = &self.layers[self.sel()];
        if let Some(active) = rt.active() {
            let reverse = !active.is_reverse();
            for p in rt.players() {
                p.set_reverse(reverse);
            }
        }
    }

    pub(super) fn launch_media(&mut self, ctx: &egui::Context, index: usize) {
        if let Some(path) = self.media_folders.all.get(index).cloned() {
            // Une vidéo envoyée remplace le visuel généré du calque.
            self.launch_any(ctx, self.sel(), &MediaDrag::File(path));
        }
    }

    pub(super) fn launch_relative(&mut self, ctx: &egui::Context, delta: isize) {
        let n = self.media_folders.all.len() as isize;
        if n == 0 {
            return;
        }
        let current = self.layers[self.sel()]
            .active()
            .and_then(|p| self.media_folders.all.iter().position(|m| *m == p.path));
        let i = current.map_or(0, |i| (i as isize + delta).rem_euclid(n));
        self.launch_media(ctx, i as usize);
    }

    pub(super) fn stop_layer(&mut self, i: usize) {
        self.layers[i].stop();
        self.project.layers[i].clip = None;
    }

    pub(super) fn toggle_pause(&mut self) {
        let rt = &self.layers[self.sel()];
        if let Some(active) = rt.active() {
            let paused = !active.is_paused();
            for p in rt.players() {
                p.set_paused(paused);
            }
        }
    }

    pub(super) fn cue_media(&mut self, ctx: &egui::Context, path: &Path) {
        if self.cue.as_ref().is_some_and(|c| c.path == path) {
            return;
        }
        let repaint_ctx = ctx.clone();
        match VideoPlayer::open(path, video::PlayOptions::new(true, video::PREVIEW_MAX), move || {
            repaint_ctx.request_repaint()
        }) {
            Ok(p) => self.cue = Some(p),
            Err(e) => self.status = Some(format!("{} : {e:#}", file_name(path))),
        }
    }

    /// Générateur pseudo-aléatoire (splitmix64), alimenté aussi par l'horloge.
    pub(super) fn next_random(&mut self) -> u64 {
        self.random_seed = self
            .random_seed
            .wrapping_add(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(self.start.elapsed().as_nanos() as u64 & 0xFFFF);
        let mut z = self.random_seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Générateur : passe le calque `i` sur un autre motif (et souvent une autre palette) au hasard.
    pub(super) fn generator_next(&mut self, i: usize) {
        let g = self.project.layers[i].generator;
        // Shaders installés qui dessinent tout seuls (ni filtres ni transitions, qui ont besoin
        // d'une image), sauf ceux que la carte graphique a refusés.
        let broken = self.renderer.as_ref().map_or(Vec::new(), |r| r.lock().unwrap().isf_broken());
        let shaders: Vec<Pattern> = crate::isf::all()
            .iter()
            .filter(|s| !s.filter && !s.transition && !broken.contains(&s.id))
            .map(|s| Pattern::Isf(s.id))
            .collect();
        // Pas « Chimie » au hasard : le bassin reste noir tant que l'iPad n'y a rien versé.
        // Pas « Route cartoon » non plus : elle ne se lance qu'à la main (Visuels › Route).
        let patterns: Vec<Pattern> = Pattern::ALL
            .into_iter()
            .chain(shaders)
            .filter(|p| !matches!(p, Pattern::Off | Pattern::Chemistry | Pattern::Road) && *p != g.pattern)
            .collect();
        let pattern = patterns[(self.next_random() % patterns.len() as u64) as usize];
        let palette = if self.next_random() % 10 < 7 {
            Palette::ALL[(self.next_random() % Palette::ALL.len() as u64) as usize]
        } else {
            g.palette
        };
        let cfg = &mut self.project.layers[i].generator;
        cfg.pattern = pattern;
        cfg.palette = palette;
        let rt = &mut self.layers[i];
        rt.gen_timer = 0.0;
        rt.gen_next_secs = Some(g.transition);
    }

    /// Générateur : tire au hasard les réglages du visuel du calque `i`. Pour un shader, ses
    /// propres réglages (curseurs, cases, listes, couleurs, points) ; pour un motif, vitesse,
    /// taille, détail et couleurs. Le motif, la palette et le mélange avec la vidéo ne bougent pas.
    pub(super) fn generator_randomize(&mut self, i: usize) {
        use crate::isf::InputKind;
        let pattern = self.project.layers[i].generator.pattern;
        if let Pattern::Isf(id) = pattern {
            let Some(shader) = crate::isf::get(id) else { return };
            let mut values = self.project.layers[i].isf_params.get(&shader.name).cloned().unwrap_or_default();
            for input in &shader.inputs {
                let mut v = input.default;
                // Comme les curseurs : un réglage sans bornes va de son minimum à +1.
                let pick = |k: usize, r: f32| {
                    let (lo, hi) = (input.min[k], input.max[k]);
                    lo + r * if hi > lo { hi - lo } else { 1.0 }
                };
                match &input.kind {
                    InputKind::Float => v[0] = pick(0, self.random_unit()),
                    InputKind::Bool => v[0] = (self.next_random() % 2) as f32,
                    InputKind::Long { values: choices, .. } if !choices.is_empty() => {
                        v[0] = choices[(self.next_random() % choices.len() as u64) as usize] as f32;
                    }
                    InputKind::Color => {
                        for c in &mut v[..3] {
                            *c = self.random_unit();
                        }
                    }
                    InputKind::Point2D => {
                        v[0] = pick(0, self.random_unit());
                        v[1] = pick(1, self.random_unit());
                    }
                    _ => continue,
                }
                values.insert(input.name.clone(), v);
            }
            if !values.is_empty() {
                self.project.layers[i].isf_params.insert(shader.name.clone(), values);
            }
            return;
        }
        let r: [f32; 5] = std::array::from_fn(|_| self.random_unit());
        let g = &mut self.project.layers[i].generator;
        // La vitesse garde son sens (à l'endroit ou à l'envers).
        g.speed = (0.3 + 1.7 * r[0]) * if g.speed < 0.0 { -1.0 } else { 1.0 };
        g.scale = 0.4 + 2.6 * r[1];
        g.detail = r[2];
        g.hue = r[3];
        g.color_speed = -0.3 + 0.6 * r[4];
    }

    /// Nombre au hasard entre 0 et 1.
    fn random_unit(&mut self) -> f32 {
        (self.next_random() % 10_001) as f32 / 10_000.0
    }

    /// Mode Auto : passe le calque `i` sur un effet tiré au hasard.
    pub(super) fn auto_next(&mut self, i: usize) {
        let auto = self.project.layers[i].auto;
        // Tirage : effet inédit avec la probabilité `novelty`, sinon un preset.
        let use_random = (self.next_random() % 10_000) as f32 / 10_000.0 < auto.novelty;
        let current = self.layers[i].preset.clone();
        let candidates: Vec<Preset> = self
            .builtin_presets
            .iter()
            .chain(&self.project.presets)
            .filter(|p| auto.strobe || p.effects.strobe <= 0.0)
            .filter(|p| current.as_deref() != Some(p.name.as_str()))
            .cloned()
            .collect();
        let roll = self.next_random();
        let choice = if auto.theme != AutoTheme::All || use_random || candidates.is_empty() {
            (None, Effects::themed(auto.theme, roll, auto.intensity, auto.strobe))
        } else {
            let p = &candidates[(roll % candidates.len() as u64) as usize];
            (Some(p.name.clone()), p.effects)
        };
        self.apply_preset_to(i, choice.0, choice.1, auto.transition);
        self.layers[i].auto_timer = 0.0;
    }

    pub(super) fn tick(&mut self, ctx: &egui::Context) {
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        crate::isf::refresh(std::time::Duration::from_secs(3));
        self.gen_auto_tick(dt);
        if dt > 0.0 {
            self.fps = self.fps * 0.95 + (1.0 / dt) * 0.05;
        }
        // Plusieurs machines en réseau : les automatismes ne tournent que sur la machine de référence
        // (les autres reçoivent leurs effets et leur lecture).
        let lead = !self.net_follower();
        if self.project.chain.enabled && lead {
            self.chain_timer += dt;
            if self.chain_col.is_none() || self.chain_timer >= self.project.chain.secs.max(0.5) {
                self.chain_next(ctx);
            }
        }

        let shown: Vec<bool> =
            (0..self.project.layers.len()).map(|i| self.project.layer_visible(i) && self.project.layer_opacity(i) > 0.0).collect();
        for ((rt, cfg), shown) in self.layers.iter_mut().zip(&mut self.project.layers).zip(shown) {
            // Calque qui ne se voit pas (masqué, lui ou son groupe, opacité nulle, ou remplacé par
            // le dessin) : sa vidéo n'est plus décodée, sa position continue d'avancer.
            let hidden = !shown || cfg.sketch || cfg.camera;
            for p in rt.players() {
                p.set_hidden(hidden);
            }
            // Fondu enchaîné : démarre dès que la nouvelle vidéo a sa première image.
            if rt.next.as_ref().is_some_and(|n| n.has_frame()) {
                let secs = rt.fade_secs.unwrap_or(self.project.fade_secs);
                rt.fade += if secs <= 0.01 { 1.0 } else { dt / secs };
                if rt.fade >= 1.0 {
                    rt.current = rt.next.take();
                    rt.fade = 0.0;
                    rt.fade_secs = None;
                }
            }
            if let Some(anim) = &mut rt.fx_anim {
                anim.t += dt / anim.secs.max(0.01);
                // Les animations de forme restent celles du calque (réglables pendant la transition).
                cfg.effects = Effects::lerp(&anim.from, &anim.to, anim.t).with_shape_of(&cfg.effects);
                if anim.t >= 1.0 {
                    cfg.effects = anim.to.with_shape_of(&cfg.effects);
                    rt.fx_anim = None;
                }
            }
            // Les LFO comptent aussi pour les vitesses (rotation auto, cycle de teinte…).
            if cfg.lfos.is_empty() {
                rt.phases.advance(&cfg.effects, dt);
            } else {
                let at = crate::lfo::Clock { time: self.start.elapsed().as_secs_f64(), beat: self.rhythm.beat_pos };
                rt.phases.advance(&crate::lfo::apply_fx(&cfg.lfos, &cfg.effects, at), dt);
            }

            // Générateur : animation, puis fondu si le motif ou la palette viennent de changer.
            let g = &cfg.generator;
            rt.gen_time = (rt.gen_time + g.speed * dt).rem_euclid(10_000.0);
            rt.gen_hue = (rt.gen_hue + g.color_speed * dt).rem_euclid(1.0);
            if (g.pattern, g.palette) != rt.gen_shown {
                rt.gen_from = rt.gen_shown;
                rt.gen_shown = (g.pattern, g.palette);
                rt.gen_fade = 0.0;
                rt.gen_fade_secs = rt.gen_next_secs.take().unwrap_or(0.8);
            }
            rt.gen_fade = if rt.gen_fade_secs <= 0.01 { 1.0 } else { (rt.gen_fade + dt / rt.gen_fade_secs).min(1.0) };
            if g.auto && g.is_active() {
                rt.gen_timer += dt;
            }
            if let Some(t) = &mut rt.shatter_shot {
                *t += dt / SHATTER_SHOT_SECS;
                if *t >= 1.0 {
                    rt.shatter_shot = None;
                }
            }

            for p in rt.players() {
                if let Some(e) = p.error() {
                    self.status = Some(format!("{} : {e}", file_name(&p.path)));
                }
            }
        }

        for i in 0..self.layers.len() {
            let g = self.project.layers[i].generator;
            if lead && g.auto && g.is_active() && self.layers[i].gen_timer >= g.interval.max(1.0) {
                self.generator_next(i);
            }
        }

        // Rythme : réactions sur les temps.
        let pulse = self.rhythm.update(self.clock());
        let rhythm_on = self.rhythm.active();

        // Taches de peinture : gouttes de cette image, d'après le son.
        let mut seed = self.next_random();
        let mut rand = move || {
            // xorshift64 : rapide, suffisant pour placer des gouttes.
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        for (rt, cfg) in self.layers.iter_mut().zip(&self.project.layers) {
            if rt.gen_shown.0 != Pattern::Paint && rt.gen_from.0 != Pattern::Paint {
                rt.paint = Default::default();
                continue;
            }
            let g = &cfg.generator;
            let look = crate::paint::Look {
                palette: rt.gen_shown.1,
                hue: g.hue + rt.gen_hue,
                scale: g.scale,
                detail: g.detail,
            };
            rt.paint_draw = rt.paint.step(rhythm_on.then_some(&pulse), dt, g.speed, &look, &mut rand);
        }
        // Chimie : les gouttes versées depuis l'iPad entrent dans le bassin (quelques-unes par image).
        let beat = if rhythm_on { self.beat_env() } else { 0.0 };
        for rt in &mut self.layers {
            if rt.gen_shown.0 == Pattern::Chemistry || rt.gen_from.0 == Pattern::Chemistry {
                // Le bassin vibre avec le son (rien sans entrée audio ni tempo).
                let sound = if rhythm_on { [pulse.level, pulse.bass, pulse.high] } else { [0.0; 3] };
                rt.chem.hear(sound, dt);
                rt.chem_draw = rt.chem.step(dt, beat, rhythm_on && pulse.beat);
            }
        }
        // Route cartoon : la route avance, la météo et les éclairs suivent.
        for (rt, cfg) in self.layers.iter_mut().zip(&self.project.layers) {
            if rt.gen_shown.0 != Pattern::Road && rt.gen_from.0 != Pattern::Road {
                continue;
            }
            let g = &cfg.generator;
            rt.road_draw = rt.road.step(&g.road, dt, g.speed, g.detail, rhythm_on && pulse.beat, &mut rand);
        }
        // Visage qui parle : la bouche articule (seule ou d'après le son), les yeux clignent.
        for (rt, cfg) in self.layers.iter_mut().zip(&self.project.layers) {
            if rt.gen_shown.0 != Pattern::Face && rt.gen_from.0 != Pattern::Face {
                continue;
            }
            let g = &cfg.generator;
            rt.face_draw = rt.speaker.step(&g.face, dt, g.speed, rhythm_on.then_some(pulse.level), &mut rand);
            // Photo plaquée : chargée quand le fichier choisi change.
            // Sans photo choisie, le portrait fourni (chemin vide) si le personnage le demande.
            let wanted = cfg.face_photo.clone().or_else(|| g.face.uses_portrait().then(std::path::PathBuf::new));
            if rt.face_photo.as_ref().map(|(p, _)| p) != wanted.as_ref() {
                rt.face_photo = wanted.map(|p| {
                    let photo = if p.as_os_str().is_empty() {
                        crate::face::FacePhoto::portrait()
                    } else {
                        crate::face::FacePhoto::load(&p).map_err(|e| eprintln!("photo du visage : {e:#}")).ok()
                    };
                    (p, photo)
                });
            }
            rt.face_draw.photo = rt.face_photo.as_ref().and_then(|(_, p)| p.as_ref()).map_or(0, |p| p.key);
        }
        let counts_beats = self.rhythm.source != rhythm::Source::Manual;
        for i in 0..self.layers.len() {
            let (react, auto_on, mix_on) = {
                let cfg = &self.project.layers[i];
                (cfg.react, cfg.auto.enabled, cfg.mix.enabled && !cfg.mix.clips.is_empty())
            };
            let rt = &mut self.layers[i];
            if !react.enabled || !rhythm_on {
                rt.beat = rhythm::BeatState::default();
                continue;
            }
            rt.beat.step(&react, &pulse, dt);
            if pulse.beat && counts_beats {
                if lead && auto_on && react.auto_beats > 0 {
                    rt.auto_beats += 1;
                    if rt.auto_beats >= react.auto_beats {
                        rt.auto_beats = 0;
                        self.auto_next(i);
                    }
                }
                let rt = &mut self.layers[i];
                if lead && mix_on && react.mix_beats > 0 {
                    rt.mix_beats += 1;
                    if rt.mix_beats >= react.mix_beats {
                        rt.mix_beats = 0;
                        self.mix_next(ctx, i);
                    }
                }
            }
        }

        // Mode Auto : changement d'effet à intervalle régulier (ou sur les temps, plus haut).
        for i in 0..self.layers.len() {
            let auto = self.project.layers[i].auto;
            if lead && auto.enabled && !self.on_beats(i, |r| r.auto_beats) {
                self.layers[i].auto_timer += dt;
                if self.layers[i].auto_timer >= auto.interval.max(0.5) {
                    self.auto_next(i);
                }
            }
        }

        // Mix auto : séquence suivante quand la durée prévue est écoulée.
        for i in 0..self.layers.len() {
            let mix = &self.project.layers[i].mix;
            if !lead || !mix.enabled || mix.clips.is_empty() {
                continue;
            }
            let rt = &mut self.layers[i];
            // Le temps ne compte qu'une fois l'image affichée (pas pendant l'ouverture du fichier).
            if rt.active().is_some_and(VideoPlayer::has_frame) {
                rt.mix_timer += dt;
            }
            let timed_out = rt.mix_timer >= rt.mix_len && !self.on_beats(i, |r| r.mix_beats);
            if self.layers[i].active().is_none() || timed_out {
                self.mix_next(ctx, i);
            }
        }

        // Image de pré-visualisation → texture egui.
        if let Some(cue) = &self.cue {
            let guard = cue.slot.lock().unwrap();
            if let Some(frame) = guard.as_ref()
                && frame.id != self.cue_frame
            {
                self.cue_frame = frame.id;
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([frame.width as usize, frame.height as usize], &frame.data);
                match &mut self.cue_tex {
                    Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                    None => self.cue_tex = Some(ctx.load_texture("cue", image, egui::TextureOptions::LINEAR)),
                }
            }
        }

        let target = if self.blackout { 1.0 } else { 0.0 };
        let step = dt / 0.4;
        self.blackout_level += (target - self.blackout_level).clamp(-step, step);

        let title = format!(
            "OZ Mapping — {}{}",
            self.project_name(),
            if self.is_dirty() { " *" } else { "" }
        );
        if title != self.title {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        // Vidéo en lecture → on redessine en continu.
        ctx.request_repaint();
    }

    /// Le calque `i` change sur les temps (AUTO ou mix, selon `n`) plutôt qu'à la durée.
    /// En mode manuel il n'y a pas de temps réguliers : AUTO et mix gardent leur durée,
    /// les appuis sur T ne pilotent que les réactions.
    pub(super) fn on_beats(&self, i: usize, n: impl Fn(&rhythm::React) -> u32) -> bool {
        let react = &self.project.layers[i].react;
        react.enabled && n(react) > 0 && self.rhythm.active() && self.rhythm.source != rhythm::Source::Manual
    }

    /// Qualité automatique des visuels générés. Chaque visuel est chronométré sur la carte
    /// graphique : sa définition est choisie pour que l'ensemble tienne dans une part de la durée
    /// d'une image (les visuels légers restent entiers, les lourds sont réduits d'autant qu'il
    /// faut, tout de suite). En secours (carte sans chronomètre, lenteur venue d'ailleurs), la
    /// définition baisse quand l'image n'est plus fluide et remonte prudemment.
    fn gen_auto_tick(&mut self, dt: f32) {
        let (share, min_scale) = (self.gen_share, self.gen_min_scale);
        self.fps_top = (self.fps_top * 0.9995).max(self.fps).clamp(50.0, 165.0);
        let active = self.project.layers.iter().any(|l| l.generator.is_active());
        if self.gen_quality != crate::generator::GenQuality::Auto || !active || self.fps <= 1.0 {
            self.gen_auto_timer = 0.0;
            for rt in &mut self.layers {
                rt.gen_res = None;
                rt.gen_full_mpx = 0.0;
            }
            return;
        }
        // Coût à pleine définition de chaque visuel dessiné à la dernière image.
        let mut full: Vec<(usize, f32)> = Vec::new();
        if let Some(renderer) = &self.renderer {
            let r = renderer.lock().unwrap();
            for (i, rt) in self.layers.iter_mut().enumerate() {
                let mpx = std::mem::take(&mut rt.gen_full_mpx);
                if mpx <= 0.0 {
                    continue;
                }
                let patterns = (rt.gen_from.0, rt.gen_shown.0);
                let known = self.gen_costs.iter().position(|(p, _)| *p == patterns);
                let per_mpx = match r.gen_cost(rt.uid).filter(|c| c.patterns == patterns && c.samples >= 2) {
                    Some(c) => {
                        match known {
                            Some(k) => self.gen_costs[k].1 = c.ms_per_mpx,
                            None => self.gen_costs.push((patterns, c.ms_per_mpx)),
                        }
                        c.ms_per_mpx
                    }
                    None => match known {
                        Some(k) => self.gen_costs[k].1,
                        // Pas encore mesuré : la définition actuelle est gardée.
                        None => continue,
                    },
                };
                full.push((i, per_mpx * mpx));
            }
        }
        // Partage du temps : les moins chers d'abord, entiers s'ils tiennent dans leur part.
        full.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut left = 1000.0 / self.fps_top * share * self.gen_auto * self.gen_auto;
        let mut lowered = false;
        // La définition minimale cède avant que l'image saccade : elle ne tient que tant que
        // les visuels tiennent, à eux seuls, dans la durée d'une image de l'écran.
        let floor_part = 1000.0 / self.fps_top.max(60.0) / full.len().max(1) as f32;
        let mut floored = false;
        for (n, (i, cost)) in full.iter().enumerate() {
            let part = left / (full.len() - n) as f32;
            let fluid = (part / cost.max(1e-3)).min(1.0).sqrt();
            let floor = min_scale.min((floor_part / cost.max(1e-3)).sqrt());
            floored |= floor > fluid;
            let want = fluid.max(floor);
            self.layers[*i].gen_want = fluid;
            left -= cost.min(part);
            let rt = &mut self.layers[*i];
            let now = rt.gen_res.unwrap_or(1.0);
            rt.gen_res_hold = (rt.gen_res_hold - dt).max(0.0);
            // Baisse immédiate ; remontée seulement avec de la marge, et pas plus d'une par seconde.
            if want < now * 0.93 {
                rt.gen_res = Some(want);
                rt.gen_res_hold = 1.0;
                lowered = true;
            } else if want > now * 1.12 && rt.gen_res_hold <= 0.0 {
                rt.gen_res = Some((want * 0.97).min(1.0));
                rt.gen_res_hold = 1.0;
            } else if rt.gen_res.is_none() {
                rt.gen_res = Some(now);
            }
        }
        // OZ_GEN_COST=1 : coût et définition des visuels, une fois par seconde (essais).
        if std::env::var_os("OZ_GEN_COST").is_some() && (self.start.elapsed().as_secs_f32() % 1.0) < dt {
            let list: Vec<String> =
                full.iter().map(|(i, c)| format!("calque {} : {c:.1} ms entier, part {:.2}", i + 1, self.layers[*i].gen_res.unwrap_or(1.0))).collect();
            println!("visuels : {:.0} i/s (écran {:.0}), secours {:.2} | {}", self.fps, self.fps_top, self.gen_auto, list.join(" | "));
        }
        if lowered {
            // La baisse vient d'être faite : on laisse à la cadence le temps de remonter.
            self.gen_auto_timer = -1.0;
        }
        // Quand c'est la définition minimale qui retient la cadence (choix de l'utilisateur),
        // le secours n'a rien à corriger.
        let (low, high) = (self.fps_top * 0.8, self.fps_top * 0.95);
        self.gen_auto_timer += dt;
        self.gen_auto_hold = (self.gen_auto_hold - dt).max(0.0);
        if self.gen_auto_timer > 1.0 && self.fps < low && self.gen_auto > 0.35 && !floored {
            self.gen_auto = (self.gen_auto * 0.85).max(0.35);
            self.gen_auto_timer = 0.0;
            self.gen_auto_hold = 20.0;
        } else if self.gen_auto_timer > 4.0 && self.fps > high && self.gen_auto < 1.0 && self.gen_auto_hold <= 0.0 {
            self.gen_auto = (self.gen_auto / 0.85).min(1.0);
            self.gen_auto_timer = 0.0;
            // Si la machine ne suit pas à ce cran, on y reviendra moins vite.
            self.gen_auto_hold = 10.0;
        }
    }

    /// Image d'une sortie : les calques qui lui sont attribués.
    pub(super) fn draw_params_for(&mut self, out: usize) -> DrawParams {
        let mut layers = Vec::new();
        let n_out = self.project.outputs.len().max(1);
        let out_size = self.out_size(out);
        // Le masque est rastérisé à 1024 px de large, aux proportions de la sortie.
        let aspect = (out_size.x / out_size.y.max(1.0)).clamp(0.2, 5.0);
        let mask_size = (1024u32, ((1024.0 / aspect).round() as u32).clamp(64, 4096));
        let to_mask_px = mask_size.0 as f32 / out_size.x.max(1.0);
        let rhythm_on = self.rhythm.active();
        let pulse = self.rhythm.pulse;
        // Champ de forme : moitié de la définition du masque (il varie en douceur).
        let shape_size = (mask_size.0 / 2, mask_size.1 / 2);
        let sketch = self.sketch_source();
        let camera = self.camera_source();
        let group_lights = self.group_lights();
        let (quality, auto_scale) = (self.gen_quality, self.gen_auto);
        for (li, (rt, cfg)) in self.layers.iter_mut().zip(&self.project.layers).enumerate() {
            // Visibilité et opacité du groupe comprises.
            let mut opacity = self.project.layer_opacity(li);
            if !self.project.layer_visible(li) || opacity <= 0.0 || cfg.output.min(n_out - 1) != out {
                continue;
            }
            let mut effects = if self.bypass_fx {
                Effects::default()
            } else if cfg.react.enabled && rhythm_on {
                cfg.react.apply(&cfg.effects, &pulse, &rt.beat)
            } else {
                cfg.effects
            };
            // LFO du calque : les réglages oscillent autour de la valeur de leur curseur.
            let lfo_time = crate::lfo::Clock { time: self.start.elapsed().as_secs_f64(), beat: self.rhythm.beat_pos };
            if !self.bypass_fx && !cfg.lfos.is_empty() {
                effects = crate::lfo::apply_fx(&cfg.lfos, &effects, lfo_time);
            }
            let gen_lfo = |param: crate::lfo::GenParam, base: f32| crate::lfo::apply_gen(&cfg.lfos, param, base, lfo_time);
            // Effet de son groupe : lumière et couleur de ce calque à cet instant.
            if let Some(Some((light, fx))) = group_lights.get(li) {
                opacity *= fx.dim + (1.0 - fx.dim) * light.level;
                if fx.palette != crate::group_fx::GroupPalette::White && fx.tint > 0.0 {
                    effects.tint = light.color;
                    effects.tint_amount = effects.tint_amount.max(fx.tint);
                }
                effects.brightness += 0.12 * light.level;
                if opacity <= 0.001 {
                    continue;
                }
            }
            let feather = cfg.mask.feather / out_size.y.max(1.0) / 2.0;
            // Dessin à distance : il remplace la vidéo du calque.
            // La caméra (éléments colorés à alpha prémultiplié, ou son image) remplace aussi la vidéo.
            let replaced = cfg.sketch || cfg.camera;
            let drawn: Option<(SourceRef, bool)> = if cfg.camera {
                camera.clone()
            } else if cfg.sketch {
                sketch.clone().map(|s| (s, true))
            } else {
                None
            };
            if rt.uid == 0 {
                rt.uid = video::new_source_uid();
            }
            let mesh = rt.mesh(&cfg.warp);
            // Shaders ISF du visuel (motif de départ et d'arrivée), avec les réglages du calque.
            let mut isf = Vec::new();
            let mut isf_rev = 0u64;
            for id in [rt.gen_from.0, rt.gen_shown.0].into_iter().filter_map(Pattern::isf) {
                if isf.iter().any(|d: &crate::isf_gpu::IsfDraw| d.id == id) {
                    continue;
                }
                let Some(shader) = crate::isf::get(id) else { continue };
                let mut values: Vec<(String, [f32; 4])> =
                    cfg.isf_params.get(&shader.name).map_or(Vec::new(), |m| m.iter().map(|(k, v)| (k.clone(), *v)).collect());
                for l in &cfg.lfos {
                    let crate::lfo::Target::Shader { shader: name, input } = &l.target else { continue };
                    let Some(i) = shader.inputs.iter().find(|i| name == &shader.name && &i.name == input) else { continue };
                    let k = match values.iter().position(|(n, _)| n == input) {
                        Some(k) => k,
                        None => {
                            values.push((input.clone(), i.default));
                            values.len() - 1
                        }
                    };
                    values[k].1[0] = l.moved(values[k].1[0], i.min[0], i.max[0], lfo_time);
                }
                let beat = rhythm_on && pulse.beat;
                for (_, v) in &values {
                    for x in v {
                        isf_rev = isf_rev.wrapping_mul(0x0100_0000_01b3).wrapping_add(u64::from(x.to_bits()));
                    }
                }
                isf_rev = isf_rev.wrapping_mul(31).wrapping_add(u64::from(id)).wrapping_add(u64::from(beat)).wrapping_add(shader.version << 8);
                let sound = if rhythm_on { [pulse.level, pulse.bass, pulse.high] } else { [0.0; 3] };
                isf.push(crate::isf_gpu::IsfDraw { id, values, beat, sound });
            }
            // Définition du visuel : celle de la surface sur la sortie, à la qualité choisie
            // (par crans de 32 px : pas de nouvelle texture à chaque retouche de la surface).
            let gen_size = if rt.gen_from.0 != Pattern::Off || rt.gen_shown.0 != Pattern::Off {
                let (du, dv) = crate::renderer::mesh_density(&mesh, (out_size.x, out_size.y));
                let heavy = rt.gen_from.0.is_3d() || rt.gen_shown.0.is_3d();
                let full = dv.max(du / aspect).clamp(96.0, 4320.0);
                rt.gen_full_mpx = full * full * aspect * 1e-6;
                // En automatique, la part mesurée pour ce visuel dès qu'elle est connue.
                let scale = match rt.gen_res {
                    Some(s) if quality == crate::generator::GenQuality::Auto => s,
                    _ => quality.scale(auto_scale, heavy),
                };
                let h = full * scale;
                let h = ((h / 32.0).ceil() * 32.0).clamp(96.0, 4320.0).min(8192.0 / aspect);
                ((h * aspect).round() as u32, h as u32)
            } else {
                (0, 0)
            };
            layers.push(LayerDraw {
                id: rt.uid,
                // Calque du dessin sans serveur (onglet fermé, rien de dessiné) : pas d'image, et
                // surtout pas la vidéo (non décodée) qu'il remplace.
                a: drawn.as_ref().map(|d| d.0.clone()).or_else(|| rt.current.as_ref().filter(|_| !replaced).map(source)),
                src_alpha: drawn.as_ref().is_some_and(|d| d.1),
                b: if replaced { None } else { rt.next.as_ref().map(source) },
                mix: if drawn.is_some() { 0.0 } else { rt.fade.clamp(0.0, 1.0) },
                mesh,
                isf,
                mask: cfg
                    .mask
                    .is_active()
                    .then(|| rt.mask(&cfg.mask, mask_size, cfg.mask.feather * to_mask_px)),
                shape: (cfg.mask.is_active() && effects.uses_shape())
                    .then(|| rt.shape(&cfg.mask, shape_size, feather)),
                generator: GenDraw {
                    from: rt.gen_from.0,
                    from_palette: rt.gen_from.1,
                    to: rt.gen_shown.0,
                    to_palette: rt.gen_shown.1,
                    fade: rt.gen_fade,
                    mix: gen_lfo(crate::lfo::GenParam::Mix, cfg.generator.mix),
                    time: rt.gen_time,
                    hue: gen_lfo(crate::lfo::GenParam::Hue, cfg.generator.hue) + rt.gen_hue,
                    scale: gen_lfo(crate::lfo::GenParam::Scale, cfg.generator.scale),
                    detail: gen_lfo(crate::lfo::GenParam::Detail, cfg.generator.detail),
                    aspect,
                    paint: rt.paint_draw,
                    road: rt.road_draw,
                    face: rt.face_draw,
                    chem: rt.chem_draw,
                    size: gen_size,
                    isf_rev,
                },
                face_photo: rt.face_photo.as_ref().and_then(|(_, p)| p.clone()).filter(|_| rt.face_draw.photo != 0),
                // Destruction : réglage manuel, boucle ou « Casser ! », le plus avancé des trois.
                shatter: effects
                    .shatter_amount
                    .max(Effects::shatter_cycle(rt.phases.shatter))
                    .max(rt.shatter_shot.map_or(0.0, Effects::shatter_cycle)),
                shatter_center: if cfg.mask.is_active() { cfg.mask.centroid() } else { [0.5, 0.5] },
                effects,
                opacity,
                blend: cfg.blend,
                fit: cfg.fit,
                media_rotate: cfg.media_rotate,
                surface_aspect: cfg.warp.aspect((out_size.x, out_size.y)),
                grid: self.grid,
                phases: if self.bypass_fx { Phases::default() } else { rt.phases },
            });
        }
        // Calage de la caméra, mémorisation du fond : cette sortie en noir ou en blanc.
        let forced = self.camera.forced(out, &self.project.camera);
        if forced == Some(false) {
            layers.clear();
        }
        DrawParams {
            layers,
            time: self.start.elapsed().as_secs_f32(),
            master: if forced.is_some() { 1.0 } else { self.project.master * (1.0 - self.blackout_level) },
            white: forced == Some(true)
                || forced.is_none() && (self.white_screen || self.cutout.as_ref().is_some_and(|ed| ed.white)),
        }
    }

    /// Effets de groupe : pour chaque calque d'un groupe animé, sa lumière et l'effet du groupe.
    pub(super) fn group_lights(&self) -> Vec<Option<(crate::group_fx::Light, crate::group_fx::GroupEffect)>> {
        let mut out = vec![None; self.project.layers.len()];
        let now = self.clock();
        let beats = self.rhythm.tempo.beat_at(now);
        let sound = if self.rhythm.active() { self.rhythm.pulse.level } else { 0.0 };
        for g in &self.project.groups {
            let fx = g.fx;
            if fx.kind == crate::group_fx::GroupFx::Off {
                continue;
            }
            let members = self.project.group_members(g.id);
            let n = members.len();
            let phase = if fx.sync { beats } else { now } * f64::from(fx.speed.max(0.01));
            for (pos, &li) in members.iter().enumerate() {
                // La liste montre le haut d'abord : « vers le bas » part du calque le plus haut.
                let k = if fx.upward { pos } else { n - 1 - pos };
                out[li] = Some((fx.light(k, n, phase, sound), fx));
            }
        }
        out
    }

    /// Battement des temps (0..1, 1 sur le temps puis décroît) : rythme actif, sinon tempo tapé.
    pub(super) fn beat_env(&self) -> f32 {
        if self.rhythm.active() {
            self.rhythm.pulse.env
        } else {
            let t = &self.rhythm.tempo;
            let since = t.beat_at(self.clock()).rem_euclid(1.0) * 60.0 / f64::from(t.bpm.max(1.0));
            (-(since as f32) * 7.0).exp()
        }
    }

    /// Horloge du rythme (secondes depuis le lancement).
    pub(super) fn clock(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    /// Tap tempo : passe en mode tempo si aucun rythme n'est actif.
    pub(super) fn tap(&mut self) {
        let now = self.clock();
        self.rhythm.tap(now);
    }
}

//! Bibliothèques ISF en ligne : dépôts GitHub de shaders open source, parcourus et installés
//! depuis l'app (collection Vidvox, dépôts d'auteurs, ou n'importe quel dépôt ajouté).
//!
//! Rien n'est téléchargé sans une demande explicite : la liste d'un dépôt (gardée ensuite sur
//! le disque), puis les shaders choisis, copiés dans le dossier ISF de l'app.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Dépôts proposés d'office.
pub const DEFAULT_REPOS: [&str; 2] = ["Vidvox/ISF-Files", "bareimage/ISF"];

/// Contenu d'un dépôt.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RepoInfo {
    pub description: String,
    /// Licence déclarée par le dépôt (identifiant SPDX), s'il y en a une.
    pub license: Option<String>,
    pub branch: String,
    /// Shaders (`.fs`), chemins dans le dépôt.
    pub shaders: Vec<String>,
    /// Autres fichiers utiles : `.vs` et images.
    pub others: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RepoState {
    pub info: Option<RepoInfo>,
    pub loading: bool,
    pub error: Option<String>,
    /// Installation en cours : fichiers faits, à faire.
    pub progress: Option<(usize, usize)>,
}

#[derive(Clone, Default)]
pub struct Store {
    state: Arc<Mutex<HashMap<String, RepoState>>>,
    /// Shaders installés à la demande, à mettre sur le calque dès qu'ils sont lus.
    ready: Arc<Mutex<Vec<String>>>,
}

/// `https://github.com/auteur/depot/…` ou `auteur/depot` → `auteur/depot`.
pub fn parse_repo(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches('/').trim_end_matches(".git");
    let t = t.split("github.com/").last()?;
    let mut parts = t.split('/').filter(|p| !p.is_empty());
    let (owner, repo) = (parts.next()?, parts.next()?);
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (ok(owner) && ok(repo)).then(|| format!("{owner}/{repo}"))
}

/// Dossier où les shaders d'un dépôt sont installés.
pub fn folder(repo: &str) -> Option<PathBuf> {
    Some(crate::isf::user_folder()?.join(repo.replace('/', " - ")))
}

fn cache_path(repo: &str) -> Option<PathBuf> {
    let dir = crate::isf::user_folder()?.join(".catalogues");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(format!("{}.json", repo.replace('/', "__"))))
}

/// Nom du shader d'un chemin du dépôt (`Dossier/Mon Shader.fs` → `Mon Shader`).
pub fn stem(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(s, _)| s)
}

/// Fichier installé d'un shader du dépôt.
pub fn installed_path(repo: &str, path: &str) -> Option<PathBuf> {
    Some(folder(repo)?.join(path.rsplit('/').next()?))
}

fn encode(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(25))).user_agent("isf-reader").build().into()
}

fn get_text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::StatusCode(403) | ureq::Error::StatusCode(429) => "GitHub limite le nombre de demandes : réessayez dans une heure".to_owned(),
        ureq::Error::StatusCode(404) => "introuvable (dépôt privé ou adresse erronée ?)".to_owned(),
        e => format!("réseau : {e}"),
    })?;
    resp.body_mut().read_to_string().map_err(|e| format!("réseau : {e}"))
}

fn get_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let mut resp = agent.get(url).call().map_err(|e| format!("réseau : {e}"))?;
    resp.body_mut().with_config().limit(32 * 1024 * 1024).read_to_vec().map_err(|e| format!("réseau : {e}"))
}

fn fetch_info(repo: &str) -> Result<RepoInfo, String> {
    let agent = agent();
    let meta: Value = serde_json::from_str(&get_text(&agent, &format!("https://api.github.com/repos/{repo}"))?).map_err(|e| e.to_string())?;
    let branch = meta["default_branch"].as_str().unwrap_or("main").to_owned();
    let tree: Value =
        serde_json::from_str(&get_text(&agent, &format!("https://api.github.com/repos/{repo}/git/trees/{}?recursive=1", encode(&branch)))?)
            .map_err(|e| e.to_string())?;
    let mut shaders = Vec::new();
    let mut others = Vec::new();
    for item in tree["tree"].as_array().into_iter().flatten() {
        let (Some(path), Some("blob")) = (item["path"].as_str(), item["type"].as_str()) else { continue };
        let ext = path.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_lowercase());
        match ext.as_str() {
            "fs" => shaders.push(path.to_owned()),
            "vs" | "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp" => others.push(path.to_owned()),
            _ => {}
        }
    }
    shaders.sort_by_key(|p| stem(p).to_lowercase());
    let license = meta["license"]["spdx_id"].as_str().filter(|s| *s != "NOASSERTION").map(str::to_owned);
    Ok(RepoInfo { description: meta["description"].as_str().unwrap_or("").to_owned(), license, branch, shaders, others })
}

/// Télécharge un shader (son `.vs` et ses images s'il en a) dans le dossier du dépôt.
fn download(agent: &ureq::Agent, repo: &str, info: &RepoInfo, path: &str) -> Result<(), String> {
    let dir = folder(repo).ok_or("dossier de l'app introuvable")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let raw = |p: &str| format!("https://raw.githubusercontent.com/{repo}/{}/{}", encode(&info.branch), encode(p));
    let src = get_text(agent, &raw(path))?;
    let file = path.rsplit('/').next().unwrap_or(path);
    let parent = path.rsplit_once('/').map_or("", |(d, _)| d);
    let vs = format!("{}.vs", path.rsplit_once('.').map_or(path, |(s, _)| s));
    if info.others.contains(&vs) {
        let text = get_text(agent, &raw(&vs))?;
        std::fs::write(dir.join(vs.rsplit('/').next().unwrap_or(&vs)), text).map_err(|e| e.to_string())?;
    }
    // Images du shader : chemins relatifs à son dossier, gardés tels quels à côté de lui.
    if let Ok(shader) = crate::isf::parse(stem(path), &src, None, None) {
        for (_, img) in &shader.imported {
            let rel = img.to_string_lossy().replace('\\', "/");
            if rel.starts_with('/') || rel.split('/').any(|p| p == "..") {
                continue;
            }
            let remote = if parent.is_empty() { rel.clone() } else { format!("{parent}/{rel}") };
            if let Ok(bytes) = get_bytes(agent, &raw(&remote)) {
                let to = dir.join(&rel);
                if let Some(d) = to.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                let _ = std::fs::write(to, bytes);
            }
        }
    }
    std::fs::write(dir.join(file), src).map_err(|e| e.to_string())
}

impl Store {
    pub fn state(&self, repo: &str) -> RepoState {
        self.state.lock().unwrap().get(repo).cloned().unwrap_or_default()
    }

    fn update(&self, repo: &str, f: impl FnOnce(&mut RepoState)) {
        f(self.state.lock().unwrap().entry(repo.to_owned()).or_default());
    }

    /// Liste gardée sur le disque lors d'une visite précédente (aucun accès au réseau).
    pub fn load_cached(&self, repo: &str) {
        if self.state.lock().unwrap().contains_key(repo) {
            return;
        }
        let info = cache_path(repo).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok());
        self.update(repo, |s| s.info = info);
    }

    /// Demande à GitHub la liste des shaders du dépôt.
    pub fn fetch(&self, repo: &str, ctx: &eframe::egui::Context) {
        if self.state(repo).loading {
            return;
        }
        self.update(repo, |s| {
            s.loading = true;
            s.error = None;
        });
        let (me, repo, ctx) = (self.clone(), repo.to_owned(), ctx.clone());
        std::thread::spawn(move || {
            let result = fetch_info(&repo);
            if let (Ok(info), Some(path)) = (&result, cache_path(&repo)) {
                let _ = std::fs::write(path, serde_json::to_string(info).unwrap_or_default());
            }
            me.update(&repo, |s| {
                s.loading = false;
                match result {
                    Ok(info) => s.info = Some(info),
                    Err(e) => s.error = Some(e),
                }
            });
            ctx.request_repaint();
        });
    }

    /// Installe des shaders du dépôt (`paths`) ; `then_use` : mettre le premier sur le calque
    /// sélectionné dès qu'il est prêt.
    pub fn install(&self, repo: &str, paths: Vec<String>, then_use: bool, ctx: &eframe::egui::Context) {
        let state = self.state(repo);
        let Some(info) = state.info else { return };
        if state.progress.is_some() || paths.is_empty() {
            return;
        }
        self.update(repo, |s| {
            s.progress = Some((0, paths.len()));
            s.error = None;
        });
        let (me, repo, ctx) = (self.clone(), repo.to_owned(), ctx.clone());
        std::thread::spawn(move || {
            let agent = agent();
            let mut failed = Vec::new();
            for (k, path) in paths.iter().enumerate() {
                if let Err(e) = download(&agent, &repo, &info, path) {
                    failed.push(format!("{} : {e}", stem(path)));
                }
                me.update(&repo, |s| s.progress = Some((k + 1, paths.len())));
                ctx.request_repaint();
            }
            crate::isf::rescan();
            if then_use && failed.is_empty() {
                me.ready.lock().unwrap().push(stem(&paths[0]).to_owned());
            }
            me.update(&repo, |s| {
                s.progress = None;
                if !failed.is_empty() {
                    let more = if failed.len() > 1 { format!(" (et {} autres)", failed.len() - 1) } else { String::new() };
                    s.error = Some(format!("{}{more}", failed[0]));
                }
            });
            ctx.request_repaint();
        });
    }

    /// Shader installé à la demande et désormais lu par la bibliothèque : son identifiant.
    pub fn take_ready(&self) -> Option<u32> {
        let mut ready = self.ready.lock().unwrap();
        let k = ready.iter().position(|name| crate::isf::get(crate::isf::id_of(name)).is_some())?;
        Some(crate::isf::id_of(&ready.remove(k)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_addresses() {
        assert_eq!(parse_repo("https://github.com/bareimage/ISF").as_deref(), Some("bareimage/ISF"));
        assert_eq!(parse_repo("github.com/Vidvox/ISF-Files/tree/master/ISF").as_deref(), Some("Vidvox/ISF-Files"));
        assert_eq!(parse_repo(" Vidvox/ISF-Files.git ").as_deref(), Some("Vidvox/ISF-Files"));
        assert_eq!(parse_repo("pas une adresse"), None);
    }

    /// Essai réel (réseau) : `OZ_ISF_DIR=/tmp/x cargo test online -- --ignored`.
    #[test]
    #[ignore]
    fn online_fetch_and_install() {
        assert!(std::env::var_os("OZ_ISF_DIR").is_some(), "OZ_ISF_DIR requis : pas d'essai dans le vrai dossier");
        for repo in DEFAULT_REPOS {
            let info = fetch_info(repo).unwrap();
            assert!(info.shaders.len() > 20, "{repo} : {}", info.shaders.len());
            let path = &info.shaders[0];
            download(&agent(), repo, &info, path).unwrap();
            let file = installed_path(repo, path).unwrap();
            let src = std::fs::read_to_string(&file).unwrap();
            crate::isf::parse(stem(path), &src, None, None).unwrap();
            println!("{repo} : {} shaders, licence {:?}, installé {}", info.shaders.len(), info.license, file.display());
        }
    }

    #[test]
    fn paths() {
        assert_eq!(stem("Release.2/IM-RayLab.fs"), "IM-RayLab");
        assert_eq!(encode("ISF/Bad TV.fs"), "ISF/Bad%20TV.fs");
    }
}

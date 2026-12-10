//! Caméra en direct : webcam, iPhone posé près du Mac (Caméra de continuité), caméra USB…,
//! lue par ffmpeg comme une vidéo sans fin ; ou caméra de l'app iPad, envoyée par le réseau.
//!
//! Les images arrivent dans un `FrameSlot` (la plus récente seulement), réduites à `MAX_WIDTH`
//! de large : la détection des objets n'a pas besoin de plus, et la copie reste légère.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::video::{self, Frame, FrameSlot};

/// Largeur maximale des images de la caméra.
pub const MAX_WIDTH: u32 = 640;
/// Après une coupure (caméra débranchée, iPhone éloigné), nouvel essai au bout de ce délai.
const RETRY: Duration = Duration::from_secs(2);

/// D'où viennent les images.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CamSource {
    #[default]
    None,
    /// Caméra du système, par son nom (tel que ffmpeg le donne).
    Device(String),
    /// Caméra de l'app iPad d'OZ Mapping.
    Ipad,
}

impl CamSource {
    pub fn label(&self) -> String {
        match self {
            CamSource::None => "Aucune".into(),
            CamSource::Device(name) => name.clone(),
            CamSource::Ipad => "iPad (app OZ Mapping)".into(),
        }
    }
}

/// Caméras vues par le système (sans les captures d'écran).
pub fn list_devices() -> Vec<String> {
    if cfg!(target_os = "linux") {
        let mut v: Vec<String> = std::fs::read_dir("/dev")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().filter(|n| n.starts_with("video")).map(|n| format!("/dev/{n}")))
            .collect();
        v.sort();
        return v;
    }
    let args: &[&str] = if cfg!(windows) {
        &["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i", "dummy"]
    } else {
        &["-hide_banner", "-f", "avfoundation", "-list_devices", "true", "-i", ""]
    };
    let Ok(out) = video::tool_command("ffmpeg").args(args).stdin(Stdio::null()).output() else {
        return Vec::new();
    };
    parse_devices(&String::from_utf8_lossy(&out.stderr))
}

/// Lit la liste des caméras dans le texte de ffmpeg (avfoundation ou dshow).
fn parse_devices(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut video_part = false;
    for line in text.lines() {
        // Le préfixe « [AVFoundation indev @ 0x…] » ou « [dshow @ 0x…] » est retiré.
        let body = match line.find("] ") {
            Some(k) if line.starts_with('[') => &line[k + 2..],
            _ => line,
        };
        // dshow : "Nom" (video)
        if let Some(rest) = body.strip_suffix(" (video)") {
            if let Some(name) = rest.trim().strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
                out.push(name.to_string());
            }
            continue;
        }
        if body.contains("video devices:") {
            video_part = true;
            continue;
        }
        if body.contains("audio devices:") {
            video_part = false;
            continue;
        }
        if video_part {
            // avfoundation : [0] Nom
            if let Some((_, name)) = body.strip_prefix('[').and_then(|r| r.split_once("] ")) {
                if !name.starts_with("Capture screen") {
                    out.push(name.trim().to_string());
                }
            }
        }
    }
    out
}

/// État de la capture.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Starting,
    Running,
    /// Erreur (nouvel essai automatique ensuite).
    Failed(String),
}

struct Shared {
    stop: AtomicBool,
    child: Mutex<Option<Child>>,
    status: Mutex<Status>,
    slot: FrameSlot,
}

/// Caméra du système en cours de lecture (arrêtée quand on la lâche).
pub struct Capture {
    shared: Arc<Shared>,
    uid: u64,
    name: String,
}

impl Capture {
    pub fn start(name: &str, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            child: Mutex::new(None),
            status: Mutex::new(Status::Starting),
            slot: Arc::new(Mutex::new(None)),
        });
        {
            let shared = shared.clone();
            let name = name.to_string();
            let _ = std::thread::Builder::new()
                .name("camera".into())
                .spawn(move || capture_loop(&shared, &name, &repaint));
        }
        Self { shared, uid: video::new_source_uid(), name: name.to_string() }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn source(&self) -> (u64, FrameSlot) {
        (self.uid, self.shared.slot.clone())
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.shared.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Réglage de la caméra demandé à ffmpeg (macOS : il faut un format et une cadence que la
/// caméra accepte, sinon elle refuse de démarrer).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mode {
    size: Option<(u32, u32)>,
    fps: Option<f32>,
}

/// Entrée ffmpeg de la caméra.
fn input_args(name: &str, mode: Mode) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    if cfg!(windows) {
        a.extend(["-f".into(), "dshow".into(), "-i".into(), format!("video={name}")]);
    } else if cfg!(target_os = "linux") {
        a.extend(["-f".into(), "v4l2".into(), "-i".into(), name.into()]);
    } else {
        a.extend(["-f".into(), "avfoundation".into()]);
        if let Some(fps) = mode.fps {
            a.extend(["-framerate".into(), format!("{fps}")]);
        }
        if let Some((w, h)) = mode.size {
            a.extend(["-video_size".into(), format!("{w}x{h}")]);
        }
        a.extend(["-i".into(), format!("{}:none", device_id(name))]);
    }
    a
}

/// Nom de la caméra pour avfoundation ; un nom qui contient « : » passe par son numéro.
fn device_id(name: &str) -> String {
    if name.contains(':') {
        list_devices().iter().position(|n| n == name).map(|k| k.to_string()).unwrap_or_else(|| "0".into())
    } else {
        name.to_string()
    }
}

/// Formats proposés par une caméra (macOS) : ffmpeg les liste quand on demande une taille
/// impossible, sans ouvrir la caméra.
fn mac_modes(name: &str) -> Vec<(u32, u32, f32, f32)> {
    let out = video::tool_command("ffmpeg")
        .args(["-hide_banner", "-f", "avfoundation", "-video_size", "1x1", "-i", &format!("{}:none", device_id(name))])
        .args(["-frames:v", "1", "-f", "null", "-"])
        .stdin(Stdio::null())
        .output();
    out.map(|o| parse_modes(&String::from_utf8_lossy(&o.stderr))).unwrap_or_default()
}

/// Lignes « 1280x720@[15.000000 30.000000]fps » : largeur, hauteur, cadences mini et maxi.
fn parse_modes(text: &str) -> Vec<(u32, u32, f32, f32)> {
    text.lines()
        .filter_map(|l| {
            let body = l.rsplit("] ").next()?.trim();
            let (size, rates) = body.split_once("@[")?;
            let (w, h) = size.split_once('x')?;
            let rates = rates.strip_suffix("]fps")?;
            let mut r = rates.split_whitespace().filter_map(|v| v.parse::<f32>().ok());
            let lo = r.next()?;
            let hi = r.last().unwrap_or(lo);
            Some((w.parse().ok()?, h.parse().ok()?, lo, hi))
        })
        .collect()
}

/// Format choisi : paysage, le plus proche de 1280×720 (assez fin pour la détection, sans
/// décoder des images inutilement grandes), à 30 images/s si possible.
fn pick_mode(modes: &[(u32, u32, f32, f32)]) -> Option<Mode> {
    let target = 1280.0 * 720.0;
    let score = |&(w, h, _, _): &(u32, u32, f32, f32)| {
        let area = (w * h) as f32;
        // Portrait fortement pénalisé ; trop petit un peu plus que trop grand.
        let portrait = if h > w { 100.0 } else { 0.0 };
        let ratio = if area < target { target / area * 1.5 } else { area / target };
        portrait + ratio
    };
    let best = modes.iter().min_by(|a, b| score(a).total_cmp(&score(b)))?;
    let fps = if (best.2..=best.3).contains(&30.0) { 30.0 } else { best.3 };
    Some(Mode { size: Some((best.0, best.1)), fps: Some(fps) })
}

/// Taille de l'image de sortie lue dans le texte de ffmpeg (« Output #0 … Video: … 640x360 »).
fn parse_output_size(line: &str) -> Option<(u32, u32)> {
    let video = line.split_once("Video:")?.1;
    video.split([' ', ',']).find_map(|tok| {
        let (w, h) = tok.split_once('x')?;
        let (w, h) = (w.parse().ok()?, h.parse().ok()?);
        (w > 0 && h > 0).then_some((w, h))
    })
}

fn capture_loop(shared: &Shared, name: &str, repaint: &(dyn Fn() + Send + Sync)) {
    while !shared.stop.load(Ordering::Relaxed) {
        // macOS : le format de la caméra, sinon des cadences courantes l'une après l'autre.
        let modes: Vec<Mode> = if cfg!(target_os = "macos") {
            let mut v: Vec<Mode> = pick_mode(&mac_modes(name)).into_iter().collect();
            v.extend([30.0, 15.0, 25.0, 60.0, 24.0].map(|f| Mode { size: None, fps: Some(f) }));
            v.push(Mode { size: None, fps: None });
            v
        } else {
            vec![Mode { size: None, fps: None }]
        };
        let mut last_error = String::from("la caméra ne répond pas");
        let mut ran = false;
        for mode in modes {
            if shared.stop.load(Ordering::Relaxed) {
                return;
            }
            match run_once(shared, name, mode, repaint) {
                Ok(()) => {
                    ran = true;
                    break;
                }
                Err((msg, mode_problem)) => {
                    last_error = msg;
                    if !mode_problem {
                        break;
                    }
                }
            }
        }
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        *shared.status.lock().unwrap() = Status::Failed(if ran { "caméra coupée, nouvel essai…".into() } else { last_error });
        repaint();
        std::thread::sleep(RETRY);
    }
}

/// Une session de lecture. Erreur : (message, le format ou la cadence est en cause).
fn run_once(shared: &Shared, name: &str, mode: Mode, repaint: &(dyn Fn() + Send + Sync)) -> Result<(), (String, bool)> {
    let mut cmd = video::tool_command("ffmpeg");
    cmd.args(["-hide_banner", "-nostats", "-fflags", "nobuffer", "-flags", "low_delay"])
        .args(input_args(name, mode))
        .args(["-an", "-vf", &format!("scale='min({MAX_WIDTH},iw)':-2"), "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| (format!("impossible de lancer ffmpeg : {e}"), false))?;
    let mut stdout = child.stdout.take().ok_or(("pas de sortie ffmpeg".to_string(), false))?;
    let stderr = child.stderr.take().ok_or(("pas de sortie ffmpeg".to_string(), false))?;
    *shared.child.lock().unwrap() = Some(child);

    // Le texte de ffmpeg est lu à part : il donne la taille des images, puis les erreurs.
    let (size_tx, size_rx) = mpsc::channel();
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let log = log.clone();
        std::thread::spawn(move || {
            let mut in_output = false;
            let mut sent = false;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if line.starts_with("Output #0") {
                    in_output = true;
                }
                if in_output && !sent {
                    if let Some(s) = parse_output_size(&line) {
                        sent = true;
                        let _ = size_tx.send(s);
                    }
                }
                let mut l = log.lock().unwrap();
                l.push(line);
                if l.len() > 40 {
                    l.remove(0);
                }
            }
        });
    }
    let kill = || {
        if let Some(mut c) = shared.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    };
    // L'autorisation d'accès à la caméra peut être demandée à ce moment : on attend un peu.
    let deadline = Instant::now() + Duration::from_secs(20);
    let size = loop {
        match size_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(s) => break Some(s),
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let exited = shared.child.lock().unwrap().as_mut().is_none_or(|c| matches!(c.try_wait(), Ok(Some(_))));
                if exited || shared.stop.load(Ordering::Relaxed) || Instant::now() > deadline {
                    // Laisse au fil du texte le temps de tout lire.
                    std::thread::sleep(Duration::from_millis(100));
                    break None;
                }
            }
        }
    };
    let Some((w, h)) = size else {
        kill();
        let text = log.lock().unwrap().join("\n");
        let mode_problem = text.contains("framerate") || text.contains("frame rate") || text.contains("video size");
        return Err((explain(&text), mode_problem));
    };
    *shared.status.lock().unwrap() = Status::Running;
    repaint();
    let len = (w * h * 4) as usize;
    let mut buf = vec![0u8; len];
    while !shared.stop.load(Ordering::Relaxed) {
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        *shared.slot.lock().unwrap() = Some(Frame { data: buf.clone(), width: w, height: h, id: video::new_frame_id() });
        repaint();
    }
    kill();
    Ok(())
}

/// Message lisible à partir du texte d'erreur de ffmpeg.
fn explain(text: &str) -> String {
    let low = text.to_lowercase();
    if low.contains("not authorized") || low.contains("cannot use") || low.contains("permission") || low.contains("denied") {
        return if cfg!(target_os = "macos") {
            "accès à la caméra refusé : autorisez OZ Mapping dans Réglages Système › Confidentialité et sécurité › Caméra".into()
        } else {
            "accès à la caméra refusé".into()
        };
    }
    if low.contains("could not find video device") || low.contains("video device not found") || low.contains("no such file") {
        return "caméra introuvable (débranchée ?)".into();
    }
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.starts_with("  "))
        .map(|l| l.trim().to_string())
        .unwrap_or_else(|| "la caméra ne répond pas".into())
}

// ------------------------------------------------------------------ caméra de l'iPad

struct Remote {
    slot: FrameSlot,
    uid: u64,
    /// Dernière image reçue.
    at: Mutex<Option<Instant>>,
}

fn remote() -> &'static Remote {
    static R: OnceLock<Remote> = OnceLock::new();
    R.get_or_init(|| Remote { slot: Arc::new(Mutex::new(None)), uid: video::new_source_uid(), at: Mutex::new(None) })
}

/// Image JPEG reçue de la caméra de l'iPad (décodée sur le fil de sa connexion).
pub fn push_remote_jpeg(data: &[u8]) -> anyhow::Result<()> {
    let frame = decode_jpeg(data)?;
    let r = remote();
    *r.slot.lock().unwrap() = Some(frame);
    *r.at.lock().unwrap() = Some(Instant::now());
    Ok(())
}

/// JPEG → image RGBA d'au plus `MAX_WIDTH` de large.
fn decode_jpeg(data: &[u8]) -> anyhow::Result<Frame> {
    let img = image::load_from_memory_with_format(data, image::ImageFormat::Jpeg)?;
    let img = if img.width() > MAX_WIDTH { img.resize(MAX_WIDTH, u32::MAX, image::imageops::FilterType::Triangle) } else { img };
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(Frame { data: rgba.into_raw(), width: w, height: h, id: video::new_frame_id() })
}

/// Caméra de l'iPad : clé de texture et image.
pub fn remote_source() -> (u64, FrameSlot) {
    let r = remote();
    (r.uid, r.slot.clone())
}

/// Temps écoulé depuis la dernière image de l'iPad (None : jamais reçue).
pub fn remote_age() -> Option<Duration> {
    remote().at.lock().unwrap().map(|t| t.elapsed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_from_avfoundation() {
        let text = "[AVFoundation indev @ 0x1] AVFoundation video devices:\n\
                    [AVFoundation indev @ 0x1] [0] MacBook Pro Camera\n\
                    [AVFoundation indev @ 0x1] [1] iPhone de Robin Camera\n\
                    [AVFoundation indev @ 0x1] [2] Capture screen 0\n\
                    [AVFoundation indev @ 0x1] AVFoundation audio devices:\n\
                    [AVFoundation indev @ 0x1] [0] MacBook Pro Microphone\n";
        assert_eq!(parse_devices(text), vec!["MacBook Pro Camera", "iPhone de Robin Camera"]);
    }

    #[test]
    fn devices_from_dshow() {
        let text = "[dshow @ 0x1] \"Integrated Camera\" (video)\n\
                    [dshow @ 0x1]   Alternative name \"@device_pnp_xyz\"\n\
                    [dshow @ 0x1] \"Microphone (Realtek)\" (audio)\n";
        assert_eq!(parse_devices(text), vec!["Integrated Camera"]);
    }

    #[test]
    fn camera_modes() {
        let text = "[in#0 @ 0x1] Supported modes:\n\
                    [in#0 @ 0x1]   640x480@[15.000000 30.000000]fps\n\
                    [in#0 @ 0x1]   1760x1328@[15.000000 30.000000]fps\n\
                    [in#0 @ 0x1]   1080x1920@[15.000000 30.000000]fps\n\
                    [in#0 @ 0x1]   1920x1080@[1.000000 25.000000]fps\n";
        let modes = parse_modes(text);
        assert_eq!(modes.len(), 4);
        assert_eq!(modes[0], (640, 480, 15.0, 30.0));
        // Pas de 1280×720 : le paysage le plus proche (1920×1080), à sa cadence maxi.
        assert_eq!(pick_mode(&modes), Some(Mode { size: Some((1920, 1080)), fps: Some(25.0) }));
        let with_hd = [modes.clone(), vec![(1280, 720, 15.0, 30.0)]].concat();
        assert_eq!(pick_mode(&with_hd), Some(Mode { size: Some((1280, 720)), fps: Some(30.0) }));
        assert_eq!(pick_mode(&[]), None);
    }

    #[test]
    fn output_size_line() {
        let line = "  Stream #0:0: Video: rawvideo (RGBA / 0x41424752), rgba(pc, gbr/unknown/unknown, progressive), 640x360 [SAR 1:1 DAR 16:9], q=2-31";
        assert_eq!(parse_output_size(line), Some((640, 360)));
    }

    #[test]
    fn remote_jpeg_is_decoded() {
        let img = image::RgbImage::from_pixel(800, 600, image::Rgb([200, 30, 30]));
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).unwrap();
        let f = decode_jpeg(&jpeg).unwrap();
        assert_eq!((f.width, f.height), (640, 480));
        assert!(f.data[0] > 150 && f.data[1] < 80);
        assert!(decode_jpeg(b"pas une image").is_err());
    }
}

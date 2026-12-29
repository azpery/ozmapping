//! Réseau des contrôleurs de LEDs : cartes réseau de cet ordinateur, recherche des PixLite
//! (appel de découverte Advatek, port 49150) et des appareils Art-Net (ArtPoll, port 6454),
//! test de l'adresse d'un contrôleur.
//!
//! Un PixLite ne confirme jamais qu'il reçoit les images (Art-Net et sACN partent sans retour) :
//! quand rien ne s'allume, la seule façon de savoir est de le chercher. L'appel de découverte part
//! en diffusion générale (255.255.255.255) sur chaque carte réseau : un PixLite y répond même
//! s'il est réglé sur un autre réseau que l'ordinateur, ce qui est la panne la plus courante.
//!
//! Le format de l'appel Advatek vient des logiciels libres qui le parlent (xLights,
//! AdvatekAssistor). La réponse est lue avec prudence : l'adresse d'où elle vient fait foi, et
//! son contenu est vérifié contre elle.

use crate::leds::Protocol;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const ADVATEK_PORT: u16 = 49150;
pub const ARTNET_PORT: u16 = 6454;

// ---------------------------------------------------------------- cartes réseau

/// Carte réseau de cet ordinateur : son nom, son adresse et son masque (nombre de bits).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub prefix: u8,
}

impl Iface {
    pub fn mask(&self) -> Ipv4Addr {
        Ipv4Addr::from(mask_bits(self.prefix))
    }

    /// `ip` est-elle sur le réseau de cette carte ?
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let m = mask_bits(self.prefix);
        u32::from(ip) & m == u32::from(self.ip) & m
    }

    /// Adresse de diffusion du réseau de la carte.
    pub fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.ip) | !mask_bits(self.prefix))
    }

    /// Adresse que l'ordinateur s'est donnée seul, faute de serveur DHCP sur le câble.
    pub fn self_assigned(&self) -> bool {
        self.ip.is_link_local()
    }

    pub fn label(&self) -> String {
        format!("{} : {} (masque {})", self.name, self.ip, self.mask())
    }
}

fn mask_bits(prefix: u8) -> u32 {
    match prefix.min(32) {
        0 => 0,
        p => u32::MAX << (32 - u32::from(p)),
    }
}

/// Cartes réseau branchées de cet ordinateur (IPv4, sans la boucle locale).
pub fn interfaces() -> Vec<Iface> {
    let nets = sysinfo::Networks::new_with_refreshed_list();
    let mut out: Vec<Iface> = nets
        .iter()
        .flat_map(|(name, data)| {
            data.ip_networks().iter().filter_map(move |n| match n.addr {
                std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(Iface { name: name.clone(), ip, prefix: n.prefix }),
                _ => None,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.ip.cmp(&b.ip)));
    out.dedup();
    out
}

// ---------------------------------------------------------------- appareils trouvés

/// Qui a répondu : un PixLite (appel Advatek) ou un appareil Art-Net quelconque.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Advatek,
    ArtNet,
}

/// Réglage d'une sortie, lu sur le PixLite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub pixels: u16,
    pub universe: u16,
    pub channel: u16,
}

/// Appareil qui a répondu à la recherche.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Adresse d'où vient la réponse : son adresse en ce moment.
    pub ip: Ipv4Addr,
    pub kind: Kind,
    /// Répond aussi à l'autre appel (un PixLite répond d'ordinaire aux deux).
    pub both: bool,
    /// Carte réseau de l'ordinateur qui l'a entendu (vide : inconnue).
    pub via: String,
    pub model: String,
    pub name: String,
    pub mac: String,
    pub firmware: String,
    /// Adresse reçue d'un serveur DHCP (sinon fixe), si l'appareil le dit.
    pub dhcp: Option<bool>,
    pub mask: Option<Ipv4Addr>,
    /// Adresse fixe réglée dans l'appareil (celle qu'il prend sans DHCP).
    pub static_ip: Option<Ipv4Addr>,
    /// Protocole attendu (PixLite).
    pub protocol: Option<Protocol>,
    pub outputs: Vec<Output>,
}

impl Node {
    fn new(ip: Ipv4Addr, kind: Kind) -> Self {
        Self {
            ip,
            kind,
            both: false,
            via: String::new(),
            model: String::new(),
            name: String::new(),
            mac: String::new(),
            firmware: String::new(),
            dhcp: None,
            mask: None,
            static_ip: None,
            protocol: None,
            outputs: Vec::new(),
        }
    }

    /// « PixLite 16 MkII « Scène » » ou, à défaut, ce qu'on sait.
    pub fn title(&self) -> String {
        let what = match (self.model.is_empty(), self.kind) {
            (false, _) => self.model.clone(),
            (true, Kind::Advatek) => "PixLite".into(),
            (true, Kind::ArtNet) => "Appareil Art-Net".into(),
        };
        if self.name.is_empty() || self.name == self.model { what } else { format!("{what} « {} »", self.name) }
    }

    /// Détails sur une ligne.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        match self.dhcp {
            Some(true) => parts.push("adresse reçue par DHCP".into()),
            Some(false) => parts.push("adresse fixe".into()),
            None => {}
        }
        if let Some(m) = self.mask {
            parts.push(format!("masque {m}"));
        }
        if let Some(s) = self.static_ip.filter(|s| *s != self.ip && !s.is_unspecified()) {
            parts.push(format!("adresse fixe de secours {s}"));
        }
        if let Some(p) = self.protocol {
            parts.push(format!("attend du {}", p.label()));
        }
        if !self.outputs.is_empty() {
            let px: u32 = self.outputs.iter().map(|o| u32::from(o.pixels)).sum();
            parts.push(format!("{} sorties, {px} pixels, premier univers {}", self.outputs.len(), self.outputs[0].universe));
        }
        if !self.firmware.is_empty() {
            parts.push(format!("version {}", self.firmware));
        }
        if !self.mac.is_empty() {
            parts.push(format!("MAC {}", self.mac));
        }
        if self.kind == Kind::ArtNet {
            parts.push("trouvé par Art-Net".into());
        }
        parts.join(" · ")
    }
}

// ---------------------------------------------------------------- paquets

/// Appel de découverte Advatek : « Advatech », code 1 (appel), version 8 du protocole.
pub fn advatek_poll() -> Vec<u8> {
    let mut p = b"Advatech\0".to_vec();
    p.extend_from_slice(&[0x00, 0x01, 0x08]);
    p
}

/// ArtPoll : « qui est là ? » de l'Art-Net.
pub fn artpoll() -> Vec<u8> {
    let mut p = b"Art-Net\0".to_vec();
    p.extend_from_slice(&0x2000u16.to_le_bytes()); // OpPoll
    p.extend_from_slice(&[0, 14]); // version 14 du protocole
    p.extend_from_slice(&[0, 0]); // pas de diagnostics demandés, priorité basse
    p
}

struct Cur<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|s| u16::from_be_bytes([s[0], s[1]]))
    }
    fn ip(&mut self) -> Option<Ipv4Addr> {
        self.take(4).map(|s| Ipv4Addr::new(s[0], s[1], s[2], s[3]))
    }
    fn u16s(&mut self, n: usize) -> Option<Vec<u16>> {
        (0..n).map(|_| self.u16()).collect()
    }
}

/// Texte lisible (ASCII), sans les zéros de fin ; `None` s'il contient autre chose.
fn text(b: &[u8]) -> Option<String> {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let s = &b[..end];
    s.iter().all(|c| (0x20..0x7f).contains(c)).then(|| String::from_utf8_lossy(s).trim().to_owned())
}

fn mac_text(m: &[u8]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

fn mask_ok(m: Ipv4Addr) -> bool {
    let v = u32::from(m);
    v != 0 && v.leading_ones() + v.trailing_zeros() == 32
}

/// Début d'une réponse Advatek, en supposant l'adresse MAC à l'octet `mac_at`.
fn advatek_head(b: &[u8], mac_at: usize, ip_from: Ipv4Addr) -> Option<(Node, usize)> {
    let mut c = Cur { b, at: mac_at };
    let mac = c.take(6)?;
    let len = usize::from(c.u8()?);
    if !(2..=48).contains(&len) {
        return None;
    }
    let model = text(c.take(len)?).filter(|m| m.len() >= 2)?;
    c.take(4)?; // révision du matériel, version minimale de l'assistant
    let len = usize::from(c.u8()?);
    if len > 32 {
        return None;
    }
    let firmware = text(c.take(len)?)?;
    c.u8()?; // marque
    let ip = c.ip()?;
    let mask = c.ip()?;
    let dhcp = c.u8()?;
    let static_ip = c.ip()?;
    let static_mask = c.ip()?;
    let protocol = c.u8()?;
    if dhcp > 1 || !(mask_ok(mask) || mask.is_unspecified()) || !(mask_ok(static_mask) || static_mask.is_unspecified()) {
        return None;
    }
    let mut n = Node::new(if ip_from.is_unspecified() { ip } else { ip_from }, Kind::Advatek);
    n.mac = mac_text(mac);
    n.model = model;
    n.firmware = firmware;
    n.dhcp = Some(dhcp == 1);
    n.mask = mask_ok(mask).then_some(mask);
    n.static_ip = Some(static_ip);
    n.protocol = match protocol {
        0 => Some(Protocol::Sacn),
        1 => Some(Protocol::ArtNet),
        _ => None,
    };
    // L'adresse annoncée doit être celle d'où vient la réponse (sinon : mauvais décalage).
    (ip_from.is_unspecified() || ip == ip_from).then_some((n, c.at))
}

/// Sorties et surnom, à la suite du début (au mieux : `None` si la suite ne tient pas debout).
fn advatek_tail(b: &[u8], at: usize, n: &mut Node) -> Option<()> {
    let mut c = Cur { b, at };
    c.take(2)?; // garder la dernière image, configuration simple
    let max = c.u16()?;
    let outs = usize::from(c.u8()?);
    if !(1..=96).contains(&outs) || max == 0 {
        return None;
    }
    let pixels = c.u16s(outs)?;
    let universes = c.u16s(outs)?;
    let channels = c.u16s(outs)?;
    if pixels.iter().any(|&p| p > max) || channels.iter().any(|&ch| ch == 0 || ch > 512) {
        return None;
    }
    n.outputs = (0..outs).map(|k| Output { pixels: pixels[k], universe: universes[k], channel: channels[k] }).collect();
    // Pixels nuls, zigzag, sens, ordre des couleurs, groupement, luminosité de chaque sortie.
    c.take(outs * (1 + 2 + 1 + 1 + 2 + 1))?;
    let dmx = usize::from(c.u8()?);
    c.u8()?;
    c.take(dmx * 3)?;
    let drivers = usize::from(c.u8()?);
    let name_len = usize::from(c.u8()?);
    c.take(drivers * 3 + drivers * name_len)?;
    c.take(4 + 4)?; // pilote en cours, gamma
    if let Some(nick) = text(c.take(40)?).filter(|s| !s.is_empty()) {
        n.name = nick;
    }
    Some(())
}

/// Réponse à l'appel Advatek, venue de `from`.
pub fn parse_advatek(b: &[u8], from: Ipv4Addr) -> Option<Node> {
    if b.len() < 12 || !b.starts_with(b"Advatech\0") || b[9..11] != [0x00, 0x02] {
        return None;
    }
    // L'adresse MAC suit la version du protocole (un ou deux octets selon les versions).
    let found = [13, 12, 14, 11].into_iter().find_map(|at| advatek_head(b, at, from)).or_else(|| {
        // Version inconnue : on essaie sans exiger que l'adresse annoncée soit celle de l'envoi.
        [13, 12].into_iter().find_map(|at| advatek_head(b, at, Ipv4Addr::UNSPECIFIED)).map(|(mut n, at)| {
            if !from.is_unspecified() {
                n.ip = from;
            }
            (n, at)
        })
    });
    Some(match found {
        Some((mut n, at)) => {
            let _ = advatek_tail(b, at, &mut n);
            n
        }
        // Réponse d'un format qu'on ne sait pas lire : l'appareil est là, à cette adresse.
        None => Node::new(from, Kind::Advatek),
    })
}

/// ArtPollReply, venue de `from`.
pub fn parse_artpoll_reply(b: &[u8], from: Ipv4Addr) -> Option<Node> {
    if b.len() < 44 || !b.starts_with(b"Art-Net\0") || b[8..10] != 0x2100u16.to_le_bytes() {
        return None;
    }
    let said = Ipv4Addr::new(b[10], b[11], b[12], b[13]);
    let mut n = Node::new(if from.is_unspecified() { said } else { from }, Kind::ArtNet);
    n.name = text(&b[26..44]).unwrap_or_default();
    n.model = b.get(44..108).and_then(text).unwrap_or_default();
    if let Some(mac) = b.get(201..207).filter(|m| m.iter().any(|&x| x != 0)) {
        n.mac = mac_text(mac);
    }
    if let Some(&status) = b.get(212) {
        // Bit 2 : l'appareil sait faire du DHCP ; bit 1 : son adresse en vient.
        if status & 0b100 != 0 {
            n.dhcp = Some(status & 0b10 != 0);
        }
    }
    Some(n)
}

// ---------------------------------------------------------------- recherche

/// Socket d'écoute et d'envoi sur `port`, partagé avec les autres logiciels qui l'écoutent.
/// `iface` : la carte réseau par laquelle les appels doivent partir.
fn open(port: u16, iface: Option<&Iface>) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    s.set_reuse_port(true)?;
    s.set_broadcast(true)?;
    // macOS envoie la diffusion générale par la carte de la route par défaut (le Wi-Fi, le plus
    // souvent) : chaque socket est attaché à sa carte, et écoute toutes les adresses. Ailleurs,
    // c'est l'adresse de départ qui choisit la carte.
    #[cfg(target_os = "macos")]
    let bind = {
        if let Some(i) = iface
            && let Ok(name) = std::ffi::CString::new(i.name.as_str())
        {
            // SAFETY : `name` est une chaîne C valide pour la durée de l'appel.
            let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
            s.bind_device_by_index_v4(std::num::NonZeroU32::new(index))?;
        }
        Ipv4Addr::UNSPECIFIED
    };
    #[cfg(not(target_os = "macos"))]
    let bind = iface.map_or(Ipv4Addr::UNSPECIFIED, |i| i.ip);
    s.bind(&SocketAddr::from((bind, port)).into())?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

/// Résultat d'une recherche.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub ifaces: Vec<Iface>,
    pub nodes: Vec<Node>,
    /// Ce qui a gêné la recherche (port pris par un autre logiciel…).
    pub notes: Vec<String>,
    /// Réponses brutes (pour le rapport, quand un format n'est pas reconnu).
    pub raw: Vec<(SocketAddr, Vec<u8>)>,
}

/// Cherche les PixLite et les appareils Art-Net sur toutes les cartes réseau, pendant `wait`.
/// `extra` : adresses à appeler aussi directement (celles des contrôleurs du projet).
pub fn discover(wait: Duration, extra: &[Ipv4Addr]) -> Found {
    discover_on(wait, extra, ADVATEK_PORT, ARTNET_PORT)
}

fn discover_on(wait: Duration, extra: &[Ipv4Addr], advatek_port: u16, artnet_port: u16) -> Found {
    let ifaces = interfaces();
    let mut found = Found { ifaces: ifaces.clone(), ..Found::default() };
    // (socket, carte, port, appel)
    let mut socks: Vec<(UdpSocket, Option<Iface>, u16, Vec<u8>)> = Vec::new();
    for (port, poll, what) in [(advatek_port, advatek_poll(), "l'appel PixLite"), (artnet_port, artpoll(), "l'appel Art-Net")] {
        let mut opened = 0;
        let mut error = None;
        for iface in std::iter::once(None).chain(ifaces.iter().map(Some)) {
            match open(port, iface) {
                Ok(s) => {
                    opened += 1;
                    socks.push((s, iface.cloned(), port, poll.clone()));
                }
                Err(e) => error = Some(e),
            }
        }
        if opened == 0 {
            let why = error.map_or(String::new(), |e| format!(" ({e})"));
            found.notes.push(format!(
                "Le port {port} n'a pas pu être ouvert pour {what}{why} : un autre logiciel l'occupe peut-être (Advatek Assistant, logiciel Art-Net). Fermez-le et relancez la recherche."
            ));
        }
    }
    let call = |socks: &[(UdpSocket, Option<Iface>, u16, Vec<u8>)]| {
        for (s, iface, port, poll) in socks {
            match iface {
                Some(i) => {
                    let _ = s.send_to(poll, (Ipv4Addr::BROADCAST, *port));
                    if i.prefix < 31 {
                        let _ = s.send_to(poll, (i.broadcast(), *port));
                    }
                }
                // Sans carte : la route par défaut, et les adresses connues une à une.
                None => {
                    let _ = s.send_to(poll, (Ipv4Addr::BROADCAST, *port));
                    for ip in extra {
                        let _ = s.send_to(poll, (*ip, *port));
                    }
                }
            }
        }
    };
    let start = Instant::now();
    let mut calls = 0;
    let mut buf = [0u8; 2048];
    while start.elapsed() < wait {
        // Trois appels, espacés : un paquet perdu ne fait pas rater un appareil.
        if calls < 3 && start.elapsed() >= wait.mul_f32(calls as f32 * 0.3) {
            call(&socks);
            calls += 1;
        }
        for (s, iface, port, _) in &socks {
            while let Ok((n, from)) = s.recv_from(&mut buf) {
                let SocketAddr::V4(v4) = from else { continue };
                let src = *v4.ip();
                let data = &buf[..n];
                let node = if *port == advatek_port { parse_advatek(data, src) } else { parse_artpoll_reply(data, src) };
                let Some(mut node) = node else { continue };
                if found.raw.len() < 32 && !found.raw.iter().any(|(a, d)| a.ip() == from.ip() && d == data) {
                    found.raw.push((from, data.to_vec()));
                }
                node.via = iface.as_ref().map(|i| i.name.clone()).or_else(|| ifaces.iter().find(|i| i.contains(node.ip)).map(|i| i.name.clone())).unwrap_or_default();
                merge(&mut found.nodes, node);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    found.nodes.sort_by_key(|n| (n.kind != Kind::Advatek, n.ip));
    found
}

/// Range `node` parmi les trouvailles : un même appareil (même adresse) n'apparaît qu'une fois,
/// avec ce que sa réponse Advatek dit de lui en priorité.
fn merge(nodes: &mut Vec<Node>, node: Node) {
    match nodes.iter_mut().find(|n| n.ip == node.ip) {
        Some(old) if old.kind == node.kind => {
            if old.via.is_empty() {
                old.via = node.via;
            }
        }
        Some(old) => {
            let (mut keep, other) = if node.kind == Kind::Advatek { (node, old.clone()) } else { (old.clone(), node) };
            keep.both = true;
            if keep.name.is_empty() {
                keep.name = other.name;
            }
            if keep.model.is_empty() {
                keep.model = other.model;
            }
            if keep.mac.is_empty() {
                keep.mac = other.mac;
            }
            if keep.via.is_empty() {
                keep.via = other.via;
            }
            *old = keep;
        }
        None => nodes.push(node),
    }
}

// ---------------------------------------------------------------- test d'une adresse

/// Ce qu'on sait de l'adresse d'un contrôleur.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    /// Adresse comprise (aucune : vide, ou nom introuvable).
    pub ip: Option<Ipv4Addr>,
    /// Carte réseau de l'ordinateur qui est sur le même réseau.
    pub iface: Option<Iface>,
    /// Répond au ping (aucun : le ping n'a pas pu être lancé).
    pub ping: Option<bool>,
    /// Adresse MAC vue à cette adresse : un appareil y est branché.
    pub mac: Option<String>,
    /// Une page web y répond (interface des PixLite récents).
    pub web: bool,
}

/// « 10.0.0.50 », « 10.0.0.50:6454 » ou un nom → adresse IPv4.
pub fn host_ip(host: &str) -> Option<Ipv4Addr> {
    let host = host.trim().trim_start_matches("http://").trim_end_matches('/');
    if host.is_empty() {
        return None;
    }
    let bare = host.split(':').next().unwrap_or(host);
    if let Ok(ip) = bare.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    let with_port = if host.contains(':') { host.to_owned() } else { format!("{host}:80") };
    with_port.to_socket_addrs().ok()?.find_map(|a| match a {
        SocketAddr::V4(v4) => Some(*v4.ip()),
        SocketAddr::V6(_) => None,
    })
}

/// Commande système, sans fenêtre de console sous Windows.
fn quiet(program: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdin(std::process::Stdio::null());
    cmd
}

/// Un ping, une seconde d'attente. `None` : la commande n'existe pas.
fn ping(ip: Ipv4Addr) -> Option<bool> {
    let ip = ip.to_string();
    let args: &[&str] = if cfg!(windows) {
        &["-n", "1", "-w", "1000"]
    } else if cfg!(target_os = "macos") {
        &["-c", "1", "-W", "1000"]
    } else {
        &["-c", "1", "-W", "1"]
    };
    let out = quiet("ping").args(args).arg(&ip).output().ok()?;
    let said = String::from_utf8_lossy(&out.stdout).to_lowercase();
    // Windows rend 0 même quand c'est lui-même qui répond « hôte inaccessible » : une vraie
    // réponse porte une durée de vie (TTL), dans toutes les langues.
    Some(if cfg!(windows) { said.contains("ttl=") } else { out.status.success() })
}

/// Première adresse MAC d'un texte (« 0:4:a3:1f:2:c » ou « 00-04-A3-1F-02-0C »), mise en forme.
pub fn mac_in(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c == '(' || c == ')').find_map(|tok| {
        let sep = if tok.contains(':') { ':' } else { '-' };
        let parts: Vec<&str> = tok.split(sep).collect();
        if parts.len() != 6 || !parts.iter().all(|p| (1..=2).contains(&p.len()) && p.chars().all(|c| c.is_ascii_hexdigit())) {
            return None;
        }
        let bytes: Vec<u8> = parts.iter().filter_map(|p| u8::from_str_radix(p, 16).ok()).collect();
        (bytes.iter().any(|&b| b != 0xff) && bytes.iter().any(|&b| b != 0)).then(|| mac_text(&bytes))
    })
}

/// Adresse MAC connue de l'ordinateur pour `ip` (table ARP), après un ping.
fn arp(ip: Ipv4Addr) -> Option<String> {
    let ip = ip.to_string();
    let tries: &[(&str, &[&str])] = if cfg!(windows) { &[("arp", &["-a"])] } else { &[("arp", &["-n"]), ("ip", &["neigh", "show"])] };
    tries.iter().find_map(|(program, args)| {
        let out = quiet(program).args(*args).arg(&ip).output().ok()?;
        let said = String::from_utf8_lossy(&out.stdout);
        // La ligne qui parle de cette adresse (Windows affiche aussi celle de la carte).
        said.lines().filter(|l| l.contains(&ip) && !l.to_lowercase().contains("interface")).find_map(mac_in)
    })
}

/// Teste l'adresse d'un contrôleur depuis cet ordinateur (une à deux secondes).
pub fn reach(host: &str, ifaces: &[Iface]) -> Reach {
    let Some(ip) = host_ip(host) else { return Reach::default() };
    let iface = ifaces.iter().find(|i| i.contains(ip)).cloned();
    let ping = ping(ip);
    let mac = arp(ip);
    let web = TcpStream::connect_timeout(&SocketAddr::from((ip, 80)), Duration::from_millis(500)).is_ok();
    Reach { ip: Some(ip), iface, ping, mac, web }
}

// ---------------------------------------------------------------- diagnostic

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Good,
    Note,
    Warn,
    Bad,
}

/// Adresse à donner à l'ordinateur pour être sur le réseau de `ip` (même réseau en /24).
pub fn suggest_for(ip: Ipv4Addr) -> Ipv4Addr {
    let [a, b, c, d] = ip.octets();
    Ipv4Addr::new(a, b, c, if d == 10 { 11 } else { 10 })
}

/// Ce que le projet envoie sur une sortie : son rang, l'univers et le canal de sa première LED,
/// son nombre de LEDs.
pub type Expected = (usize, usize, usize, u32);

/// Ce que le test d'un PixLite a montré, en clair, du plus important au détail.
/// `host`, `protocol`, `universe`, `expected` : ce qui est réglé dans le projet.
pub fn diagnose(host: &str, protocol: Protocol, universe: u16, expected: &[Expected], found: &Found, reach: &Reach) -> Vec<(Level, String)> {
    let mut out = Vec::new();
    let ifaces = &found.ifaces;
    let nets = || ifaces.iter().map(|i| format!("{} ({})", i.ip, i.name)).collect::<Vec<_>>().join(", ");
    if ifaces.is_empty() {
        out.push((Level::Bad, "Cet ordinateur n'est relié à aucun réseau : ni câble branché, ni Wi-Fi.".into()));
        return out;
    }
    for i in ifaces.iter().filter(|i| i.self_assigned()) {
        out.push((
            Level::Warn,
            format!(
                "La carte « {} » s'est donné seule l'adresse {} : il n'y a pas de serveur DHCP sur ce câble (PixLite branché en direct ?). \
                 Donnez-lui une adresse fixe sur le réseau du PixLite.",
                i.name, i.ip
            ),
        ));
    }
    let pixlites: Vec<&Node> = found.nodes.iter().filter(|n| n.kind == Kind::Advatek).collect();
    let here = reach.ip.and_then(|ip| found.nodes.iter().find(|n| n.ip == ip));
    match reach.ip {
        None if host.trim().is_empty() => out.push((Level::Warn, "L'adresse du contrôleur n'est pas renseignée.".into())),
        None => out.push((Level::Bad, format!("« {} » n'est pas une adresse valide (attendu : quatre nombres, comme 192.168.0.50).", host.trim()))),
        Some(ip) => match &reach.iface {
            None => out.push((
                Level::Bad,
                format!(
                    "{ip} n'est sur aucun des réseaux de cet ordinateur ({}) : les images partent vers la box et n'arrivent jamais au PixLite. \
                     Si c'est bien son adresse, donnez à la carte réseau qui lui est reliée une adresse fixe du même réseau, par exemple {} (masque 255.255.255.0).",
                    nets(),
                    suggest_for(ip)
                ),
            )),
            Some(i) => {
                if let Some(n) = here {
                    out.push((Level::Good, format!("{} répond à {ip}, par la carte « {} ».", n.title(), i.name)));
                } else if reach.ping == Some(true) || reach.mac.is_some() {
                    let mac = reach.mac.as_ref().map_or(String::new(), |m| format!(" (MAC {m})"));
                    let web = if reach.web { " Une page web y répond : ouvrez-la dans un navigateur pour voir ses réglages." } else { "" };
                    out.push((
                        Level::Note,
                        format!("Un appareil est branché à {ip}{mac}, par la carte « {} », mais il n'a pas répondu à l'appel PixLite : est-ce bien lui ?{web}", i.name),
                    ));
                } else {
                    out.push((
                        Level::Bad,
                        format!("{ip} est bien sur le réseau de la carte « {} » ({}), mais rien ne répond à cette adresse : PixLite éteint, câble, ou autre adresse.", i.name, i.ip),
                    ));
                }
            }
        },
    }
    // Les PixLite entendus ailleurs qu'à l'adresse réglée.
    for n in pixlites.iter().filter(|n| Some(n.ip) != reach.ip) {
        let reachable = ifaces.iter().any(|i| i.contains(n.ip));
        let fix = if reachable {
            "Cette adresse est joignable d'ici : utilisez-la.".to_owned()
        } else {
            format!(
                "Elle n'est pas sur un réseau de cet ordinateur ({}) : donnez à la carte reliée au PixLite une adresse fixe comme {} (masque {}).",
                nets(),
                suggest_for(n.ip),
                n.mask.unwrap_or(Ipv4Addr::new(255, 255, 255, 0))
            )
        };
        out.push((if reachable { Level::Good } else { Level::Warn }, format!("{} a répondu à l'adresse {}. {fix}", n.title(), n.ip)));
    }
    if pixlites.is_empty() && here.is_none() {
        out.push((
            Level::Warn,
            "Aucun PixLite n'a répondu à l'appel de découverte. Vérifiez le voyant de sa prise réseau et le câble, qu'il est sur le même switch que cet ordinateur \
             (pas derrière une box ou un autre Wi-Fi), et que le pare-feu laisse passer OZ Mapping."
                .into(),
        ));
    }
    // Celui qui est à l'adresse réglée : ses réglages contre ceux du projet.
    if let Some(n) = here {
        if let Some(p) = n.protocol.filter(|p| *p != protocol) {
            out.push((
                Level::Bad,
                format!("Il attend du {}, alors qu'OZ Mapping lui envoie du {} : choisissez {} ici, ou changez-le dans le PixLite.", p.label(), protocol.label(), p.label()),
            ));
        } else if n.protocol.is_some() {
            out.push((Level::Good, format!("Même protocole des deux côtés : {}.", protocol.label())));
        }
        // Sortie par sortie : où le PixLite attend ses pixels, et où le projet les envoie.
        let mut gaps = Vec::new();
        let mut checked = 0;
        for &(o, u, ch, leds) in expected {
            let Some(dev) = n.outputs.get(o) else { continue };
            checked += 1;
            if (usize::from(dev.universe), usize::from(dev.channel)) != (u, ch) {
                gaps.push(format!(
                    "S{} : le PixLite attend ses pixels à l'univers {}, canal {} ; OZ Mapping les envoie à l'univers {u}, canal {ch}",
                    o + 1,
                    dev.universe,
                    dev.channel
                ));
            } else if u32::from(dev.pixels) < leds {
                gaps.push(format!("S{} : le PixLite n'y pilote que {} pixels, {leds} LEDs y sont branchées ici", o + 1, dev.pixels));
            }
        }
        if expected.is_empty() {
            if let Some(first) = n.outputs.first().filter(|o| o.universe != universe) {
                out.push((
                    Level::Warn,
                    format!("Sa première sortie commence à l'univers {}, alors que le premier univers réglé ici est {universe}.", first.universe),
                ));
            }
        } else if gaps.is_empty() && checked > 0 {
            out.push((Level::Good, "Ses sorties (univers, canal de départ, nombre de pixels) correspondent à celles du projet.".into()));
        }
        let more = gaps.len().saturating_sub(4);
        for gap in gaps.into_iter().take(4) {
            out.push((Level::Warn, format!("{gap}.")));
        }
        if more > 0 {
            out.push((Level::Warn, format!("… et {more} autre(s) sortie(s) qui ne correspondent pas.")));
        }
    }
    for note in &found.notes {
        out.push((Level::Warn, note.clone()));
    }
    out
}

// ---------------------------------------------------------------- recherche en arrière-plan

/// Recherche et tests en cours ou terminés, partagés avec l'interface.
#[derive(Default)]
pub struct Probe {
    pub running: bool,
    /// Dernière recherche terminée.
    pub found: Option<Found>,
    /// Test de l'adresse de chaque contrôleur (par identifiant), et l'adresse qui a été testée.
    pub reach: HashMap<u32, Reach>,
    pub tested: HashMap<u32, String>,
}

/// Lance la recherche et teste les adresses de `targets` (identifiant, adresse). Bloque quelques
/// secondes : à lancer dans un fil.
pub fn probe(targets: Vec<(u32, String)>, into: &Arc<Mutex<Probe>>) {
    into.lock().unwrap().running = true;
    let ifaces = interfaces();
    let tested: HashMap<u32, String> = targets.iter().map(|(id, h)| (*id, h.trim().to_owned())).collect();
    let ips: Vec<Ipv4Addr> = targets.iter().filter_map(|(_, h)| host_ip(h)).collect();
    // Les tests d'adresse en même temps que l'écoute.
    let tests: Vec<_> = targets
        .into_iter()
        .map(|(id, host)| {
            let ifaces = ifaces.clone();
            std::thread::spawn(move || (id, reach(&host, &ifaces)))
        })
        .collect();
    let found = discover(Duration::from_millis(2500), &ips);
    let reach: HashMap<u32, Reach> = tests.into_iter().filter_map(|t| t.join().ok()).collect();
    let mut p = into.lock().unwrap();
    p.found = Some(found);
    p.reach = reach;
    p.tested = tested;
    p.running = false;
}

/// Rapport à copier (pour demander de l'aide) : cartes réseau, appareils, réponses brutes.
pub fn report(found: &Found, lines: &[(String, Vec<(Level, String)>)]) -> String {
    let mut s = String::from("OZ Mapping : recherche des PixLite\n\nCartes réseau de cet ordinateur :\n");
    for i in &found.ifaces {
        s += &format!("  {}\n", i.label());
    }
    if found.ifaces.is_empty() {
        s += "  aucune\n";
    }
    s += "\nAppareils qui ont répondu :\n";
    for n in &found.nodes {
        s += &format!("  {} : {} · {}\n", n.ip, n.title(), n.summary());
    }
    if found.nodes.is_empty() {
        s += "  aucun\n";
    }
    for (name, diag) in lines {
        s += &format!("\n{name} :\n");
        for (_, line) in diag {
            s += &format!("  - {line}\n");
        }
    }
    for note in &found.notes {
        s += &format!("\n{note}\n");
    }
    if !found.raw.is_empty() {
        s += "\nRéponses brutes :\n";
        for (from, data) in &found.raw {
            let hex: String = data.iter().take(256).map(|b| format!("{b:02x}")).collect();
            s += &format!("  {from} ({} octets) {hex}\n", data.len());
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Réponse d'un PixLite telle que la décrivent les logiciels libres qui parlent ce protocole.
    /// `second_version` : avec l'octet « version en cours » avant l'adresse MAC, ou sans.
    pub fn fake_reply(ip: [u8; 4], protocol: u8, second_version: bool, nick: &str) -> Vec<u8> {
        let mut p = b"Advatech\0".to_vec();
        p.extend_from_slice(&[0x00, 0x02, 0x08]);
        if second_version {
            p.push(0x08);
        }
        p.extend_from_slice(&[0x00, 0x04, 0xa3, 0x1f, 0x02, 0x0c]);
        let model = b"PixLite 16 Long Range MkII";
        p.push(model.len() as u8);
        p.extend_from_slice(model);
        p.extend_from_slice(&[2, 2, 0, 0]);
        p.push(5);
        p.extend_from_slice(b"2.0.9");
        p.push(0);
        p.extend_from_slice(&ip);
        p.extend_from_slice(&[255, 255, 255, 0]);
        p.push(0);
        p.extend_from_slice(&[192, 168, 0, 50]);
        p.extend_from_slice(&[255, 255, 255, 0]);
        p.push(protocol);
        p.extend_from_slice(&[0, 0]);
        p.extend_from_slice(&1020u16.to_be_bytes());
        let outs = 8usize;
        p.push(outs as u8);
        for _ in 0..outs {
            p.extend_from_slice(&300u16.to_be_bytes());
        }
        for k in 0..outs {
            p.extend_from_slice(&(1 + 2 * k as u16).to_be_bytes());
        }
        for _ in 0..outs {
            p.extend_from_slice(&1u16.to_be_bytes());
        }
        p.extend(std::iter::repeat_n(0u8, outs * 8));
        p.extend_from_slice(&[1, 0, 0, 0, 1]); // une sortie DMX, éteinte, univers 1
        p.extend_from_slice(&[2, 4, 0, 1, 0, 0, 0, 0]); // deux pilotes, noms de 4 lettres
        p.extend_from_slice(b"WS28APA1");
        p.extend_from_slice(&[0, 0, 0, 0, 10, 10, 10, 10]);
        let mut name = [0u8; 40];
        name[..nick.len()].copy_from_slice(nick.as_bytes());
        p.extend_from_slice(&name);
        p.extend_from_slice(&[0, 30, 60, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        p
    }

    #[test]
    fn masks_and_subnets() {
        let i = Iface { name: "en7".into(), ip: Ipv4Addr::new(192, 168, 0, 23), prefix: 24 };
        assert_eq!(i.mask(), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(i.broadcast(), Ipv4Addr::new(192, 168, 0, 255));
        assert!(i.contains(Ipv4Addr::new(192, 168, 0, 50)));
        assert!(!i.contains(Ipv4Addr::new(10, 0, 0, 50)));
        // Partage de connexion d'un téléphone : 16 adresses.
        let phone = Iface { name: "en0".into(), ip: Ipv4Addr::new(172, 20, 10, 4), prefix: 28 };
        assert_eq!(phone.mask(), Ipv4Addr::new(255, 255, 255, 240));
        assert_eq!(phone.broadcast(), Ipv4Addr::new(172, 20, 10, 15));
        assert!(Iface { name: "x".into(), ip: Ipv4Addr::new(169, 254, 3, 9), prefix: 16 }.self_assigned());
        assert_eq!(suggest_for(Ipv4Addr::new(10, 0, 0, 50)), Ipv4Addr::new(10, 0, 0, 10));
        assert_eq!(suggest_for(Ipv4Addr::new(10, 0, 0, 10)), Ipv4Addr::new(10, 0, 0, 11));
    }

    #[test]
    fn advatek_reply_is_read_with_either_header() {
        for second in [true, false] {
            let from = Ipv4Addr::new(192, 168, 0, 50);
            let n = parse_advatek(&fake_reply([192, 168, 0, 50], 0, second, "Arches"), from).unwrap();
            assert_eq!(n.ip, from);
            assert_eq!(n.model, "PixLite 16 Long Range MkII");
            assert_eq!(n.name, "Arches");
            assert_eq!(n.mac, "00:04:a3:1f:02:0c");
            assert_eq!(n.firmware, "2.0.9");
            assert_eq!((n.dhcp, n.protocol), (Some(false), Some(Protocol::Sacn)));
            assert_eq!(n.outputs.len(), 8);
            assert_eq!(n.outputs[1], Output { pixels: 300, universe: 3, channel: 1 });
            assert!(n.summary().contains("attend du sACN"), "{}", n.summary());
        }
        // Art-Net, adresse reçue par DHCP : l'adresse fixe de secours est montrée.
        let mut b = fake_reply([10, 0, 0, 7], 1, true, "");
        let dhcp_at = b.windows(4).position(|w| w == [10, 0, 0, 7]).unwrap() + 8;
        b[dhcp_at] = 1;
        let n = parse_advatek(&b, Ipv4Addr::new(10, 0, 0, 7)).unwrap();
        assert_eq!((n.dhcp, n.protocol, n.static_ip), (Some(true), Some(Protocol::ArtNet), Some(Ipv4Addr::new(192, 168, 0, 50))));
        assert!(n.summary().contains("adresse fixe de secours 192.168.0.50"));
    }

    #[test]
    fn unknown_or_foreign_packets() {
        let from = Ipv4Addr::new(192, 168, 0, 50);
        // Notre propre appel, entendu en retour : ce n'est pas une réponse.
        assert_eq!(parse_advatek(&advatek_poll(), from), None);
        assert_eq!(parse_advatek(b"autre chose", from), None);
        // Réponse d'un format inconnu : on sait au moins qu'un PixLite est à cette adresse.
        let mut odd = b"Advatech\0".to_vec();
        odd.extend_from_slice(&[0x00, 0x02, 0x0b, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        let n = parse_advatek(&odd, from).unwrap();
        assert_eq!((n.ip, n.kind, n.model.as_str()), (from, Kind::Advatek, ""));
        assert_eq!(n.title(), "PixLite");
        // Réponse tronquée au milieu des sorties : le début reste lu.
        let cut = fake_reply([192, 168, 0, 50], 0, true, "X");
        let n = parse_advatek(&cut[..80], from).unwrap();
        assert_eq!(n.model, "PixLite 16 Long Range MkII");
        assert!(n.outputs.is_empty());
    }

    #[test]
    fn artpoll_reply_is_read() {
        assert_eq!(artpoll().len(), 14);
        let mut p = b"Art-Net\0".to_vec();
        p.extend_from_slice(&0x2100u16.to_le_bytes());
        p.extend_from_slice(&[2, 0, 0, 50]);
        p.resize(239, 0);
        p[26..33].copy_from_slice(b"PixLite");
        p[44..59].copy_from_slice(b"PixLite 16 MkII");
        p[201..207].copy_from_slice(&[0, 4, 0xa3, 1, 2, 3]);
        p[212] = 0b110;
        let n = parse_artpoll_reply(&p, Ipv4Addr::new(2, 0, 0, 50)).unwrap();
        assert_eq!((n.name.as_str(), n.model.as_str(), n.mac.as_str(), n.dhcp), ("PixLite", "PixLite 16 MkII", "00:04:a3:01:02:03", Some(true)));
        assert_eq!(n.title(), "PixLite 16 MkII « PixLite »");
        // Un ArtPoll (le nôtre) n'est pas une réponse.
        assert_eq!(parse_artpoll_reply(&artpoll(), Ipv4Addr::LOCALHOST), None);
    }

    #[test]
    fn same_device_found_twice_is_listed_once() {
        let ip = Ipv4Addr::new(192, 168, 0, 50);
        let mut nodes = Vec::new();
        let mut art = Node::new(ip, Kind::ArtNet);
        art.name = "Court".into();
        art.via = "en7".into();
        merge(&mut nodes, art);
        merge(&mut nodes, parse_advatek(&fake_reply([192, 168, 0, 50], 0, true, ""), ip).unwrap());
        merge(&mut nodes, Node::new(ip, Kind::ArtNet));
        assert_eq!(nodes.len(), 1);
        assert_eq!((nodes[0].kind, nodes[0].both, nodes[0].name.as_str(), nodes[0].via.as_str()), (Kind::Advatek, true, "Court", "en7"));
        assert_eq!(nodes[0].outputs.len(), 8);
    }

    #[test]
    fn mac_addresses_in_system_output() {
        assert_eq!(mac_in("? (192.168.0.50) at 0:4:a3:1f:2:c on en7 ifscope [ethernet]").as_deref(), Some("00:04:a3:1f:02:0c"));
        assert_eq!(mac_in("  192.168.0.50          00-04-A3-1F-02-0C     dynamique").as_deref(), Some("00:04:a3:1f:02:0c"));
        assert_eq!(mac_in("192.168.0.50 dev eth0 lladdr 00:04:a3:1f:02:0c REACHABLE").as_deref(), Some("00:04:a3:1f:02:0c"));
        assert_eq!(mac_in("? (192.168.0.50) at (incomplete) on en7 ifscope [ethernet]"), None);
        assert_eq!(mac_in("? (192.168.0.255) at ff:ff:ff:ff:ff:ff on en7"), None);
        assert_eq!(host_ip(" 10.0.0.50 "), Some(Ipv4Addr::new(10, 0, 0, 50)));
        assert_eq!(host_ip("10.0.0.50:6454"), Some(Ipv4Addr::new(10, 0, 0, 50)));
        assert_eq!(host_ip(""), None);
    }

    fn found_with(ifaces: &[(&str, [u8; 4], u8)], nodes: Vec<Node>) -> Found {
        Found {
            ifaces: ifaces.iter().map(|(n, ip, p)| Iface { name: (*n).into(), ip: Ipv4Addr::from(*ip), prefix: *p }).collect(),
            nodes,
            ..Found::default()
        }
    }

    fn worst(d: &[(Level, String)]) -> Level {
        [Level::Bad, Level::Warn, Level::Note, Level::Good].into_iter().find(|l| d.iter().any(|(x, _)| x == l)).unwrap()
    }

    /// Le cas du terrain : PixLite réglé sur 10.0.0.50 dans le projet, ordinateur en 192.168.0.x,
    /// PixLite en réalité sur son adresse d'usine.
    #[test]
    fn wrong_network_is_explained_and_the_real_address_given() {
        let pix = parse_advatek(&fake_reply([192, 168, 0, 50], 0, true, ""), Ipv4Addr::new(192, 168, 0, 50)).unwrap();
        let found = found_with(&[("Ethernet", [192, 168, 0, 23], 24)], vec![pix]);
        let reach = Reach { ip: Some(Ipv4Addr::new(10, 0, 0, 50)), ..Reach::default() };
        let d = diagnose("10.0.0.50", Protocol::Sacn, 1, &[], &found, &reach);
        assert_eq!(d[0].0, Level::Bad);
        assert!(d[0].1.contains("10.0.0.50 n'est sur aucun des réseaux") && d[0].1.contains("10.0.0.10"), "{}", d[0].1);
        assert!(d.iter().any(|(l, t)| *l == Level::Good && t.contains("a répondu à l'adresse 192.168.0.50") && t.contains("utilisez-la")), "{d:?}");
    }

    #[test]
    fn found_on_another_network_tells_which_address_to_take() {
        let pix = parse_advatek(&fake_reply([10, 0, 0, 50], 0, true, ""), Ipv4Addr::new(10, 0, 0, 50)).unwrap();
        let found = found_with(&[("Ethernet", [192, 168, 0, 23], 24)], vec![pix]);
        let reach = Reach { ip: Some(Ipv4Addr::new(192, 168, 0, 50)), iface: Some(found.ifaces[0].clone()), ping: Some(false), ..Reach::default() };
        let d = diagnose("192.168.0.50", Protocol::Sacn, 1, &[], &found, &reach);
        assert!(d[0].1.contains("rien ne répond à cette adresse"), "{}", d[0].1);
        assert!(d.iter().any(|(l, t)| *l == Level::Warn && t.contains("10.0.0.50") && t.contains("10.0.0.10")), "{d:?}");
    }

    #[test]
    fn right_address_checks_protocol_and_universe() {
        let ip = Ipv4Addr::new(192, 168, 0, 50);
        let pix = parse_advatek(&fake_reply([192, 168, 0, 50], 1, true, "Arches"), ip).unwrap();
        let found = found_with(&[("Ethernet", [192, 168, 0, 23], 24)], vec![pix]);
        let reach = Reach { ip: Some(ip), iface: Some(found.ifaces[0].clone()), ping: Some(true), ..Reach::default() };
        let d = diagnose("192.168.0.50", Protocol::Sacn, 5, &[], &found, &reach);
        assert!(d[0].0 == Level::Good && d[0].1.contains("« Arches » répond à 192.168.0.50"), "{}", d[0].1);
        assert!(d.iter().any(|(l, t)| *l == Level::Bad && t.contains("attend du Art-Net")), "{d:?}");
        assert!(d.iter().any(|(l, t)| *l == Level::Warn && t.contains("univers 1") && t.contains("ici est 5")), "{d:?}");
        // Tout concorde : rien d'inquiétant.
        let d = diagnose("192.168.0.50", Protocol::ArtNet, 1, &[], &found, &reach);
        assert_eq!(worst(&d), Level::Good, "{d:?}");
        // Sorties : le faux PixLite attend 300 pixels par sortie, aux univers 1, 3, 5…
        let d = diagnose("192.168.0.50", Protocol::ArtNet, 1, &[(0, 1, 1, 300), (1, 3, 1, 120)], &found, &reach);
        assert!(d.iter().any(|(l, t)| *l == Level::Good && t.contains("correspondent à celles du projet")), "{d:?}");
        let d = diagnose("192.168.0.50", Protocol::ArtNet, 1, &[(0, 1, 1, 340), (1, 2, 391, 120)], &found, &reach);
        assert!(d.iter().any(|(_, t)| t.contains("S1 : le PixLite n'y pilote que 300 pixels, 340 LEDs")), "{d:?}");
        assert!(d.iter().any(|(_, t)| t.contains("S2 : le PixLite attend ses pixels à l'univers 3, canal 1") && t.contains("univers 2, canal 391")), "{d:?}");
    }

    #[test]
    fn nothing_found_and_no_network() {
        let d = diagnose("10.0.0.50", Protocol::Sacn, 1, &[], &found_with(&[], vec![]), &Reach::default());
        assert!(d.len() == 1 && d[0].1.contains("aucun réseau"));
        // Câble en direct sans DHCP : l'ordinateur s'est donné une adresse.
        let found = found_with(&[("Ethernet", [169, 254, 12, 7], 16)], vec![]);
        let reach = Reach { ip: Some(Ipv4Addr::new(192, 168, 0, 50)), ..Reach::default() };
        let d = diagnose("192.168.0.50", Protocol::Sacn, 1, &[], &found, &reach);
        assert!(d.iter().any(|(_, t)| t.contains("s'est donné seule l'adresse 169.254.12.7")), "{d:?}");
        assert!(d.iter().any(|(_, t)| t.contains("192.168.0.10")), "{d:?}");
        assert!(d.iter().any(|(_, t)| t.contains("Aucun PixLite n'a répondu")), "{d:?}");
        assert!(diagnose("", Protocol::Sacn, 1, &[], &found, &Reach::default()).iter().any(|(_, t)| t.contains("pas renseignée")));
        let text = report(&found, &[("PixLite 3".into(), d)]);
        assert!(text.contains("Ethernet : 169.254.12.7") && text.contains("PixLite 3 :"), "{text}");
    }

    /// De bout en bout sur cette machine : un faux PixLite écoute l'appel et répond en diffusion.
    #[test]
    fn discovery_hears_a_pixlite_on_this_machine() {
        // Ports d'essai, pour ne déranger ni un vrai assistant ni un logiciel Art-Net.
        let (adv, art) = (49_771, 49_772);
        let Ok(device) = open(adv, None) else { return };
        device.set_nonblocking(false).unwrap();
        device.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = stop.clone();
        let fake = std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok((n, from)) = device.recv_from(&mut buf)
                    && buf[..n] == advatek_poll()[..]
                {
                    // Comme un vrai : la réponse part en diffusion (et aussi droit à l'appelant).
                    let SocketAddr::V4(v4) = from else { continue };
                    let reply = fake_reply(v4.ip().octets(), 0, true, "Essai");
                    let _ = device.send_to(&reply, (Ipv4Addr::BROADCAST, adv));
                    let _ = device.send_to(&reply, from);
                }
            }
        });
        let own: Vec<Ipv4Addr> = interfaces().iter().map(|i| i.ip).chain([Ipv4Addr::LOCALHOST]).collect();
        let found = discover_on(Duration::from_millis(900), &own, adv, art);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        fake.join().unwrap();
        // Sans carte réseau, rien à vérifier ; ailleurs que sur macOS, un pare-feu peut retenir la
        // diffusion entre deux programmes de la même machine.
        if found.nodes.is_empty() && (interfaces().is_empty() || !cfg!(target_os = "macos")) {
            return;
        }
        let n = found.nodes.iter().find(|n| n.kind == Kind::Advatek).unwrap_or_else(|| panic!("rien entendu : {found:?}"));
        assert_eq!((n.model.as_str(), n.name.as_str(), n.outputs.len()), ("PixLite 16 Long Range MkII", "Essai", 8));
        assert!(!found.raw.is_empty());
    }
}

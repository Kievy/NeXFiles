//! Local network transfer, LocalSend-style and fully offline.
//!
//! A small HTTP server on the LAN serves a web page (phones, any browser) and
//! a JSON API used both by that page and by other NeXFiles instances, which
//! find each other with UDP broadcast announcements. Nothing moves without
//! approval: incoming offers and download-access requests wait until the user
//! accepts them in the app.
//!
//! API
//! - `GET  /`                      web page
//! - `GET  /api/info`              device name, what is being shared
//! - `POST /api/offer`             `{from, files:[{name,size}]}` -> `{id}`
//! - `GET  /api/offer/{id}`        `{status, token?}`
//! - `PUT  /api/upload/{id}/{i}?t` file body (after the offer was accepted)
//! - `POST /api/access`            `{from}` -> `{id}` (ask to download)
//! - `GET  /api/access/{id}`       `{status, token?}`
//! - `GET  /api/files?t`           shared file list
//! - `GET  /api/file/{i}?t`        file download

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HTTP_PORT: u16 = 53530;
pub const DISCOVERY_PORT: u16 = 53531;
const PAGE: &str = include_str!("../assets/lan/index.html");
/// How long an unanswered request stays open.
const REQUEST_TTL: Duration = Duration::from_secs(120);
/// Peers not heard from for this long are dropped.
const PEER_TTL: Duration = Duration::from_secs(12);
const MAX_JSON: u64 = 4 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Pending,
    Accepted,
    Rejected,
    Transferring,
    Done,
    Failed(String),
    Expired,
}

impl Status {
    fn wire(&self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Accepted | Status::Transferring => "accepted",
            Status::Rejected => "rejected",
            Status::Done => "done",
            Status::Failed(_) => "failed",
            Status::Expired => "expired",
        }
    }
    pub fn is_open(&self) -> bool {
        matches!(self, Status::Pending | Status::Accepted | Status::Transferring)
    }
}

#[derive(Clone, Debug)]
pub struct OfferFile {
    /// Relative path as sent (sanitized when saved).
    pub name: String,
    pub size: u64,
    pub received: u64,
    pub done: bool,
}

/// Someone wants to send us files.
#[derive(Clone, Debug)]
pub struct Incoming {
    pub id: u64,
    token: String,
    pub from: String,
    /// Sent from a phone/tablet browser.
    pub mobile: bool,
    pub ip: IpAddr,
    pub files: Vec<OfferFile>,
    pub status: Status,
    pub created: Instant,
    pub dest: PathBuf,
    pub saved: Vec<PathBuf>,
}

impl Incoming {
    pub fn total(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    pub fn received(&self) -> u64 {
        self.files.iter().map(|f| f.received).sum()
    }
}

/// Someone wants to download what we share.
#[derive(Clone, Debug)]
pub struct Access {
    pub id: u64,
    token: String,
    pub from: String,
    pub mobile: bool,
    pub ip: IpAddr,
    pub status: Status,
    pub created: Instant,
    pub downloads: usize,
}

/// We are sending to another NeXFiles.
#[derive(Clone, Debug)]
pub struct Outgoing {
    pub id: u64,
    pub to: String,
    pub files: usize,
    pub total: u64,
    pub sent: u64,
    pub status: Status,
}

#[derive(Clone, Debug)]
pub struct SharedFile {
    pub path: PathBuf,
    /// Relative name (keeps folder structure for shared folders).
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Peer {
    pub name: String,
    pub addr: SocketAddr,
    pub seen: Instant,
}

#[derive(Clone, Debug)]
pub enum Event {
    Received { from: String, count: usize, dest: PathBuf },
    Sent { to: String, count: usize },
    Failed(String),
}

#[derive(Default)]
pub struct State {
    pub incoming: Vec<Incoming>,
    pub access: Vec<Access>,
    pub outgoing: Vec<Outgoing>,
    pub shared: Vec<SharedFile>,
    pub peers: HashMap<String, Peer>,
    pub events: Vec<Event>,
    pub dest: PathBuf,
    next_id: u64,
}

impl State {
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

#[derive(Clone)]
struct Me {
    id: String,
    name: String,
    port: u16,
}

pub struct Lan {
    pub state: Arc<Mutex<State>>,
    pub port: u16,
    pub error: Option<String>,
    pub name: String,
    id: String,
    ctx: egui::Context,
    server: Option<Arc<tiny_http::Server>>,
    stop: Arc<AtomicBool>,
    qr: Option<(String, usize, Vec<bool>)>,
    urls: (Option<Instant>, Vec<(String, String)>),
}

impl Lan {
    pub fn new(ctx: egui::Context) -> Self {
        let name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
        Lan {
            state: Arc::new(Mutex::new(State::default())),
            port: HTTP_PORT,
            error: None,
            name,
            id: token()[..16].to_string(),
            ctx,
            server: None,
            stop: Arc::new(AtomicBool::new(false)),
            qr: None,
            urls: (None, Vec::new()),
        }
    }

    pub fn running(&self) -> bool {
        self.server.is_some()
    }

    pub fn start(&mut self) {
        if self.server.is_some() {
            return;
        }
        let mut last_err = String::new();
        let server = (HTTP_PORT..HTTP_PORT + 10).find_map(|port| match tiny_http::Server::http(("0.0.0.0", port)) {
            Ok(s) => Some((port, s)),
            Err(e) => {
                last_err = e.to_string();
                None
            }
        });
        let Some((port, server)) = server else {
            self.error = Some(format!("Não foi possível abrir o servidor: {last_err}"));
            return;
        };
        self.error = None;
        self.port = port;
        let server = Arc::new(server);
        self.server = Some(server.clone());
        self.stop = Arc::new(AtomicBool::new(false));
        let me = Me { id: self.id.clone(), name: self.name.clone(), port };

        let (st, ctx, me2) = (self.state.clone(), self.ctx.clone(), me.clone());
        std::thread::Builder::new()
            .name("lan-http".into())
            .spawn(move || {
                for req in server.incoming_requests() {
                    let (st, ctx, me) = (st.clone(), ctx.clone(), me2.clone());
                    std::thread::spawn(move || handle(req, &st, &ctx, &me));
                }
            })
            .ok();

        let (st, ctx, stop) = (self.state.clone(), self.ctx.clone(), self.stop.clone());
        std::thread::Builder::new().name("lan-discovery".into()).spawn(move || discovery(st, ctx, me, stop)).ok();
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(s) = self.server.take() {
            s.unblock();
        }
        let mut st = self.state.lock().unwrap();
        st.peers.clear();
        for r in st.incoming.iter_mut().filter(|r| r.status == Status::Pending) {
            r.status = Status::Expired;
        }
        for r in st.access.iter_mut().filter(|r| r.status.is_open()) {
            r.status = Status::Expired;
        }
    }

    /// Housekeeping from the UI thread: expire requests, drop stale peers.
    pub fn tick(&mut self, dest: PathBuf) -> Vec<Event> {
        let mut st = self.state.lock().unwrap();
        st.dest = dest;
        for r in st.incoming.iter_mut().filter(|r| r.status == Status::Pending && r.created.elapsed() > REQUEST_TTL) {
            r.status = Status::Expired;
        }
        for r in st.access.iter_mut().filter(|r| r.status == Status::Pending && r.created.elapsed() > REQUEST_TTL) {
            r.status = Status::Expired;
        }
        st.peers.retain(|_, p| p.seen.elapsed() < PEER_TTL);
        std::mem::take(&mut st.events)
    }

    pub fn answer_incoming(&self, id: u64, accept: bool) {
        let mut st = self.state.lock().unwrap();
        let dest = st.dest.clone();
        if let Some(r) = st.incoming.iter_mut().find(|r| r.id == id && r.status == Status::Pending) {
            r.status = if accept { Status::Accepted } else { Status::Rejected };
            r.dest = dest;
        }
    }

    pub fn answer_access(&self, id: u64, accept: bool) {
        let mut st = self.state.lock().unwrap();
        if let Some(r) = st.access.iter_mut().find(|r| r.id == id && r.status == Status::Pending) {
            r.status = if accept { Status::Accepted } else { Status::Rejected };
        }
    }

    pub fn revoke_access(&self, id: u64) {
        let mut st = self.state.lock().unwrap();
        if let Some(r) = st.access.iter_mut().find(|r| r.id == id) {
            r.status = Status::Expired;
        }
    }

    /// Replace what we offer for download / send to peers.
    pub fn set_shared(&self, paths: &[PathBuf]) {
        let files = expand(paths);
        self.state.lock().unwrap().shared = files;
    }

    pub fn add_shared(&self, paths: &[PathBuf]) {
        let files = expand(paths);
        let mut st = self.state.lock().unwrap();
        for f in files {
            if !st.shared.iter().any(|s| s.path == f.path) {
                st.shared.push(f);
            }
        }
    }

    /// Take one file off the shared list.
    pub fn remove_shared(&self, idx: usize) {
        let mut st = self.state.lock().unwrap();
        if idx < st.shared.len() {
            st.shared.remove(idx);
        }
    }

    pub fn clear_finished(&self) {
        let mut st = self.state.lock().unwrap();
        st.incoming.retain(|r| r.status.is_open());
        st.outgoing.retain(|r| r.status.is_open());
        st.access.retain(|r| r.status.is_open());
    }

    /// Send the shared files to another NeXFiles.
    pub fn send_to(&self, peer: &Peer) {
        let files = self.state.lock().unwrap().shared.clone();
        if files.is_empty() {
            return;
        }
        let id = {
            let mut st = self.state.lock().unwrap();
            let id = st.id();
            st.outgoing.push(Outgoing {
                id,
                to: peer.name.clone(),
                files: files.len(),
                total: files.iter().map(|f| f.size).sum(),
                sent: 0,
                status: Status::Pending,
            });
            id
        };
        let (st, ctx, addr, name, me) = (self.state.clone(), self.ctx.clone(), peer.addr, peer.name.clone(), self.name.clone());
        std::thread::spawn(move || {
            let result = send_worker(&st, &ctx, id, addr, &me, &files);
            let mut s = st.lock().unwrap();
            if let Some(o) = s.outgoing.iter_mut().find(|o| o.id == id) {
                match &result {
                    Ok(()) => o.status = Status::Done,
                    Err(e) if e == "rejected" => o.status = Status::Rejected,
                    Err(e) => o.status = Status::Failed(e.clone()),
                }
            }
            match result {
                Ok(()) => s.events.push(Event::Sent { to: name, count: files.len() }),
                Err(e) if e == "rejected" => s.events.push(Event::Failed(format!("{name} recusou os arquivos"))),
                Err(e) => s.events.push(Event::Failed(format!("Falha ao enviar para {name}: {e}"))),
            }
            ctx.request_repaint();
        });
    }

    /// URLs this PC can be reached at (best first) with adapter names.
    /// Re-read every few seconds so Wi-Fi changes show up.
    pub fn urls(&mut self) -> &[(String, String)] {
        if self.urls.0.is_none_or(|t| t.elapsed() > Duration::from_secs(4)) {
            let port = self.port;
            self.urls = (Some(Instant::now()), local_ipv4().into_iter().map(|a| (format!("http://{}:{port}", a.ip), a.adapter)).collect());
        }
        &self.urls.1
    }

    /// QR modules for `text` (row-major, `width` x `width`), cached.
    pub fn qr(&mut self, text: &str) -> Option<(usize, &[bool])> {
        if self.qr.as_ref().is_none_or(|(t, _, _)| t != text) {
            let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
            let w = code.width();
            let mods = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
            self.qr = Some((text.to_string(), w, mods));
        }
        self.qr.as_ref().map(|(_, w, m)| (*w, m.as_slice()))
    }
}

impl Drop for Lan {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Server

type Resp = tiny_http::Response<Box<dyn Read + Send>>;

fn reply(code: u16, ctype: &str, body: Vec<u8>) -> Resp {
    let len = body.len();
    let headers = vec![
        tiny_http::Header::from_bytes(&b"Content-Type"[..], ctype.as_bytes()).unwrap(),
        tiny_http::Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap(),
    ];
    tiny_http::Response::new(tiny_http::StatusCode(code), headers, Box::new(std::io::Cursor::new(body)), Some(len), None)
}

fn json(code: u16, v: serde_json::Value) -> Resp {
    reply(code, "application/json; charset=utf-8", v.to_string().into_bytes())
}

fn err(code: u16, msg: &str) -> Resp {
    json(code, serde_json::json!({ "error": msg }))
}

#[derive(Deserialize)]
struct OfferReq {
    #[serde(default)]
    from: String,
    files: Vec<OfferFileReq>,
}

#[derive(Deserialize, Serialize)]
struct OfferFileReq {
    name: String,
    size: u64,
}

#[derive(Deserialize)]
struct AccessReq {
    #[serde(default)]
    from: String,
}

fn query(q: &str) -> HashMap<String, String> {
    q.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn read_json<T: for<'de> Deserialize<'de>>(req: &mut tiny_http::Request) -> Option<T> {
    let mut buf = Vec::new();
    req.as_reader().take(MAX_JSON).read_to_end(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn user_agent(req: &tiny_http::Request) -> String {
    req.headers().iter().find(|h| h.field.equiv("User-Agent")).map(|h| h.value.as_str().to_string()).unwrap_or_default()
}

fn is_mobile(req: &tiny_http::Request) -> bool {
    let ua = user_agent(req);
    ["Mobi", "Android", "iPhone", "iPad"].iter().any(|k| ua.contains(k))
}

/// A short device name from a browser's User-Agent.
fn ua_name(req: &tiny_http::Request) -> String {
    let ua = user_agent(req);
    let n = if ua.contains("iPhone") {
        "iPhone"
    } else if ua.contains("iPad") {
        "iPad"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("Windows") {
        "PC Windows"
    } else if ua.contains("Macintosh") {
        "Mac"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        "Navegador"
    };
    n.to_string()
}

fn clean_from(from: &str, req: &tiny_http::Request) -> String {
    let f: String = from.chars().filter(|c| !c.is_control()).take(48).collect();
    let f = f.trim().to_string();
    if f.is_empty() { ua_name(req) } else { f }
}

fn handle(mut req: tiny_http::Request, st: &Arc<Mutex<State>>, ctx: &egui::Context, me: &Me) {
    use tiny_http::Method;
    let ip = req.remote_addr().map(|a| a.ip()).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let url = req.url().to_string();
    let (path, q) = url.split_once('?').unwrap_or((url.as_str(), ""));
    let q = query(q);
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    let method = req.method().clone();

    let resp = match (&method, segs.as_slice()) {
        (Method::Get, [""]) | (Method::Get, ["index.html"]) => reply(200, "text/html; charset=utf-8", PAGE.as_bytes().to_vec()),
        (Method::Get, ["favicon.ico"]) => reply(204, "text/plain", Vec::new()),
        (Method::Get, ["api", "info"]) => {
            let s = st.lock().unwrap();
            json(
                200,
                serde_json::json!({
                    "app": "NeXFiles", "name": me.name, "id": me.id,
                    "sharing": s.shared.len(), "size": s.shared.iter().map(|f| f.size).sum::<u64>(),
                }),
            )
        }
        (Method::Post, ["api", "offer"]) => match read_json::<OfferReq>(&mut req) {
            Some(o) if !o.files.is_empty() && o.files.len() <= 10_000 => {
                let from = clean_from(&o.from, &req);
                let mut s = st.lock().unwrap();
                // One pending offer per address: a re-send replaces the old one.
                for r in s.incoming.iter_mut().filter(|r| r.ip == ip && r.status == Status::Pending) {
                    r.status = Status::Expired;
                }
                let id = s.id();
                let files = o.files.into_iter().map(|f| OfferFile { name: f.name, size: f.size, received: 0, done: false }).collect();
                let dest = s.dest.clone();
                s.incoming.push(Incoming {
                    id,
                    token: token(),
                    from,
                    mobile: is_mobile(&req),
                    ip,
                    files,
                    status: Status::Pending,
                    created: Instant::now(),
                    dest,
                    saved: Vec::new(),
                });
                ctx.request_repaint();
                json(200, serde_json::json!({ "id": id }))
            }
            _ => err(400, "pedido inválido"),
        },
        (Method::Get, ["api", "offer", id]) => {
            let s = st.lock().unwrap();
            match s.incoming.iter().find(|r| Some(r.id) == id.parse().ok() && r.ip == ip) {
                Some(r) => {
                    let mut v = serde_json::json!({ "status": r.status.wire() });
                    if matches!(r.status, Status::Accepted | Status::Transferring) {
                        v["token"] = r.token.clone().into();
                    }
                    json(200, v)
                }
                None => err(404, "não encontrado"),
            }
        }
        (Method::Put, ["api", "upload", id, idx]) => {
            let (id, idx) = (id.parse::<u64>().unwrap_or(0), idx.parse::<usize>().unwrap_or(usize::MAX));
            upload(&mut req, st, ctx, id, idx, q.get("t").map(String::as_str).unwrap_or(""), ip)
        }
        (Method::Post, ["api", "access"]) => {
            let from = read_json::<AccessReq>(&mut req).map(|a| a.from).unwrap_or_default();
            let from = clean_from(&from, &req);
            let mut s = st.lock().unwrap();
            if s.shared.is_empty() {
                err(409, "nada sendo compartilhado")
            } else {
                // Already approved for this address: reuse it.
                if let Some(r) = s.access.iter().find(|r| r.ip == ip && r.status == Status::Accepted) {
                    let id = r.id;
                    json(200, serde_json::json!({ "id": id }))
                } else {
                    for r in s.access.iter_mut().filter(|r| r.ip == ip && r.status == Status::Pending) {
                        r.status = Status::Expired;
                    }
                    let id = s.id();
                    let mobile = is_mobile(&req);
                    s.access.push(Access { id, token: token(), from, mobile, ip, status: Status::Pending, created: Instant::now(), downloads: 0 });
                    ctx.request_repaint();
                    json(200, serde_json::json!({ "id": id }))
                }
            }
        }
        (Method::Get, ["api", "access", id]) => {
            let s = st.lock().unwrap();
            match s.access.iter().find(|r| Some(r.id) == id.parse().ok() && r.ip == ip) {
                Some(r) => {
                    let mut v = serde_json::json!({ "status": r.status.wire() });
                    if r.status == Status::Accepted {
                        v["token"] = r.token.clone().into();
                    }
                    json(200, v)
                }
                None => err(404, "não encontrado"),
            }
        }
        (Method::Get, ["api", "files"]) => {
            let s = st.lock().unwrap();
            if access_ok(&s, q.get("t"), ip) {
                let files: Vec<_> = s.shared.iter().enumerate().map(|(i, f)| serde_json::json!({ "i": i, "name": f.name, "size": f.size })).collect();
                json(200, serde_json::json!({ "files": files }))
            } else {
                err(403, "sem permissão")
            }
        }
        (Method::Get, ["api", "file", idx]) => {
            let file = {
                let mut s = st.lock().unwrap();
                let tok = q.get("t").cloned();
                if access_ok(&s, tok.as_ref(), ip) {
                    if let Some(a) = s.access.iter_mut().find(|a| Some(&a.token) == tok.as_ref()) {
                        a.downloads += 1;
                    }
                    ctx.request_repaint();
                    idx.parse::<usize>().ok().and_then(|i| s.shared.get(i).cloned())
                } else {
                    None
                }
            };
            match file.and_then(|f| std::fs::File::open(&f.path).ok().map(|h| (f, h))) {
                Some((f, h)) => {
                    let len = h.metadata().map(|m| m.len()).unwrap_or(f.size);
                    let base = f.name.rsplit('/').next().unwrap_or(&f.name).to_string();
                    let disp = format!("attachment; filename=\"{}\"; filename*=UTF-8''{}", ascii_name(&base), pct(&base));
                    let headers = vec![
                        tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/octet-stream"[..]).unwrap(),
                        tiny_http::Header::from_bytes(&b"Content-Disposition"[..], disp.as_bytes()).unwrap(),
                    ];
                    // A real Content-Length (not chunked) lets browsers show progress.
                    tiny_http::Response::new(tiny_http::StatusCode(200), headers, Box::new(h) as Box<dyn Read + Send>, Some(len as usize), None)
                        .with_chunked_threshold(usize::MAX)
                }
                None => err(404, "arquivo indisponível"),
            }
        }
        (Method::Get, ["api", "zip"]) => {
            let files = {
                let mut s = st.lock().unwrap();
                let tok = q.get("t").cloned();
                if access_ok(&s, tok.as_ref(), ip) {
                    if let Some(a) = s.access.iter_mut().find(|a| Some(&a.token) == tok.as_ref()) {
                        a.downloads += 1;
                    }
                    ctx.request_repaint();
                    Some(s.shared.clone())
                } else {
                    None
                }
            };
            match files.filter(|f| !f.is_empty()) {
                Some(files) => zip_response(&me.name, files),
                None => err(403, "sem permissão"),
            }
        }
        _ => err(404, "não encontrado"),
    };
    let _ = req.respond(resp);
}

/// Every shared file in one .zip, streamed as it's written (stored, not
/// compressed: photos and videos don't shrink, and phones get it sooner).
fn zip_response(pc: &str, files: Vec<SharedFile>) -> Resp {
    let Ok((reader, writer)) = std::io::pipe() else { return err(500, "erro interno") };
    std::thread::spawn(move || {
        use std::io::Write;
        let mut z = zip::ZipWriter::new_stream(std::io::BufWriter::with_capacity(256 << 10, writer));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
        for f in &files {
            let Ok(mut h) = std::fs::File::open(&f.path) else { continue };
            if z.start_file(f.name.as_str(), opts).is_err() || std::io::copy(&mut h, &mut z).is_err() {
                return;
            }
        }
        if let Ok(mut w) = z.finish() {
            let _ = w.flush();
        }
    });
    let base = format!("Arquivos de {pc}.zip");
    let disp = format!("attachment; filename=\"{}\"; filename*=UTF-8''{}", ascii_name(&base), pct(&base));
    let headers = vec![
        tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/zip"[..]).unwrap(),
        tiny_http::Header::from_bytes(&b"Content-Disposition"[..], disp.as_bytes()).unwrap(),
    ];
    tiny_http::Response::new(tiny_http::StatusCode(200), headers, Box::new(reader) as Box<dyn Read + Send>, None, None)
}

fn access_ok(s: &State, tok: Option<&String>, ip: IpAddr) -> bool {
    tok.is_some_and(|t| s.access.iter().any(|a| &a.token == t && a.ip == ip && a.status == Status::Accepted))
}

fn upload(req: &mut tiny_http::Request, st: &Arc<Mutex<State>>, ctx: &egui::Context, id: u64, idx: usize, tok: &str, ip: IpAddr) -> Resp {
    // Validate and claim the slot.
    let (name, size, dest) = {
        let mut s = st.lock().unwrap();
        let Some(r) = s.incoming.iter_mut().find(|r| r.id == id) else { return err(404, "não encontrado") };
        if r.token != tok || r.ip != ip || !matches!(r.status, Status::Accepted | Status::Transferring) {
            return err(403, "sem permissão");
        }
        let Some(f) = r.files.get(idx) else { return err(404, "arquivo inválido") };
        if f.done {
            return err(409, "já recebido");
        }
        r.status = Status::Transferring;
        (f.name.clone(), f.size, r.dest.clone())
    };
    let target = match safe_target(&dest, &name) {
        Some(t) => t,
        None => return err(400, "nome inválido"),
    };
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let part = target.with_file_name(format!("{}.nxpart", target.file_name().unwrap_or_default().to_string_lossy()));
    let result = (|| -> std::io::Result<u64> {
        let mut out = std::fs::File::create(&part)?;
        let mut reader = req.as_reader().take(size);
        let mut buf = vec![0u8; 256 * 1024];
        let mut got = 0u64;
        let mut last = Instant::now();
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            got += n as u64;
            if last.elapsed() > Duration::from_millis(100) {
                last = Instant::now();
                set_received(st, id, idx, got);
                ctx.request_repaint();
            }
        }
        out.flush()?;
        Ok(got)
    })();
    let ok = matches!(result, Ok(n) if n == size);
    let final_path = if ok { finalize(&part, &target) } else { None };
    if final_path.is_none() {
        let _ = std::fs::remove_file(&part);
    }
    let mut s = st.lock().unwrap();
    let Some(r) = s.incoming.iter_mut().find(|r| r.id == id) else { return err(404, "não encontrado") };
    let resp = match final_path {
        Some(p) => {
            r.files[idx].received = size;
            r.files[idx].done = true;
            r.saved.push(p);
            json(200, serde_json::json!({ "ok": true }))
        }
        None => {
            r.status = Status::Failed("transferência interrompida".into());
            err(500, "falha ao salvar")
        }
    };
    if r.status == Status::Transferring && r.files.iter().all(|f| f.done) {
        r.status = Status::Done;
        let ev = Event::Received { from: r.from.clone(), count: r.files.len(), dest: r.dest.clone() };
        s.events.push(ev);
    }
    ctx.request_repaint();
    resp
}

fn set_received(st: &Arc<Mutex<State>>, id: u64, idx: usize, got: u64) {
    let mut s = st.lock().unwrap();
    if let Some(f) = s.incoming.iter_mut().find(|r| r.id == id).and_then(|r| r.files.get_mut(idx)) {
        f.received = got;
    }
}

/// Move the finished part file to `target`, or a free "name (2).ext" next to it.
fn finalize(part: &Path, target: &Path) -> Option<PathBuf> {
    let dir = target.parent()?;
    let path = if target.exists() {
        let stem = target.file_stem()?.to_string_lossy().to_string();
        let ext = target.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
        crate::util::unique_name(dir, &stem, &ext)
    } else {
        target.to_path_buf()
    };
    std::fs::rename(part, &path).ok()?;
    Some(path)
}

/// `dest` joined with a sanitized relative `name`; never escapes `dest`.
fn safe_target(dest: &Path, name: &str) -> Option<PathBuf> {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3",
        "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let mut out = dest.to_path_buf();
    let mut any = false;
    for comp in name.split(['/', '\\']) {
        let c: String = comp.chars().filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c)).collect();
        let c = c.trim().trim_end_matches(['.', ' ']).to_string();
        if c.is_empty() || c == "." || c == ".." {
            continue;
        }
        let stem = c.split('.').next().unwrap_or("").to_ascii_uppercase();
        let c = if RESERVED.contains(&stem.as_str()) { format!("_{c}") } else { c };
        out.push(c.chars().take(200).collect::<String>());
        any = true;
    }
    any.then_some(out)
}

fn ascii_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect()
}

fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Random hex token (std's RandomState is seeded from the OS RNG).
fn token() -> String {
    use std::hash::BuildHasher;
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let a = std::hash::RandomState::new().hash_one((n, Instant::now()));
    let b = std::hash::RandomState::new().hash_one((a, n));
    format!("{a:016x}{b:016x}")
}

/// Files under `paths` (folders recursively), with relative names.
/// Files to share: the chosen files themselves, and everything inside chosen
/// folders (in name order, leaving out hidden/system files such as
/// `desktop.ini` and `Thumbs.db` that nobody meant to send).
fn expand(paths: &[PathBuf]) -> Vec<SharedFile> {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    let mut out = Vec::new();
    for p in paths {
        let base = p.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut stack = vec![p.clone()];
        while let Some(cur) = stack.pop() {
            let Ok(md) = std::fs::metadata(&cur) else { continue };
            if &cur != p && md.file_attributes() & HIDDEN_OR_SYSTEM != 0 {
                continue;
            }
            if md.is_dir() {
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    let mut kids: Vec<PathBuf> = rd.flatten().map(|de| de.path()).collect();
                    // Reverse name order on the stack = name order out of it.
                    kids.sort_by_key(|k| std::cmp::Reverse(k.file_name().map(|n| n.to_string_lossy().to_lowercase())));
                    stack.extend(kids);
                }
            } else {
                let rel = cur.strip_prefix(&base).unwrap_or(&cur).to_string_lossy().replace('\\', "/");
                out.push(SharedFile { path: cur.clone(), name: rel, size: md.len() });
            }
            if out.len() >= 10_000 {
                return out;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Client (NeXFiles -> NeXFiles)

fn send_worker(st: &Arc<Mutex<State>>, ctx: &egui::Context, oid: u64, addr: SocketAddr, me: &str, files: &[SharedFile]) -> Result<(), String> {
    let offer = serde_json::json!({
        "from": me,
        "files": files.iter().map(|f| OfferFileReq { name: f.name.clone(), size: f.size }).collect::<Vec<_>>(),
    })
    .to_string();
    let (code, body) = http(addr, "POST", "/api/offer", &mut offer.as_bytes(), offer.len() as u64, &mut |_| {}).map_err(|e| e.to_string())?;
    if code != 200 {
        return Err(format!("resposta {code}"));
    }
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let id = v["id"].as_u64().ok_or("resposta inválida")?;

    // Wait for the other side to accept.
    let started = Instant::now();
    let tok = loop {
        if started.elapsed() > REQUEST_TTL {
            return Err("sem resposta".into());
        }
        if !st.lock().unwrap().outgoing.iter().any(|o| o.id == oid && o.status.is_open()) {
            return Err("cancelado".into());
        }
        std::thread::sleep(Duration::from_millis(600));
        let (code, body) = http(addr, "GET", &format!("/api/offer/{id}"), &mut std::io::empty(), 0, &mut |_| {}).map_err(|e| e.to_string())?;
        if code != 200 {
            return Err(format!("resposta {code}"));
        }
        let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        match v["status"].as_str() {
            Some("accepted") => break v["token"].as_str().unwrap_or("").to_string(),
            Some("pending") => continue,
            Some("rejected") => return Err("rejected".into()),
            _ => return Err("pedido expirou".into()),
        }
    };
    set_out(st, oid, |o| o.status = Status::Transferring);
    ctx.request_repaint();

    let mut done_before = 0u64;
    for (i, f) in files.iter().enumerate() {
        let mut h = std::fs::File::open(&f.path).map_err(|e| format!("{}: {e}", f.name))?;
        let mut last = Instant::now();
        let base = done_before;
        let (code, _) = http(addr, "PUT", &format!("/api/upload/{id}/{i}?t={tok}"), &mut h, f.size, &mut |n| {
            if last.elapsed() > Duration::from_millis(100) {
                last = Instant::now();
                set_out(st, oid, |o| o.sent = base + n);
                ctx.request_repaint();
            }
        })
        .map_err(|e| e.to_string())?;
        if code != 200 {
            return Err(format!("{}: resposta {code}", f.name));
        }
        done_before += f.size;
        set_out(st, oid, |o| o.sent = done_before);
    }
    Ok(())
}

fn set_out(st: &Arc<Mutex<State>>, id: u64, f: impl FnOnce(&mut Outgoing)) {
    if let Some(o) = st.lock().unwrap().outgoing.iter_mut().find(|o| o.id == id) {
        f(o);
    }
}

/// Minimal HTTP/1.1 request against another NeXFiles (our own server).
fn http(addr: SocketAddr, method: &str, path: &str, body: &mut dyn Read, len: u64, progress: &mut dyn FnMut(u64)) -> std::io::Result<(u16, Vec<u8>)> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    s.set_write_timeout(Some(Duration::from_secs(60)))?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: NeXFiles\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(head.as_bytes())?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut sent = 0u64;
    let mut body = body.take(len);
    loop {
        let n = body.read(&mut buf)?;
        if n == 0 {
            break;
        }
        s.write_all(&buf[..n])?;
        sent += n as u64;
        progress(sent);
    }
    s.flush()?;
    if sent != len {
        return Err(std::io::Error::other("arquivo mudou durante o envio"));
    }
    // Response: headers, then Content-Length bytes.
    let mut resp = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::Error::other("conexão encerrada"));
        }
        resp.extend_from_slice(&chunk[..n]);
        if let Some(p) = resp.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if resp.len() > 64 * 1024 {
            return Err(std::io::Error::other("resposta inválida"));
        }
    };
    let head = String::from_utf8_lossy(&resp[..header_end]).to_string();
    let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let clen = head
        .lines()
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("content-length")).map(|(_, v)| v.trim().parse::<usize>().unwrap_or(0)))
        .unwrap_or(0);
    let mut body = resp[header_end..].to_vec();
    while body.len() < clen {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(clen);
    Ok((code, body))
}

// ---------------------------------------------------------------------------
// Discovery

#[derive(Serialize, Deserialize)]
struct Announce {
    nx: u32,
    id: String,
    name: String,
    port: u16,
    #[serde(default)]
    bye: bool,
}

fn discovery(st: Arc<Mutex<State>>, ctx: egui::Context, me: Me, stop: Arc<AtomicBool>) {
    let sock = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)).or_else(|_| UdpSocket::bind(("0.0.0.0", 0)));
    let Ok(sock) = sock else { return };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));
    let msg = |bye: bool| serde_json::to_vec(&Announce { nx: 1, id: me.id.clone(), name: me.name.clone(), port: me.port, bye }).unwrap_or_default();
    let hello = msg(false);
    let mut last = Instant::now() - Duration::from_secs(60);
    let mut targets = broadcast_targets();
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        if last.elapsed() > Duration::from_secs(3) {
            last = Instant::now();
            targets = broadcast_targets();
            for t in &targets {
                let _ = sock.send_to(&hello, SocketAddr::new(IpAddr::V4(*t), DISCOVERY_PORT));
            }
        }
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        let Ok(a) = serde_json::from_slice::<Announce>(&buf[..n]) else { continue };
        if a.nx != 1 || a.id == me.id {
            continue;
        }
        let mut s = st.lock().unwrap();
        if a.bye {
            s.peers.remove(&a.id);
        } else {
            let name: String = a.name.chars().filter(|c| !c.is_control()).take(48).collect();
            let new = !s.peers.contains_key(&a.id);
            s.peers.insert(a.id, Peer { name, addr: SocketAddr::new(from.ip(), a.port), seen: Instant::now() });
            // Answer directly so a newcomer sees us right away; peers that
            // couldn't bind the discovery port never hear broadcasts, so
            // they always get a direct answer.
            if new || from.port() != DISCOVERY_PORT {
                let _ = sock.send_to(&hello, from);
            }
        }
        drop(s);
        ctx.request_repaint();
    }
    let bye = msg(true);
    for t in &targets {
        let _ = sock.send_to(&bye, SocketAddr::new(IpAddr::V4(*t), DISCOVERY_PORT));
    }
}

fn broadcast_targets() -> Vec<Ipv4Addr> {
    let mut v: Vec<Ipv4Addr> = local_ipv4()
        .iter()
        .filter(|a| a.prefix > 0 && a.prefix < 32)
        .map(|a| Ipv4Addr::from(u32::from(a.ip) | (u32::MAX >> a.prefix)))
        .collect();
    v.push(Ipv4Addr::BROADCAST);
    // Other instances on this PC (also what works before the firewall
    // prompt is answered).
    v.push(Ipv4Addr::LOCALHOST);
    v.dedup();
    v
}

// ---------------------------------------------------------------------------
// Local addresses

#[derive(Clone, Debug)]
pub struct LocalAddr {
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub adapter: String,
    gateway: bool,
}

/// IPv4 addresses of adapters that are up, real LANs (with a gateway) first.
pub fn local_ipv4() -> Vec<LocalAddr> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
        IP_ADAPTER_ADDRESSES_LH,
    };
    const AF_INET: u32 = 2;
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        let r = unsafe { GetAdaptersAddresses(AF_INET, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size) };
        if r == 0 {
            ok = true;
            break;
        }
        if r != 111 {
            // not ERROR_BUFFER_OVERFLOW
            break;
        }
    }
    let mut out = Vec::new();
    if !ok {
        return out;
    }
    unsafe {
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !a.is_null() {
            let ad = &*a;
            let up = ad.OperStatus.0 == 1;
            let loopback = ad.IfType == 24;
            if up && !loopback {
                let name = ad.FriendlyName.to_string().unwrap_or_default();
                let gateway = !ad.FirstGatewayAddress.is_null();
                let mut u = ad.FirstUnicastAddress;
                while !u.is_null() {
                    let ua = &*u;
                    let sa = ua.Address.lpSockaddr as *const u8;
                    if !sa.is_null() && ua.Address.iSockaddrLength >= 8 && u16::from_ne_bytes([*sa, *sa.add(1)]) == AF_INET as u16 {
                        let ip = Ipv4Addr::new(*sa.add(4), *sa.add(5), *sa.add(6), *sa.add(7));
                        if !ip.is_loopback() && !ip.is_unspecified() {
                            out.push(LocalAddr { ip, prefix: ua.OnLinkPrefixLength, adapter: name.clone(), gateway });
                        }
                    }
                    u = ua.Next;
                }
            }
            a = ad.Next;
        }
    }
    // Real LANs first; link-local (169.254) and virtual switches last.
    let virt = |n: &str| {
        let n = n.to_lowercase();
        ["vethernet", "virtual", "vmware", "virtualbox", "hyper-v", "wsl", "loopback", "tailscale", "zerotier"].iter().any(|k| n.contains(k))
    };
    out.sort_by_key(|a| (a.ip.is_link_local(), !a.gateway, virt(&a.adapter), !a.ip.is_private()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_never_escape_dest() {
        let d = Path::new(r"C:\dest");
        assert_eq!(safe_target(d, "../../evil.txt").unwrap(), Path::new(r"C:\dest\evil.txt"));
        assert_eq!(safe_target(d, r"..\..\Windows\x.dll").unwrap(), Path::new(r"C:\dest\Windows\x.dll"));
        assert_eq!(safe_target(d, r"C:\Windows\x").unwrap(), Path::new(r"C:\dest\C\Windows\x"));
        assert_eq!(safe_target(d, "a/../b.txt").unwrap(), Path::new(r"C:\dest\a\b.txt"));
        assert_eq!(safe_target(d, "con.txt").unwrap(), Path::new(r"C:\dest\_con.txt"));
        assert_eq!(safe_target(d, "fotos/ok.jpg").unwrap(), Path::new(r"C:\dest\fotos\ok.jpg"));
        assert_eq!(safe_target(d, "trail. . "), Some(PathBuf::from(r"C:\dest\trail")));
        assert!(safe_target(d, "..").is_none());
        assert!(safe_target(d, "").is_none());
        assert!(safe_target(d, "///").is_none());
    }

    #[test]
    fn tokens_differ() {
        let (a, b) = (token(), token());
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
    }
}

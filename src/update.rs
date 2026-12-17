//! Automatic updates from the GitHub releases of Kievy/NeXFiles.
//!
//! Checks the latest release a little after start-up and every few hours,
//! downloads the matching file in the background (installer if the app was
//! installed, the bare .exe if it runs portable), verifies its SHA-256 against
//! the digest GitHub publishes, and installs it when the user restarts — or
//! quietly when the app closes.
//!
//! HTTP goes through WinHTTP (system TLS and proxy settings), so no extra
//! dependencies. Requests carry only a generic user agent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

const LATEST_API: &str = "https://api.github.com/repos/Kievy/NeXFiles/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/Kievy/NeXFiles/releases/latest";
const FIRST_CHECK: Duration = Duration::from_secs(8);
const RECHECK: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate { at: SystemTime },
    Downloading { version: String },
    Ready { version: String, notes_url: String },
    Failed(String),
}

/// How this copy was installed, which decides what to download and how to
/// swap it in.
#[derive(Clone, Debug)]
enum Install {
    /// Installed by the Inno Setup installer into `dir`.
    Setup { dir: PathBuf, all_users: bool },
    /// A loose .exe.
    Portable { exe: PathBuf },
}

fn install_kind() -> Option<Install> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    if dir.join("unins000.exe").exists() {
        let pf = |v: &str| std::env::var_os(v).map(PathBuf::from);
        let all_users = [pf("ProgramFiles"), pf("ProgramFiles(x86)"), pf("ProgramW6432")]
            .into_iter()
            .flatten()
            .any(|p| dir.to_string_lossy().to_lowercase().starts_with(&p.to_string_lossy().to_lowercase()));
        Some(Install::Setup { dir, all_users })
    } else {
        Some(Install::Portable { exe })
    }
}

/// Version this build reports (overridable for testing the updater).
pub fn current_version() -> String {
    std::env::var("NEXFILES_UPDATE_TEST_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
}

fn parse_version(s: &str) -> Vec<u64> {
    s.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect()
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    let (mut a, mut b) = (parse_version(latest), parse_version(current));
    a.resize(3, 0);
    b.resize(3, 0);
    a > b
}

fn updates_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("NeXFiles").join("updates"))
}

// ---------------------------------------------------------------------------
// HTTP (WinHTTP)

struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn last_error(what: &str) -> String {
    format!("{what} ({})", std::io::Error::last_os_error())
}

/// GET `url` (https only), streaming the body to `sink`. `on_len` receives the
/// Content-Length when known. Redirects (GitHub's CDN) are followed.
pub(crate) fn http_get(url: &str, accept: Option<&str>, cancel: &AtomicBool, mut on_len: impl FnMut(u64), mut sink: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
    let rest = url.strip_prefix("https://").ok_or("URL inválida")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    unsafe {
        let session = Handle(WinHttpOpen(w!("NeXFiles-Updater"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(last_error("Sem acesso à internet"));
        }
        let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 60_000);
        let conn = Handle(WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if conn.0.is_null() {
            return Err(last_error("Não foi possível conectar"));
        }
        let req = Handle(WinHttpOpenRequest(conn.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err(last_error("Falha na requisição"));
        }
        let headers: Vec<u16> = accept.map(|a| format!("Accept: {a}\r\n")).unwrap_or_default().encode_utf16().collect();
        WinHttpSendRequest(req.0, if headers.is_empty() { None } else { Some(&headers) }, None, 0, 0, 0).map_err(|e| format!("Sem conexão com o GitHub ({})", e.message()))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|e| format!("Sem resposta do GitHub ({})", e.message()))?;

        let number = |flag: u32| -> Option<u32> {
            let mut v: u32 = 0;
            let mut size = 4u32;
            WinHttpQueryHeaders(req.0, flag | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut v as *mut u32 as *mut _), &mut size, std::ptr::null_mut()).ok().map(|_| v)
        };
        let status = number(WINHTTP_QUERY_STATUS_CODE).unwrap_or(0);
        match status {
            200 => {}
            403 | 429 => return Err("O GitHub limitou as consultas; tente mais tarde".into()),
            404 => return Err("Nenhuma versão publicada encontrada".into()),
            s => return Err(format!("O GitHub respondeu com erro {s}")),
        }
        if let Some(len) = number(WINHTTP_QUERY_CONTENT_LENGTH) {
            on_len(len as u64);
        }
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelado".into());
            }
            let mut read = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut read).map_err(|e| format!("Download interrompido ({})", e.message()))?;
            if read == 0 {
                return Ok(());
            }
            sink(&buf[..read as usize])?;
        }
    }
}

fn sha256_hex(data: &[u8]) -> Option<String> {
    use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut out = [0u8; 32];
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    st.is_ok().then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}

// ---------------------------------------------------------------------------
// The updater

struct Shared {
    state: Mutex<State>,
    /// Downloaded and verified file, ready to apply.
    ready: Mutex<Option<PathBuf>>,
    busy: AtomicBool,
    cancel: AtomicBool,
    got: AtomicU64,
    total: AtomicU64,
}

pub struct Updater {
    shared: Arc<Shared>,
    started: Instant,
    last_check: Option<Instant>,
    install: Option<Install>,
    applied: bool,
    /// "Later" was chosen for this version: no card, install on exit.
    pub dismissed: Option<String>,
}

struct Release {
    version: String,
    url: String,
    size: u64,
    sha256: Option<String>,
    name: String,
    notes_url: String,
}

fn latest(install: &Install, cancel: &AtomicBool) -> Result<Release, String> {
    let mut body = Vec::new();
    http_get(LATEST_API, Some("application/vnd.github+json"), cancel, |_| {}, |b| {
        body.extend_from_slice(b);
        if body.len() > 4 << 20 { Err("Resposta grande demais".into()) } else { Ok(()) }
    })?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|_| "Resposta inválida do GitHub".to_string())?;
    let tag = v["tag_name"].as_str().ok_or("Versão sem nome")?.to_string();
    let notes_url = v["html_url"].as_str().unwrap_or(RELEASES_PAGE).to_string();
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let want_setup = matches!(install, Install::Setup { .. });
    let asset = assets
        .iter()
        .find(|a| {
            let n = a["name"].as_str().unwrap_or("");
            if want_setup { n.starts_with("NeXFiles-Setup-") && n.ends_with(".exe") } else { n.eq_ignore_ascii_case("NeXFiles.exe") }
        })
        .ok_or("A nova versão não tem o arquivo para esta instalação")?;
    let url = asset["browser_download_url"].as_str().ok_or("Arquivo sem link")?.to_string();
    if !url.starts_with("https://github.com/Kievy/NeXFiles/releases/download/") {
        return Err("Link de download inesperado".into());
    }
    Ok(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        url,
        size: asset["size"].as_u64().unwrap_or(0),
        sha256: asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(str::to_lowercase),
        name: asset["name"].as_str().unwrap_or("update.exe").to_string(),
        notes_url,
    })
}

fn download(rel: &Release, sh: &Shared) -> Result<PathBuf, String> {
    let dir = updates_dir().ok_or("Pasta de atualizações indisponível")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.join(format!("{}-{}", rel.version, rel.name));
    let verify = |data: &[u8]| -> Result<(), String> {
        if rel.size > 0 && data.len() as u64 != rel.size {
            return Err("O download veio incompleto".into());
        }
        if let Some(want) = &rel.sha256 {
            if sha256_hex(data).as_deref() != Some(want.as_str()) {
                return Err("O arquivo baixado não confere (SHA-256)".into());
            }
        }
        Ok(())
    };
    // Already downloaded earlier?
    if let Ok(data) = std::fs::read(&target) {
        if verify(&data).is_ok() {
            return Ok(target);
        }
        let _ = std::fs::remove_file(&target);
    }
    sh.got.store(0, Ordering::Relaxed);
    sh.total.store(rel.size, Ordering::Relaxed);
    let mut data = Vec::with_capacity(rel.size as usize);
    http_get(&rel.url, None, &sh.cancel, |len| sh.total.store(len, Ordering::Relaxed), |b| {
        data.extend_from_slice(b);
        sh.got.store(data.len() as u64, Ordering::Relaxed);
        if data.len() > 512 << 20 { Err("Arquivo grande demais".into()) } else { Ok(()) }
    })?;
    verify(&data)?;
    let part = target.with_extension("part");
    std::fs::write(&part, &data).map_err(|e| format!("Não foi possível salvar a atualização ({e})"))?;
    std::fs::rename(&part, &target).map_err(|e| e.to_string())?;
    Ok(target)
}

impl Updater {
    pub fn new() -> Self {
        cleanup();
        Updater {
            shared: Arc::new(Shared {
                state: Mutex::new(State::Idle),
                ready: Mutex::new(None),
                busy: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
                got: AtomicU64::new(0),
                total: AtomicU64::new(0),
            }),
            started: Instant::now(),
            last_check: None,
            install: install_kind(),
            applied: false,
            dismissed: None,
        }
    }

    pub fn state(&self) -> State {
        self.shared.state.lock().unwrap().clone()
    }

    /// Download progress 0..=1 while downloading.
    pub fn progress(&self) -> Option<f32> {
        let t = self.shared.total.load(Ordering::Relaxed);
        (t > 0).then(|| (self.shared.got.load(Ordering::Relaxed) as f32 / t as f32).min(1.0))
    }

    pub fn is_installed(&self) -> bool {
        matches!(self.install, Some(Install::Setup { .. }))
    }

    /// Automatic checks: shortly after start, then every few hours.
    pub fn tick(&mut self, enabled: bool, ctx: &eframe::egui::Context) {
        if !enabled || cfg!(debug_assertions) || std::env::var_os("NEXFILES_NO_UPDATE").is_some() {
            return;
        }
        let due = match self.last_check {
            None => self.started.elapsed() >= FIRST_CHECK,
            Some(t) => t.elapsed() >= RECHECK,
        };
        if due {
            self.check(ctx);
        } else if self.last_check.is_none() {
            ctx.request_repaint_after(FIRST_CHECK.saturating_sub(self.started.elapsed()) + Duration::from_millis(50));
        }
    }

    /// Check now (and download if there's something new).
    pub fn check(&mut self, ctx: &eframe::egui::Context) {
        self.last_check = Some(Instant::now());
        let Some(install) = self.install.clone() else { return };
        if self.shared.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.shared.ready.lock().unwrap().is_some() {
            self.shared.busy.store(false, Ordering::Release);
            return;
        }
        let sh = self.shared.clone();
        let ctx = ctx.clone();
        sh.cancel.store(false, Ordering::Relaxed);
        *sh.state.lock().unwrap() = State::Checking;
        std::thread::Builder::new()
            .name("updater".into())
            .spawn(move || {
                let set = |s: State| {
                    *sh.state.lock().unwrap() = s;
                    ctx.request_repaint();
                };
                match latest(&install, &sh.cancel) {
                    Ok(rel) if is_newer(&rel.version, &current_version()) => {
                        set(State::Downloading { version: rel.version.clone() });
                        match download(&rel, &sh) {
                            Ok(file) => {
                                *sh.ready.lock().unwrap() = Some(file);
                                set(State::Ready { version: rel.version, notes_url: rel.notes_url });
                            }
                            Err(e) => set(State::Failed(e)),
                        }
                    }
                    Ok(_) => set(State::UpToDate { at: SystemTime::now() }),
                    Err(e) => set(State::Failed(e)),
                }
                sh.busy.store(false, Ordering::Release);
            })
            .ok();
    }

    pub fn ready(&self) -> bool {
        self.shared.ready.lock().unwrap().is_some()
    }

    /// Install the downloaded update. With `relaunch` the new version starts
    /// afterwards; the caller must then close the app.
    pub fn apply(&mut self, relaunch: bool) -> Result<(), String> {
        if self.applied {
            return Ok(());
        }
        let file = self.shared.ready.lock().unwrap().clone().ok_or("Nenhuma atualização pronta")?;
        let install = self.install.clone().ok_or("Instalação desconhecida")?;
        match install {
            Install::Setup { dir, all_users } => {
                let mut cmd = std::process::Command::new(&file);
                cmd.args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS"]);
                cmd.arg(if all_users { "/ALLUSERS" } else { "/CURRENTUSER" });
                cmd.arg(format!("/DIR={}", dir.display()));
                if relaunch {
                    cmd.arg("/RELAUNCH");
                }
                cmd.spawn().map_err(|e| format!("Não foi possível iniciar o instalador ({e})"))?;
            }
            Install::Portable { exe } => {
                swap_exe(&exe, &file)?;
                if relaunch {
                    std::process::Command::new(&exe).spawn().map_err(|e| format!("Atualizado, mas não foi possível reabrir ({e})"))?;
                }
            }
        }
        self.applied = true;
        Ok(())
    }
}

/// Replace a running exe: Windows lets a running image be renamed, so the old
/// one steps aside as `.old` (deleted on the next start) and the new one takes
/// its name.
fn swap_exe(exe: &Path, new: &Path) -> Result<(), String> {
    let old = exe.with_extension("exe.old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| format!("Sem permissão para atualizar “{}” ({e})", exe.display()))?;
    if let Err(e) = std::fs::copy(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(format!("Não foi possível gravar a nova versão ({e})"));
    }
    let _ = std::fs::remove_file(new);
    Ok(())
}

/// Leftovers of a previous update: the old exe and installers.
fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
    }
    if let Some(dir) = updates_dir() {
        let cur = current_version();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let ver = name.split('-').next().unwrap_or("");
                if !is_newer(ver, &cur) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(is_newer("0.2.10", "0.2.9"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
    }

    #[test]
    fn sha() {
        assert_eq!(sha256_hex(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}

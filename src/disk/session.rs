//! One elevated helper per session. The first change to a disk starts it
//! (Windows asks for permission once); it then stays connected to this app
//! through a named pipe and runs every later plan without asking again. It
//! closes with the app.
//!
//! Both ends check who is on the other side of the pipe (process ids), so no
//! other program can drive the helper or pose as it.

use super::*;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};

struct Conn {
    out: File,
    input: BufReader<File>,
    /// The helper process (closed on drop).
    proc: usize,
}

impl Drop for Conn {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(self.proc as *mut _));
        }
    }
}

static CONN: Mutex<Option<Conn>> = Mutex::new(None);

/// A helper started but not connected yet.
struct Starting {
    proc: usize,
    pid: u32,
    pipe: String,
}

/// Whether this session already has an approved helper.
pub fn ready() -> bool {
    CONN.lock().unwrap().is_some()
}

/// Run `plan` in the helper, starting it first when needed.
pub fn launch(plan: Plan, hwnd: crate::shell::Hwnd, ctx: Option<eframe::egui::Context>) -> Result<Run, String> {
    let conn = CONN.lock().unwrap().take();
    let starting = match conn {
        Some(_) => None,
        None => Some(start(hwnd)?),
    };
    let status = Arc::new(Mutex::new(Status { steps: plan.ops.len(), text: "Iniciando…".into(), frac: -1.0, ..Default::default() }));
    let (st, p) = (status.clone(), plan.clone());
    std::thread::spawn(move || {
        // The permission prompt can leave another window in front.
        let front = |ctx: &Option<eframe::egui::Context>| {
            if let Some(c) = ctx {
                c.send_viewport_cmd(eframe::egui::ViewportCommand::Focus);
                c.request_repaint();
            }
        };
        front(&ctx);
        let conn = match (conn, starting) {
            (Some(c), _) => Ok(c),
            (None, Some(s)) => connect(s),
            (None, None) => Err("O processo de disco não está disponível.".into()),
        };
        let res = conn.and_then(|mut c| {
            let r = exchange(&mut c, &p, &st, &ctx);
            if r.is_ok() {
                // Keep it for the next plan.
                *CONN.lock().unwrap() = Some(c);
            }
            r
        });
        if let Err(e) = res {
            let mut s = st.lock().unwrap();
            s.done = true;
            s.error.get_or_insert(e);
        }
        front(&ctx);
    });
    Ok(Run { plan, status })
}

/// Run `plan` and wait for it (for callers already off the UI thread).
pub fn run_blocking(plan: Plan, hwnd: crate::shell::Hwnd) -> Result<(), String> {
    let run = launch(plan, hwnd, None)?;
    loop {
        {
            let s = run.status.lock().unwrap();
            if s.done {
                return s.error.clone().map_or(Ok(()), Err);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Send one plan and follow its progress until the helper says it's done.
fn exchange(c: &mut Conn, plan: &Plan, st: &Arc<Mutex<Status>>, ctx: &Option<eframe::egui::Context>) -> Result<(), String> {
    let lost = |e: std::io::Error| format!("O processo de disco foi encerrado ({e}).");
    let mut line = serde_json::to_vec(plan).map_err(|e| e.to_string())?;
    line.push(b'\n');
    c.out.write_all(&line).map_err(lost)?;
    c.out.flush().map_err(lost)?;
    let mut buf = String::new();
    loop {
        buf.clear();
        if c.input.read_line(&mut buf).map_err(lost)? == 0 {
            return Err("O processo de disco terminou inesperadamente.".into());
        }
        let Ok(s) = serde_json::from_str::<Status>(buf.trim()) else { continue };
        let done = s.done;
        *st.lock().unwrap() = s;
        if let Some(c) = ctx {
            c.request_repaint();
        }
        if done {
            return Ok(());
        }
    }
}

fn start(hwnd: crate::shell::Hwnd) -> Result<Starting, String> {
    use windows::Win32::System::Threading::GetProcessId;
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::PCWSTR;

    let sid = user_sid().ok_or("Não foi possível identificar o usuário atual.")?;
    let pipe = format!(r"\\.\pipe\nexfiles-disk-{}-{}", std::process::id(), crate::util::now_nanos());
    let params = format!("--nx-disk-host \"{pipe}\" {} {sid}", std::process::id());
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (verb, file, par) = (crate::shell::wide("runas"), crate::shell::wide(&exe), crate::shell::wide(&params));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: hwnd.get(),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(par.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        // 1223: the user said no to the permission prompt.
        return Err(if e.code().0 as u32 & 0xFFFF == 1223 { "É preciso permitir o acesso de administrador para alterar discos.".into() } else { e.message() });
    }
    let pid = unsafe { GetProcessId(info.hProcess) };
    Ok(Starting { proc: info.hProcess.0 as usize, pid, pipe })
}

/// Open the helper's pipe once it exists, and make sure it is our helper.
fn connect(s: Starting) -> Result<Conn, String> {
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows::Win32::System::Threading::WaitForSingleObject;
    let proc = HANDLE(s.proc as *mut _);
    let start = std::time::Instant::now();
    let file = loop {
        if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(&s.pipe) {
            break f;
        }
        if unsafe { WaitForSingleObject(proc, 100) } == WAIT_OBJECT_0 || start.elapsed().as_secs() > 30 {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(proc);
            }
            return Err("O processo de disco não respondeu.".into());
        }
    };
    let conn = Conn { input: BufReader::new(file.try_clone().map_err(|e| e.to_string())?), out: file, proc: s.proc };
    let mut server = 0u32;
    use std::os::windows::io::AsRawHandle;
    let ok = unsafe { GetNamedPipeServerProcessId(HANDLE(conn.out.as_raw_handle()), &mut server) }.is_ok();
    if !ok || server != s.pid {
        return Err("O processo de disco não pôde ser verificado.".into());
    }
    Ok(conn)
}

/// This user's SID ("S-1-5-21-…"), so the helper can let us (and only us,
/// besides admins) open its pipe.
fn user_sid() -> Option<String> {
    use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let tok = super::win::Handle(tok);
        let mut buf = vec![0u64; 64];
        let mut n = 0u32;
        GetTokenInformation(tok.0, TokenUser, Some(buf.as_mut_ptr() as *mut _), (buf.len() * 8) as u32, &mut n).ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = windows::core::PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole pipe round trip against the real executable, started
    /// without elevation; renaming a drive that doesn't exist changes nothing.
    #[test]
    #[ignore]
    fn round_trip() {
        use std::os::windows::io::IntoRawHandle;
        let exe = std::env::var("NX_EXE").expect("NX_EXE");
        let pipe = format!(r"\\.\pipe\nexfiles-disk-test-{}", crate::util::now_nanos());
        let child = std::process::Command::new(exe).args(["--nx-disk-host", &pipe, &std::process::id().to_string(), &user_sid().unwrap()]).spawn().unwrap();
        let pid = child.id();
        let proc = child.into_raw_handle() as usize;
        let mut c = connect(Starting { proc, pid, pipe }).unwrap();
        for _ in 0..2 {
            let st = Arc::new(Mutex::new(Status::default()));
            let plan = Plan { title: String::new(), ops: vec![Op::Label { letter: 'Q', label: "X".into() }] };
            exchange(&mut c, &plan, &st, &None).unwrap();
            let s = st.lock().unwrap().clone();
            assert!(s.done);
            println!("{:?}", s.error);
            assert!(s.error.is_some());
        }
    }
}

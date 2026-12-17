//! Helper processes for heavy previews.
//!
//! PDF rendering (`Windows.Data.Pdf`) and playback (Media Foundation + D3D11)
//! load drivers and caches that stay in a process long after the preview is
//! closed. They run in a child copy of this executable instead, talking over
//! stdin (requests, one per line) and stdout (framed messages), so all of that
//! memory goes away when the preview does. A crashing codec only takes the
//! helper down, too.

use std::io::{self, BufRead, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// If this process was started as a helper, run it and return its exit code.
pub fn dispatch() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    let kind = args.next()?;
    let rest: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    match kind.to_str()? {
        "--remove-integration" => Some(crate::integration::remove()),
        "--nx-art" => Some(crate::artwork::host_main(&rest)),
        "--nx-pdf" => Some(crate::pdf::host_main(&rest)),
        "--nx-media" => Some(crate::media::host_main(&rest)),
        "--nx-disk-host" => Some(crate::disk::worker::host_main(&rest)),
        _ => None,
    }
}

/// A running helper; killed when dropped.
pub struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Helper {
    pub fn spawn(kind: &str, path: &Path, extra: &[String]) -> Option<(Self, ChildStdout)> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let exe = std::env::current_exe().ok()?;
        let mut child = Command::new(exe)
            .arg(kind)
            .arg(path)
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .ok()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take()?;
        Some((Self { child, stdin }, stdout))
    }

    /// Send one request line (ignored if the helper is gone).
    pub fn send(&mut self, line: &str) {
        if let Some(w) = &mut self.stdin {
            if writeln!(w, "{line}").and_then(|_| w.flush()).is_err() {
                self.stdin = None;
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // Closing stdin ends the helper on its own; kill makes it immediate.
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Lines from the parent; the helper exits when the parent closes stdin
/// (or dies), so it can never outlive the app.
pub fn requests() -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
        std::process::exit(0);
    });
    rx
}

// ---------------------------------------------------------------------------
// Framing: [tag u8][len u32 LE][payload]

pub fn write_msg(w: &mut impl Write, tag: u8, payload: &[u8]) -> io::Result<()> {
    w.write_all(&[tag])?;
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

pub fn read_msg(r: &mut impl Read) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head).ok()?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).ok()?;
    Some((head[0], buf))
}

/// Little-endian payload builder / reader.
#[derive(Default)]
pub struct Buf(pub Vec<u8>);

impl Buf {
    pub fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn f64(mut self, v: f64) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn bytes(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
}

pub struct Cur<'a>(pub &'a [u8]);

impl Cur<'_> {
    pub fn u32(&mut self) -> Option<u32> {
        let (h, t) = self.0.split_at_checked(4)?;
        self.0 = t;
        Some(u32::from_le_bytes(h.try_into().ok()?))
    }
    pub fn f64(&mut self) -> Option<f64> {
        let (h, t) = self.0.split_at_checked(8)?;
        self.0 = t;
        Some(f64::from_le_bytes(h.try_into().ok()?))
    }
    pub fn rest(&self) -> &[u8] {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing() {
        let mut v = Vec::new();
        write_msg(&mut v, 7, &Buf::default().u32(5).f64(1.5).bytes(b"ok").0).unwrap();
        write_msg(&mut v, 1, &[]).unwrap();
        let mut r = v.as_slice();
        let (t, p) = read_msg(&mut r).unwrap();
        assert_eq!(t, 7);
        let mut c = Cur(&p);
        assert_eq!((c.u32(), c.f64(), c.rest()), (Some(5), Some(1.5), &b"ok"[..]));
        assert_eq!(read_msg(&mut r), Some((1, vec![])));
        assert_eq!(read_msg(&mut r), None);
    }
}

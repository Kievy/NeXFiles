//! The Recycle Bin, read directly: every drive keeps the user's deleted
//! items in `X:\$Recycle.Bin\<SID>\` as pairs of `$R…` (the content) and
//! `$I…` (original path, size and deletion time).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct Item {
    /// The deleted file/folder itself (`$R…`).
    pub data: PathBuf,
    /// Its metadata file (`$I…`).
    pub info: PathBuf,
    pub original: PathBuf,
    pub deleted: Option<SystemTime>,
    pub size: u64,
}

impl Item {
    pub fn name(&self) -> String {
        crate::util::display_name(&self.original)
    }
}

/// Parse a `$I` file (format 1: Vista–8.1, format 2: Windows 10+).
fn parse_info(b: &[u8]) -> Option<(PathBuf, u64, Option<SystemTime>)> {
    let u64_at = |i: usize| b.get(i..i + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap()));
    let version = u64_at(0)?;
    let size = u64_at(8)?;
    let ft = u64_at(16)?;
    let utf16: Vec<u16> = match version {
        1 => b.get(24..24 + 520)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
        2 => {
            let n = u32::from_le_bytes(b.get(24..28)?.try_into().ok()?) as usize;
            b.get(28..28 + n.min(32_768) * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
        }
        _ => return None,
    };
    let end = utf16.iter().position(|&c| c == 0).unwrap_or(utf16.len());
    let path = PathBuf::from(String::from_utf16_lossy(&utf16[..end]));
    // FILETIME: 100 ns ticks since 1601.
    const EPOCH_DIFF: u64 = 11_644_473_600;
    let deleted = (ft / 10_000_000).checked_sub(EPOCH_DIFF).map(|s| UNIX_EPOCH + Duration::from_secs(s));
    Some((path, size, deleted))
}

/// The user's bin folder on every drive that has one.
fn bins() -> Vec<PathBuf> {
    let Some(sid) = crate::shell::user_sid() else { return Vec::new() };
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\$Recycle.Bin", (b'A' + i) as char)).join(&sid))
        .filter(|p| p.is_dir())
        .collect()
}

/// Everything in the Recycle Bin. Blocking: call off-thread.
pub fn list() -> Vec<Item> {
    let mut out = Vec::new();
    for bin in bins() {
        let Ok(rd) = std::fs::read_dir(&bin) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("$I") else { continue };
            let data = bin.join(format!("$R{rest}"));
            if !data.exists() {
                continue;
            }
            let Ok(bytes) = std::fs::read(e.path()) else { continue };
            if let Some((original, size, deleted)) = parse_info(&bytes) {
                out.push(Item { data, info: e.path(), original, deleted, size });
            }
        }
    }
    out
}

/// Put items back where they came from (next to it if the name is taken).
/// Returns the restored paths.
pub fn restore(items: &[Item]) -> Result<Vec<PathBuf>, String> {
    let mut done = Vec::new();
    let mut errors = Vec::new();
    for it in items {
        if let Some(parent) = it.original.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let target = crate::archive::unique(&it.original);
        match std::fs::rename(&it.data, &target) {
            Ok(()) => {
                let _ = std::fs::remove_file(&it.info);
                done.push(target);
            }
            Err(e) => errors.push(format!("{}: {}", it.name(), crate::fsmodel::io_message(&e))),
        }
    }
    notify_changed(items);
    if errors.is_empty() { Ok(done) } else { Err(errors.join("\n")) }
}

/// Delete items for good, reporting progress on `job`.
pub fn purge(items: &[Item], job: &crate::jobs::Job) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let total = items.len() as u64;
    job.items_total.store(total, Ordering::Relaxed);
    job.set(0, total);
    let mut errors = Vec::new();
    let mut done = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if job.cancelled() {
            notify_changed(&done);
            return Err("Cancelado".into());
        }
        job.set_current(&it.name());
        let r = if it.data.is_dir() { remove_dir_force(&it.data) } else { remove_file_force(&it.data) };
        match r {
            Ok(()) => {
                let _ = std::fs::remove_file(&it.info);
                done.push(it.clone());
            }
            Err(e) => errors.push(format!("{}: {}", it.name(), crate::fsmodel::io_message(&e))),
        }
        job.items_done.store(i as u64 + 1, Ordering::Relaxed);
        job.set(i as u64 + 1, total);
    }
    notify_changed(items);
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

/// Empty the whole bin with our own progress (no Explorer dialog).
pub fn empty(job: &crate::jobs::Job) -> Result<(), String> {
    let items = list();
    let had_items = !items.is_empty() || crate::shell::recycle_bin_info().1 > 0;
    let r = purge(&items, job);
    if r.is_ok() && !job.cancelled() {
        // Whatever we couldn't read as $I/$R pairs, and the shell's own
        // "bin is empty" state: silently (no confirmation, progress or sound).
        crate::shell::empty_recycle_bin_quiet();
        if had_items && !job.cancelled() && crate::shell::bin_is_empty() {
            play_empty_sound();
        }
    }
    r
}

fn play_empty_sound() {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(sound: *const u8, module: isize, flags: u32) -> i32;
    }
    // Static WAV stays alive for asynchronous playback. No default beep on failure.
    const WAV: &[u8] = include_bytes!("../assets/empty.wav");
    const ASYNC_MEMORY_NODEFAULT: u32 = 1 | 4 | 2;
    unsafe { PlaySoundW(WAV.as_ptr(), 0, ASYNC_MEMORY_NODEFAULT); }
}

fn remove_file_force(p: &Path) -> std::io::Result<()> {
    std::fs::remove_file(p).or_else(|_| {
        let _ = crate::shell::set_readonly(p, false);
        std::fs::remove_file(p)
    })
}

fn remove_dir_force(p: &Path) -> std::io::Result<()> {
    if std::fs::remove_dir_all(p).is_ok() {
        return Ok(());
    }
    // Read-only files stop remove_dir_all: clear them and retry.
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let _ = crate::shell::set_readonly(&e.path(), false);
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    stack.push(e.path());
                }
            }
        }
    }
    std::fs::remove_dir_all(p)
}

/// Tell Explorer (and its Recycle Bin icon) that the bins changed.
fn notify_changed(items: &[Item]) {
    use windows::Win32::UI::Shell::{SHCNE_UPDATEDIR, SHCNF_PATHW, SHChangeNotify};
    let mut dirs: Vec<&Path> = items.iter().filter_map(|i| i.data.parent()).collect();
    dirs.sort();
    dirs.dedup();
    for d in dirs {
        let w = crate::shell::wide(d);
        unsafe { SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, Some(w.as_ptr() as *const _), None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v2() {
        let path = "C:\\Users\\x\\ação.txt";
        let w: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut b = Vec::new();
        b.extend(2u64.to_le_bytes());
        b.extend(1234u64.to_le_bytes());
        // 2024-01-01T00:00:00Z as FILETIME
        b.extend(((1_704_067_200u64 + 11_644_473_600) * 10_000_000).to_le_bytes());
        b.extend((w.len() as u32).to_le_bytes());
        for c in &w {
            b.extend(c.to_le_bytes());
        }
        let (p, size, when) = parse_info(&b).unwrap();
        assert_eq!(p, PathBuf::from(path));
        assert_eq!(size, 1234);
        assert_eq!(when, Some(UNIX_EPOCH + Duration::from_secs(1_704_067_200)));
        assert!(parse_info(&b[..20]).is_none());
    }
}

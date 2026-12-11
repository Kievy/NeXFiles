//! Copy and move done by the app itself (instead of the Windows shell dialog):
//! byte-level progress through `CopyFileExW`, instant renames within a volume,
//! folder merging, and name conflicts asked in the app's own dialog.

use crate::jobs::{Choice, Conflict, Job, Side};
use eframe::egui;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    COPYFILE_FLAGS, COPYPROGRESSROUTINE_PROGRESS, CopyFileExW, LPPROGRESS_ROUTINE_CALLBACK_REASON, PROGRESS_CANCEL, PROGRESS_CONTINUE,
};
use windows::core::HSTRING;

/// Folder depth guard (junction loops).
const MAX_DEPTH: usize = 64;

struct Run<'a> {
    job: &'a Job,
    ctx: &'a egui::Context,
    mv: bool,
    /// Answer kept for every later conflict ("do this for all").
    policy: Option<Choice>,
    errors: Vec<String>,
    /// Bytes of finished files (the file in flight is added by the callback).
    base: u64,
}

/// Volume of a path ("C:" / "\\server\share"), lower-cased.
fn volume(p: &Path) -> Option<String> {
    match p.components().next() {
        Some(Component::Prefix(pre)) => Some(pre.as_os_str().to_string_lossy().to_lowercase()),
        _ => None,
    }
}

pub fn same_volume(a: &Path, b: &Path) -> bool {
    volume(a).is_some() && volume(a) == volume(b)
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// "foto.jpg" -> "foto - Cópia.jpg", then "foto - Cópia (2).jpg"…
pub fn copy_name(target: &Path, is_dir: bool) -> PathBuf {
    let parent = target.parent().unwrap_or(Path::new(""));
    let name = name_of(target);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.clone(), String::new()),
    };
    let first = parent.join(format!("{stem} - Cópia{ext}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| parent.join(format!("{stem} - Cópia ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

/// "foto.jpg" -> "foto (2).jpg"…
fn keep_both_name(target: &Path, is_dir: bool) -> PathBuf {
    let parent = target.parent().unwrap_or(Path::new(""));
    let name = name_of(target);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.clone(), String::new()),
    };
    (2..).map(|n| parent.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap()
}

fn side(meta: &std::fs::Metadata) -> Side {
    Side { size: if meta.is_dir() { 0 } else { meta.len() }, modified: meta.modified().ok() }
}

fn is_dir_follow(p: &Path, meta: &std::fs::Metadata) -> bool {
    meta.is_dir() || (meta.file_type().is_symlink() && p.is_dir())
}

/// Bytes and files under `p`.
fn scan(p: &Path, depth: usize, job: &Job, acc: &mut (u64, u64)) {
    if job.cancelled() || depth > MAX_DEPTH {
        return;
    }
    let Ok(meta) = std::fs::symlink_metadata(p) else { return };
    if is_dir_follow(p, &meta) {
        acc.1 += 1;
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                scan(&e.path(), depth + 1, job, acc);
            }
        }
    } else {
        acc.0 += meta.len();
        acc.1 += 1;
    }
}

fn remove_any(p: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(p)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        std::fs::remove_dir_all(p)
    } else {
        clear_readonly(p, &meta);
        if meta.is_dir() { std::fs::remove_dir(p) } else { std::fs::remove_file(p) }
    }
}

fn clear_readonly(p: &Path, meta: &std::fs::Metadata) {
    if meta.permissions().readonly() {
        let mut perm = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        let _ = std::fs::set_permissions(p, perm);
    }
}

struct CopyData<'a> {
    job: &'a Job,
    base: u64,
}

unsafe extern "system" fn progress_cb(
    _total: i64,
    transferred: i64,
    _stream_size: i64,
    _stream_transferred: i64,
    _stream: u32,
    _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _src: HANDLE,
    _dst: HANDLE,
    data: *const core::ffi::c_void,
) -> COPYPROGRESSROUTINE_PROGRESS {
    let d = unsafe { &*(data as *const CopyData) };
    let done = d.base + transferred.max(0) as u64;
    d.job.bytes_done.store(done, Ordering::Relaxed);
    d.job.set(done, d.job.bytes_total.load(Ordering::Relaxed));
    if d.job.cancelled() { PROGRESS_CANCEL } else { PROGRESS_CONTINUE }
}

impl Run<'_> {
    fn error(&mut self, what: &Path, e: impl std::fmt::Display) {
        if self.errors.len() < 50 {
            self.errors.push(format!("“{}”: {e}", name_of(what)));
        }
    }

    fn file_done(&mut self, size: u64) {
        self.base += size;
        let j = self.job;
        j.bytes_done.store(self.base, Ordering::Relaxed);
        j.items_done.fetch_add(1, Ordering::Relaxed);
        j.set(self.base, j.bytes_total.load(Ordering::Relaxed));
    }

    /// Account for a whole skipped subtree.
    fn skip(&mut self, src: &Path) {
        let mut acc = (0, 0);
        scan(src, 0, self.job, &mut acc);
        self.base += acc.0;
        self.job.items_done.fetch_add(acc.1, Ordering::Relaxed);
        self.job.bytes_done.store(self.base, Ordering::Relaxed);
    }

    fn resolve(&mut self, src_meta: &std::fs::Metadata, target: &Path, existing: &std::fs::Metadata) -> Option<Choice> {
        if let Some(c) = self.policy {
            return Some(c);
        }
        let q = Conflict {
            name: name_of(target),
            dest_dir: target.parent().map(Path::to_path_buf).unwrap_or_default(),
            source: side(src_meta),
            existing: side(existing),
        };
        let (choice, all) = self.job.ask(q, self.ctx)?;
        if all {
            self.policy = Some(choice);
        }
        Some(choice)
    }

    /// Copy or move `src` to `target`; returns where it ended up.
    fn item(&mut self, src: &Path, target: PathBuf, depth: usize) -> Option<PathBuf> {
        if self.job.cancelled() {
            return None;
        }
        if depth > MAX_DEPTH {
            self.error(src, "pastas aninhadas demais");
            return None;
        }
        let meta = match std::fs::symlink_metadata(src) {
            Ok(m) => m,
            Err(e) => {
                self.error(src, crate::fsmodel::io_message(&e));
                return None;
            }
        };
        let is_dir = is_dir_follow(src, &meta);
        self.job.set_current(&name_of(src));
        let mut target = target;
        if let Ok(existing) = std::fs::symlink_metadata(&target) {
            let same = src.to_string_lossy().eq_ignore_ascii_case(&target.to_string_lossy());
            if same {
                return Some(target);
            }
            if !(is_dir && existing.is_dir()) {
                // Folder onto folder merges; anything else asks.
                match self.resolve(&meta, &target, &existing) {
                    None => return None,
                    Some(Choice::Skip) => {
                        self.skip(src);
                        return None;
                    }
                    Some(Choice::KeepBoth) => target = keep_both_name(&target, is_dir),
                    Some(Choice::Replace) => {
                        if let Err(e) = remove_any(&target) {
                            self.error(&target, crate::fsmodel::io_message(&e));
                            self.skip(src);
                            return None;
                        }
                    }
                }
            }
        }

        if is_dir {
            // Within a volume a folder that isn't merging moves in one rename.
            if self.mv && !target.exists() && same_volume(src, &target) && std::fs::rename(src, &target).is_ok() {
                self.skip(&target);
                return Some(target);
            }
            if let Err(e) = std::fs::create_dir(&target) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    self.error(&target, crate::fsmodel::io_message(&e));
                    self.skip(src);
                    return None;
                }
            }
            self.job.items_done.fetch_add(1, Ordering::Relaxed);
            match std::fs::read_dir(src) {
                Ok(rd) => {
                    let children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                    for c in children {
                        if self.job.cancelled() {
                            return None;
                        }
                        let t = target.join(c.file_name().unwrap_or_default());
                        self.item(&c, t, depth + 1);
                    }
                }
                Err(e) => self.error(src, crate::fsmodel::io_message(&e)),
            }
            if self.mv {
                // Only goes if everything inside went.
                let _ = std::fs::remove_dir(src);
            }
            return Some(target);
        }

        let size = meta.len();
        if self.mv && same_volume(src, &target) {
            match std::fs::rename(src, &target) {
                Ok(()) => {
                    self.file_done(size);
                    return Some(target);
                }
                Err(e) if e.raw_os_error() != Some(17) => {
                    self.error(src, crate::fsmodel::io_message(&e));
                    self.file_done(size);
                    return None;
                }
                Err(_) => {} // ERROR_NOT_SAME_DEVICE (mount points): copy instead
            }
        }
        let data = CopyData { job: self.job, base: self.base };
        let r = unsafe {
            CopyFileExW(
                &HSTRING::from(src.as_os_str()),
                &HSTRING::from(target.as_os_str()),
                Some(progress_cb),
                Some(&data as *const CopyData as *const core::ffi::c_void),
                None,
                COPYFILE_FLAGS(0),
            )
        };
        if let Err(e) = r {
            if self.job.cancelled() {
                return None;
            }
            let code = (e.code().0 as u32) & 0xFFFF;
            let msg = std::io::Error::from_raw_os_error(code as i32);
            self.error(src, crate::fsmodel::io_message(&msg));
            self.file_done(size);
            return None;
        }
        self.file_done(size);
        if self.mv {
            clear_readonly(src, &meta);
            if let Err(e) = std::fs::remove_file(src) {
                self.error(src, crate::fsmodel::io_message(&e));
            }
        }
        Some(target)
    }
}

/// Copy (or move) `sources` into the folder `dest`. Returns the new paths of
/// the top-level items.
pub fn transfer(sources: &[PathBuf], dest: &Path, mv: bool, job: &Job, ctx: &egui::Context) -> Result<Vec<PathBuf>, String> {
    for s in sources {
        if dest.starts_with(s) {
            return Err(format!("A pasta de destino está dentro de “{}”", name_of(s)));
        }
    }
    let mut out = Vec::new();
    let mut todo: Vec<(PathBuf, PathBuf)> = Vec::new();
    for s in sources {
        let in_place = s.parent() == Some(dest);
        if mv && in_place {
            continue;
        }
        let is_dir = s.is_dir();
        let target = if in_place { copy_name(&dest.join(name_of(s)), is_dir) } else { dest.join(name_of(s)) };
        // Moving within a volume to a free name: one rename, nothing to count.
        if mv && same_volume(s, dest) && std::fs::symlink_metadata(&target).is_err() && std::fs::rename(s, &target).is_ok() {
            out.push(target);
            continue;
        }
        todo.push((s.clone(), target));
    }
    if todo.is_empty() {
        return Ok(out);
    }

    job.set_current("Calculando…");
    let mut acc = (0u64, 0u64);
    for (s, _) in &todo {
        scan(s, 0, job, &mut acc);
    }
    if job.cancelled() {
        return Err("Cancelado".into());
    }
    job.bytes_total.store(acc.0, Ordering::Relaxed);
    job.items_total.store(acc.1, Ordering::Relaxed);
    job.progress.store(0, Ordering::Relaxed);

    let mut run = Run { job, ctx, mv, policy: None, errors: Vec::new(), base: 0 };
    for (s, t) in todo {
        if job.cancelled() {
            break;
        }
        if let Some(p) = run.item(&s, t, 0) {
            out.push(p);
        }
    }
    if job.cancelled() {
        return if out.is_empty() { Err("Cancelado".into()) } else { Ok(out) };
    }
    match run.errors.len() {
        0 => Ok(out),
        1 => Err(format!("Não foi possível {} {}", if mv { "mover" } else { "copiar" }, run.errors[0])),
        n => Err(format!("{n} itens não puderam ser {}. Primeiro: {}", if mv { "movidos" } else { "copiados" }, run.errors[0])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-fileops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn copy_move_merge() {
        let ctx = egui::Context::default();
        let root = tmp("cmm");
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join("pasta/sub")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("pasta/a.txt"), "aaa").unwrap();
        std::fs::write(src.join("pasta/sub/b.txt"), "bbbb").unwrap();
        std::fs::write(src.join("solo.txt"), "s").unwrap();

        // Copy.
        let job = Job::with_icon("t".into(), crate::icons::Icon::Copy);
        let out = transfer(&[src.join("pasta"), src.join("solo.txt")], &dst, false, &job, &ctx).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(std::fs::read_to_string(dst.join("pasta/sub/b.txt")).unwrap(), "bbbb");
        assert_eq!(job.bytes_done.load(Ordering::Relaxed), 8);
        assert!(src.join("pasta/a.txt").exists());

        // Copy into the same folder makes " - Cópia".
        let job = Job::with_icon("t".into(), crate::icons::Icon::Copy);
        let out = transfer(&[dst.join("solo.txt")], &dst, false, &job, &ctx).unwrap();
        assert_eq!(out[0], dst.join("solo - Cópia.txt"));

        // Move merges folders; file conflict answered "keep both" for all.
        std::fs::write(src.join("pasta/novo.txt"), "n").unwrap();
        let job = Job::with_icon("t".into(), crate::icons::Icon::Copy);
        let j2 = job.clone();
        let answerer = std::thread::spawn(move || {
            for _ in 0..100 {
                if j2.question().is_some() {
                    j2.answer(Choice::KeepBoth, true);
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        });
        transfer(&[src.join("pasta")], &dst, true, &job, &ctx).unwrap();
        assert!(answerer.join().unwrap());
        assert!(dst.join("pasta/novo.txt").exists());
        assert!(dst.join("pasta/a (2).txt").exists());
        assert!(dst.join("pasta/sub/b (2).txt").exists());
        assert!(!src.join("pasta").exists());

        // Into itself is refused.
        let job = Job::with_icon("t".into(), crate::icons::Icon::Copy);
        assert!(transfer(&[dst.join("pasta")], &dst.join("pasta/sub"), false, &job, &ctx).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}

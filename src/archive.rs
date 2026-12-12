//! Archive listing, extraction and zip creation.
//!
//! Zip is handled natively (names in any script, progress by bytes). Every
//! other format (7z, rar, tar.gz/.bz2/.xz/.zst, cab…) goes through the
//! `tar.exe` (bsdtar/libarchive) that ships with Windows 10/11, run hidden;
//! its progress comes from its verbose output, matched against a listing.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub use crate::jobs::Job;

/// Extensions we extract on double-click.
pub fn is_archive(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    [".zip", ".7z", ".rar", ".tar", ".tgz", ".tbz", ".tbz2", ".txz", ".tzst", ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".cab"]
        .iter()
        .any(|e| name.ends_with(e))
}

/// "fotos.tar.gz" -> "fotos".
pub fn stem(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lower = name.to_lowercase();
    for ext in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if lower.ends_with(ext) {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => name[..i].to_string(),
        _ => name,
    }
}

fn tar_exe() -> Result<PathBuf, String> {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let p = root.join("System32").join("tar.exe");
    if p.exists() { Ok(p) } else { Err("O extrator do Windows (tar.exe) não foi encontrado".into()) }
}

fn tar() -> Result<Command, String> {
    let mut c = Command::new(tar_exe()?);
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    Ok(c)
}

/// `path`, or "name (2)", "name (3)"… if it already exists.
pub fn unique(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or(Path::new(""));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (base, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !path.is_dir() => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.clone(), String::new()),
    };
    (2..).map(|n| parent.join(format!("{base} ({n}){ext}"))).find(|p| !p.exists()).unwrap()
}

/// Sizes of the entries, in archive order (what `-v` reports while extracting).
fn list_sizes(archive: &Path) -> Result<Vec<u64>, String> {
    let out = tar()?.arg("-tvf").arg(archive).stdout(Stdio::piped()).stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(tar_error(&String::from_utf8_lossy(&out.stderr)));
    }
    // "-rw-r--r--  0 0      0       1234 Dec 11 18:54 name"
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.split_whitespace().nth(4).and_then(|s| s.parse().ok()).unwrap_or(0))
        .collect())
}

/// A readable message from bsdtar's stderr.
fn tar_error(stderr: &str) -> String {
    let line = stderr.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("x ") && !l.starts_with("a ")).last().unwrap_or("");
    let lower = line.to_lowercase();
    if lower.contains("passphrase") || lower.contains("encrypt") {
        "O arquivo é protegido por senha".into()
    } else if lower.contains("unrecognized archive format") || lower.contains("truncated") || lower.contains("damaged") {
        "Arquivo compactado inválido ou corrompido".into()
    } else if line.is_empty() {
        "Não foi possível extrair o arquivo".into()
    } else {
        line.trim_start_matches("tar.exe: ").trim_start_matches("tar: ").to_string()
    }
}

/// Run tar, counting its verbose lines (prefix `tag`) to drive `job`.
/// `weights[i]` is the share of entry i (empty: count lines over `n`).
fn run_verbose(mut cmd: Command, job: &Job, tag: &str, weights: &[u64], n: u64) -> Result<(), String> {
    let mut child = cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let stderr = child.stderr.take().unwrap();
    let total: u64 = if weights.is_empty() { n } else { weights.iter().sum::<u64>().max(1) };
    let tag = tag.to_string();
    let weights = weights.to_vec();
    let job_ptr: &Job = job;
    let errors = std::thread::scope(|s| {
        let reader = s.spawn(move || {
            let mut errors = String::new();
            let (mut k, mut done) = (0usize, 0u64);
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                if line.starts_with(&tag) {
                    // An entry starts: everything before it is done.
                    if weights.is_empty() {
                        done += 1;
                    } else if k > 0 {
                        done += weights.get(k - 1).copied().unwrap_or(0);
                    }
                    k += 1;
                    job_ptr.set(done, total);
                } else {
                    errors.push_str(&line);
                    errors.push('\n');
                }
            }
            errors
        });
        loop {
            if job_ptr.cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                break Err("Cancelado".to_string());
            }
            match child.try_wait() {
                Ok(Some(st)) => break if st.success() { Ok(()) } else { Err(String::new()) },
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(40)),
                Err(e) => break Err(e.to_string()),
            }
        }
        .map_err(|e| (e, reader.join().unwrap_or_default()))
    });
    match errors {
        Ok(()) => Ok(()),
        Err((e, _)) if e == "Cancelado" => Err(e),
        Err((e, stderr)) if e.is_empty() => Err(tar_error(&stderr)),
        Err((e, _)) => Err(e),
    }
}

/// Extract `archive` into `parent`. A single top-level item lands directly
/// in `parent`; several go into a new folder named after the archive.
/// Returns what was created (to select it).
pub fn extract(archive: &Path, parent: &Path, job: &Job) -> Result<PathBuf, String> {
    let tmp = temp_dir_in(parent)?;
    let r = if is_zip(archive) {
        unzip(archive, &tmp, None, job)
    } else {
        list_sizes(archive).and_then(|sizes| {
            if job.cancel.load(Ordering::Relaxed) {
                return Err("Cancelado".into());
            }
            let mut cmd = tar()?;
            cmd.arg("-xvf").arg(archive).arg("-C").arg(&tmp);
            run_verbose(cmd, job, "x ", &sizes, 0)
        })
    };
    if let Err(e) = r {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let items: Vec<PathBuf> = std::fs::read_dir(&tmp).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).collect();
    let result = if items.len() == 1 {
        let name = items[0].file_name().unwrap().to_owned();
        let dest = unique(&parent.join(name));
        let r = std::fs::rename(&items[0], &dest);
        let _ = std::fs::remove_dir_all(&tmp);
        r.map(|_| dest)
    } else {
        let dest = unique(&parent.join(stem(archive)));
        let r = std::fs::rename(&tmp, &dest);
        if r.is_ok() {
            crate::shell::set_hidden(&dest, false);
        } else {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        r.map(|_| dest)
    };
    job.progress.store(1000, Ordering::Relaxed);
    result.map_err(|e| crate::fsmodel::io_message(&e))
}

/// Compress `sources` (siblings) into the zip `dest`. Returns `dest`.
pub fn compress(sources: &[PathBuf], dest: &Path, job: &Job) -> Result<PathBuf, String> {
    let parent = sources.first().and_then(|p| p.parent()).ok_or("Nada para compactar")?;
    // Everything to add, relative to `parent`, with the total size for progress.
    let mut items: Vec<(PathBuf, String, bool, u64)> = Vec::new();
    let mut stack: Vec<PathBuf> = sources.to_vec();
    while let Some(p) = stack.pop() {
        if job.cancelled() {
            return Err("Cancelado".into());
        }
        let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
        let rel = p.strip_prefix(parent).unwrap_or(&p).to_string_lossy().replace('\\', "/");
        if md.is_dir() {
            items.push((p.clone(), rel, true, 0));
            if let Ok(rd) = std::fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|e| e.path()));
            }
        } else {
            items.push((p, rel, false, md.len()));
        }
    }
    items.sort_by(|a, b| a.1.cmp(&b.1));
    let total: u64 = items.iter().map(|i| i.3).sum();
    job.bytes_total.store(total, Ordering::Relaxed);
    job.items_total.store(items.len() as u64, Ordering::Relaxed);
    let part = dest.with_extension("zip.nxpart");
    let r = (|| -> Result<(), String> {
        let f = std::fs::File::create(&part).map_err(|e| crate::fsmodel::io_message(&e))?;
        let mut zw = zip::ZipWriter::new(std::io::BufWriter::with_capacity(1 << 20, f));
        let mut done = 0u64;
        let mut buf = vec![0u8; 1 << 20];
        for (n, (path, rel, dir, size)) in items.iter().enumerate() {
            job.items_done.store(n as u64, Ordering::Relaxed);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .large_file(*size >= 0xFFFF_0000)
                .last_modified_time(zip_time(path));
            if *dir {
                zw.add_directory(rel.as_str(), opts).map_err(|e| e.to_string())?;
                continue;
            }
            job.set_current(rel.rsplit('/').next().unwrap_or(rel));
            let mut src = std::fs::File::open(path).map_err(|e| format!("{rel}: {}", crate::fsmodel::io_message(&e)))?;
            // Already-compressed media gains nothing from deflate.
            let opts = if stored_ext(rel) { opts.compression_method(zip::CompressionMethod::Stored) } else { opts };
            zw.start_file(rel.as_str(), opts).map_err(|e| e.to_string())?;
            loop {
                if job.cancelled() {
                    return Err("Cancelado".into());
                }
                let k = src.read(&mut buf).map_err(|e| crate::fsmodel::io_message(&e))?;
                if k == 0 {
                    break;
                }
                zw.write_all(&buf[..k]).map_err(|e| crate::fsmodel::io_message(&e))?;
                done += k as u64;
                job.bytes_done.store(done, Ordering::Relaxed);
                job.set(done, total.max(1));
            }
        }
        zw.finish().map_err(|e| e.to_string())?.flush().map_err(|e| crate::fsmodel::io_message(&e))?;
        Ok(())
    })();
    match r {
        Ok(()) => {
            std::fs::rename(&part, dest).map_err(|e| {
                let _ = std::fs::remove_file(&part);
                crate::fsmodel::io_message(&e)
            })?;
            job.progress.store(1000, Ordering::Relaxed);
            Ok(dest.to_path_buf())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

fn stored_ext(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "zip" | "7z" | "rar" | "gz" | "xz" | "bz2" | "zst" | "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "avif"
            | "mp4" | "mkv" | "mov" | "webm" | "avi" | "mp3" | "m4a" | "aac" | "ogg" | "opus" | "flac" | "docx" | "xlsx" | "pptx"
    )
}

fn zip_time(path: &Path) -> zip::DateTime {
    use chrono::{Datelike, Timelike};
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| {
            let t: chrono::DateTime<chrono::Local> = t.into();
            zip::DateTime::from_date_and_time(t.year() as u16, t.month() as u8, t.day() as u8, t.hour() as u8, t.minute() as u8, t.second() as u8).ok()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Browsing and partial extraction

/// One entry of an archive. `path` uses `/` and has no trailing slash.
#[derive(Clone, Debug)]
pub struct ArcEntry {
    pub path: String,
    pub size: u64,
    pub dir: bool,
}

pub fn is_zip(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && (magic == *b"PK\x03\x04" || magic == *b"PK\x05\x06")
}

fn zip_error(e: zip::result::ZipError) -> String {
    let s = e.to_string();
    if s.to_lowercase().contains("password") { "O arquivo é protegido por senha".into() } else { "Arquivo compactado inválido ou corrompido".into() }
}

fn clean_name(name: &str) -> String {
    name.replace('\\', "/").trim_start_matches("./").trim_matches('/').to_string()
}

/// Every entry, folders included (implied ones are added).
pub fn list(archive: &Path) -> Result<Vec<ArcEntry>, String> {
    let mut out: Vec<ArcEntry> = Vec::new();
    if is_zip(archive) {
        let f = std::fs::File::open(archive).map_err(|e| crate::fsmodel::io_message(&e))?;
        let mut z = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(zip_error)?;
        for i in 0..z.len() {
            let Ok(e) = z.by_index_raw(i) else { continue };
            let Ok(name) = e.name() else { continue };
            let path = clean_name(&name);
            if path.is_empty() || e.enclosed_name().is_none() {
                continue;
            }
            out.push(ArcEntry { path, size: e.size(), dir: e.is_dir() });
        }
    } else {
        let o = tar()?.arg("-tvf").arg(archive).stdout(Stdio::piped()).stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
        let text = from_acp(&o.stdout);
        for line in text.lines() {
            let Some((mode, size, name)) = parse_tv(line) else { continue };
            let path = clean_name(name);
            if path.is_empty() {
                continue;
            }
            out.push(ArcEntry { path, size, dir: mode.starts_with('d') || name.ends_with('/') });
        }
        if out.is_empty() && !o.status.success() {
            return Err(tar_error(&from_acp(&o.stderr)));
        }
    }
    // Folders that only appear as part of a path.
    let mut known: std::collections::HashSet<String> = out.iter().filter(|e| e.dir).map(|e| e.path.clone()).collect();
    let mut extra = Vec::new();
    for e in &out {
        let mut p = e.path.as_str();
        while let Some(i) = p.rfind('/') {
            p = &p[..i];
            if known.insert(p.to_string()) {
                extra.push(ArcEntry { path: p.to_string(), size: 0, dir: true });
            }
        }
    }
    out.extend(extra);
    Ok(out)
}

/// "-rw-r--r--  0 0      0       1234 Dec 11 18:54 some name" -> (mode, size, name)
fn parse_tv(line: &str) -> Option<(&str, u64, &str)> {
    let mut rest = line;
    let mut fields = Vec::with_capacity(8);
    for _ in 0..8 {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace)?;
        fields.push(&rest[..end]);
        rest = &rest[end..];
    }
    let name = rest.strip_prefix(' ').unwrap_or(rest);
    Some((fields[0], fields[4].parse().ok()?, name))
}

/// tar.exe prints names in the ANSI code page.
fn from_acp(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    if bytes.is_empty() {
        return String::new();
    }
    unsafe {
        let n = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        let mut w = vec![0u16; n.max(0) as usize];
        MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut w));
        String::from_utf16_lossy(&w)
    }
}

fn temp_dir_in(parent: &Path) -> Result<PathBuf, String> {
    let tmp = parent.join(format!(".nx-extract-{}", std::process::id() ^ (crate::util::now_nanos() as u32)));
    std::fs::create_dir(&tmp).map_err(|e| crate::fsmodel::io_message(&e))?;
    crate::shell::set_hidden(&tmp, true);
    Ok(tmp)
}

fn selected(path: &str, items: &[String]) -> bool {
    items.iter().any(|i| path == i || (path.len() > i.len() && path.starts_with(i.as_str()) && path.as_bytes()[i.len()] == b'/'))
}

/// Unzip into `dest` (everything, or only `items` and what is under them).
fn unzip(archive: &Path, dest: &Path, items: Option<&[String]>, job: &Job) -> Result<(), String> {
    let f = std::fs::File::open(archive).map_err(|e| crate::fsmodel::io_message(&e))?;
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(zip_error)?;
    let mut want = Vec::new();
    let mut total = 0u64;
    for i in 0..z.len() {
        let Ok(e) = z.by_index_raw(i) else { continue };
        let Ok(name) = e.name() else { continue };
        if items.is_none_or(|it| selected(&clean_name(&name), it)) {
            total += e.size();
            want.push(i);
        }
    }
    job.bytes_total.store(total, Ordering::Relaxed);
    job.items_total.store(want.len() as u64, Ordering::Relaxed);
    let mut done = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    for (n, i) in want.into_iter().enumerate() {
        job.items_done.store(n as u64, Ordering::Relaxed);
        let mut e = z.by_index(i).map_err(zip_error)?;
        let Some(rel) = e.enclosed_name() else { continue };
        let out = dest.join(&rel);
        if e.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| crate::fsmodel::io_message(&e))?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| crate::fsmodel::io_message(&e))?;
        }
        job.set_current(&rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let mut w = std::fs::File::create(&out).map_err(|e| crate::fsmodel::io_message(&e))?;
        loop {
            if job.cancelled() {
                return Err("Cancelado".into());
            }
            let k = e.read(&mut buf).map_err(|err| {
                if e.encrypted() { "O arquivo é protegido por senha".to_string() } else { format!("Arquivo corrompido: {err}") }
            })?;
            if k == 0 {
                break;
            }
            w.write_all(&buf[..k]).map_err(|e| crate::fsmodel::io_message(&e))?;
            done += k as u64;
            job.bytes_done.store(done, Ordering::Relaxed);
            job.set(done, total.max(1));
        }
        drop(w);
        if let Some(t) = e.last_modified().and_then(dos_to_system) {
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&out) {
                let _ = f.set_modified(t);
            }
        }
    }
    Ok(())
}

fn dos_to_system(t: zip::DateTime) -> Option<std::time::SystemTime> {
    use chrono::TimeZone;
    let dt = chrono::Local
        .with_ymd_and_hms(t.year() as i32, t.month() as u32, t.day() as u32, t.hour() as u32, t.minute() as u32, t.second() as u32)
        .single()?;
    Some(dt.into())
}

/// Extract `items` (paths inside the archive; folders bring their contents)
/// into `dest`, each landing directly there (the part before it, `base`, is
/// dropped). Names that exist get " (2)". Returns what was created.
pub fn extract_items(archive: &Path, items: &[String], dest: &Path, job: &Job) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dest).map_err(|e| crate::fsmodel::io_message(&e))?;
    let tmp = temp_dir_in(dest)?;
    let r = if is_zip(archive) {
        unzip(archive, &tmp, Some(items), job)
    } else {
        let all = list(archive)?;
        let sizes: Vec<u64> = all.iter().filter(|e| !e.dir && selected(&e.path, items)).map(|e| e.size).collect();
        let mut cmd = tar()?;
        cmd.arg("-xvf").arg(archive).arg("-C").arg(&tmp).arg("--").args(items);
        run_verbose(cmd, job, "x ", &sizes, 0)
    };
    if let Err(e) = r {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let mut made = Vec::new();
    let mut err = None;
    for it in items {
        let src = tmp.join(it.replace('/', "\\"));
        if !src.exists() {
            continue;
        }
        let name = it.rsplit('/').next().unwrap_or(it);
        let dst = unique(&dest.join(name));
        match std::fs::rename(&src, &dst) {
            Ok(()) => made.push(dst),
            Err(e) => err = Some(crate::fsmodel::io_message(&e)),
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    job.progress.store(1000, Ordering::Relaxed);
    match (made.is_empty(), err) {
        (true, Some(e)) => Err(e),
        (true, None) => Err("Nada foi extraído".into()),
        _ => Ok(made),
    }
}

/// Extract one entry to a private temp folder (to open it). Returns its path.
pub fn extract_for_open(archive: &Path, item: &str, job: &Job) -> Result<PathBuf, String> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&archive, &mut h);
    std::hash::Hash::hash(&std::fs::metadata(archive).and_then(|m| m.modified()).ok(), &mut h);
    let dir = std::env::temp_dir().join("NeXFiles").join("abrir").join(format!("{:016x}", std::hash::Hasher::finish(&h)));
    let name = item.rsplit('/').next().unwrap_or(item);
    let existing = dir.join(name);
    if existing.is_file() {
        return Ok(existing);
    }
    std::fs::create_dir_all(&dir).map_err(|e| crate::fsmodel::io_message(&e))?;
    extract_items(archive, &[item.to_string()], &dir, job)?.into_iter().next().ok_or_else(|| "Nada foi extraído".into())
}

/// Zip name for a selection: "pasta.zip" for one item, else the folder's name.
pub fn zip_name_for(sources: &[PathBuf]) -> PathBuf {
    let parent = sources.first().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
    let base = if sources.len() == 1 {
        let p = &sources[0];
        if p.is_dir() { crate::util::display_name(p) } else { stem(p) }
    } else {
        let n = crate::util::display_name(&parent);
        if n.is_empty() { "Arquivos".into() } else { n }
    };
    unique(&parent.join(format!("{base}.zip")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems() {
        assert_eq!(stem(Path::new("a/fotos.tar.gz")), "fotos");
        assert_eq!(stem(Path::new("a/Relatório.ZIP")), "Relatório");
        assert_eq!(stem(Path::new("a/.hidden")), ".hidden");
        assert!(is_archive(Path::new("x.TAR.XZ")));
        assert!(!is_archive(Path::new("x.txt")));
    }

    #[test]
    fn round_trip() {
        let base = std::env::temp_dir().join(format!("nx-arc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("Fotos São João");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("ação.txt"), "olá").unwrap();
        std::fs::write(src.join("sub").join("b.bin"), vec![7u8; 100_000]).unwrap();
        // One folder -> extracts as that folder.
        let job = Job::new("t".into());
        let zip = compress(&[src.clone()], &base.join("f.zip"), &job).unwrap();
        let out = base.join("out");
        std::fs::create_dir(&out).unwrap();
        let got = extract(&zip, &out, &Job::new("t".into())).unwrap();
        assert_eq!(got, out.join("Fotos São João"));
        assert_eq!(std::fs::read_to_string(got.join("ação.txt")).unwrap(), "olá");
        assert_eq!(std::fs::read(got.join("sub").join("b.bin")).unwrap().len(), 100_000);
        // Several items -> a folder named after the archive.
        let zip2 = compress(&[src.join("ação.txt"), src.join("sub")], &base.join("dois.zip"), &Job::new("t".into())).unwrap();
        let got2 = extract(&zip2, &out, &Job::new("t".into())).unwrap();
        assert_eq!(got2, out.join("dois"));
        assert!(got2.join("sub").join("b.bin").exists());
        // Again: never overwrites.
        let got3 = extract(&zip2, &out, &Job::new("t".into())).unwrap();
        assert_eq!(got3, out.join("dois (2)"));
        // No temp folders left behind.
        assert!(std::fs::read_dir(&out).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".nx-")));
        // Garbage is rejected cleanly.
        std::fs::write(base.join("ruim.zip"), b"not a zip").unwrap();
        assert!(extract(&base.join("ruim.zip"), &out, &Job::new("t".into())).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn browse_and_pick() {
        let base = std::env::temp_dir().join(format!("nx-arc-pick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("proj");
        std::fs::create_dir_all(src.join("日本語").join("deep")).unwrap();
        std::fs::write(src.join("ação.txt"), "olá").unwrap();
        std::fs::write(src.join("日本語").join("a.txt"), "a").unwrap();
        std::fs::write(src.join("日本語").join("deep").join("b.txt"), "bb").unwrap();
        let zip = compress(&[src.clone()], &base.join("p.zip"), &Job::new("t".into())).unwrap();
        let entries = list(&zip).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(names.contains(&"proj/ação.txt"), "{names:?}");
        assert!(names.contains(&"proj/日本語/deep/b.txt"));
        assert!(entries.iter().any(|e| e.path == "proj/日本語" && e.dir));
        // Pick a folder and a file from inside: both land directly in `out`.
        let out = base.join("out");
        let got = extract_items(&zip, &["proj/日本語".into(), "proj/ação.txt".into()], &out, &Job::new("t".into())).unwrap();
        assert_eq!(got, vec![out.join("日本語"), out.join("ação.txt")]);
        assert_eq!(std::fs::read_to_string(out.join("日本語").join("deep").join("b.txt")).unwrap(), "bb");
        assert!(!out.join("proj").exists());
        let again = extract_items(&zip, &["proj/ação.txt".into()], &out, &Job::new("t".into())).unwrap();
        assert_eq!(again, vec![out.join("ação (2).txt")]);
        let opened = extract_for_open(&zip, "proj/日本語/a.txt", &Job::new("t".into())).unwrap();
        assert_eq!(std::fs::read_to_string(&opened).unwrap(), "a");
        let _ = std::fs::remove_dir_all(opened.parent().unwrap());
        // Other formats through tar.exe (7z written by tar itself).
        let seven = base.join("t.7z");
        let st = std::process::Command::new(tar_exe().unwrap())
            .args(["--format", "7zip", "-cf"]).arg(&seven).arg("-C").arg(&src).arg("ação.txt")
            .status().unwrap();
        assert!(st.success());
        let l7 = list(&seven).unwrap();
        assert_eq!(l7.len(), 1);
        assert_eq!(l7[0].path, "ação.txt");
        assert_eq!(l7[0].size, "olá".len() as u64);
        let out7 = base.join("out7");
        let got7 = extract_items(&seven, &["ação.txt".into()], &out7, &Job::new("t".into())).unwrap();
        assert_eq!(std::fs::read_to_string(&got7[0]).unwrap(), "olá");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn tv_lines() {
        let (m, s, n) = parse_tv("-rw-r--r--  0 0      0       1234 Dec 11 18:54 pasta/nome com espaço.txt").unwrap();
        assert_eq!((m, s, n), ("-rw-r--r--", 1234, "pasta/nome com espaço.txt"));
        let (m, _, n) = parse_tv("drwxr-xr-x  0 0      0          0 dez 11  2019 dir/").unwrap();
        assert!(m.starts_with('d') && n == "dir/");
    }
}

//! Archive extraction and zip creation.
//!
//! Uses the `tar.exe` (bsdtar/libarchive) that ships with Windows 10/11, which
//! reads zip, 7z, rar, tar(.gz/.bz2/.xz/.zst), cab and more, so the app stays
//! small. It runs hidden in the background; progress comes from its verbose
//! output, matched against a listing taken first.

use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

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
    let sizes = list_sizes(archive)?;
    if job.cancel.load(Ordering::Relaxed) {
        return Err("Cancelado".into());
    }
    let tmp = parent.join(format!(".nx-extract-{}", std::process::id() ^ (crate::util::now_nanos() as u32)));
    std::fs::create_dir(&tmp).map_err(|e| crate::fsmodel::io_message(&e))?;
    crate::shell::set_hidden(&tmp, true);
    let mut cmd = tar()?;
    cmd.arg("-xvf").arg(archive).arg("-C").arg(&tmp);
    if let Err(e) = run_verbose(cmd, job, "x ", &sizes, 0) {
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

/// Number of files under `paths` (for progress while compressing).
fn count_files(paths: &[PathBuf], cancel: &AtomicBool) -> u64 {
    let mut n = 0;
    let mut stack: Vec<PathBuf> = paths.to_vec();
    while let Some(p) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        n += 1;
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|e| e.path()));
            }
        }
    }
    n
}

/// Compress `sources` (siblings) into the zip `dest`. Returns `dest`.
pub fn compress(sources: &[PathBuf], dest: &Path, job: &Job) -> Result<PathBuf, String> {
    let parent = sources.first().and_then(|p| p.parent()).ok_or("Nada para compactar")?;
    let names: Vec<_> = sources.iter().filter_map(|p| p.file_name().map(|n| n.to_owned())).collect();
    let len: usize = names.iter().map(|n| n.len() + 3).sum();
    if len > 30_000 {
        return Err("Seleção grande demais: compacte a pasta que contém os itens".into());
    }
    let n = count_files(sources, &job.cancel);
    let part = dest.with_extension("zip.nxpart");
    let mut cmd = tar()?;
    cmd.args(["--format", "zip", "--options", "zip:hdrcharset=UTF-8", "-cvf"]).arg(&part).arg("-C").arg(parent).args(&names);
    match run_verbose(cmd, job, "a ", &[], n) {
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
}

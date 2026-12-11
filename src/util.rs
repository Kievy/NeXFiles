//! Small formatting and path helpers.

use std::path::{Component, Path, PathBuf, Prefix};
use std::time::SystemTime;

/// Human size using binary units (like Explorer), pt-BR decimal comma.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return if bytes == 1 { "1 byte".into() } else { format!("{bytes} bytes") };
    }
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    let s = if v >= 100.0 { format!("{v:.0}") } else if v >= 10.0 { format!("{v:.1}") } else { format!("{v:.2}") };
    format!("{} {}", s.replace('.', ","), UNITS[i])
}

/// 1234567 -> "1.234.567" (pt-BR grouping).
pub fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

pub fn format_count(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// "Hoje, 10:55", "Ontem, 18:02" or "19/11/2026 10:55".
pub fn format_date(t: SystemTime) -> String {
    use chrono::{DateTime, Local};
    let dt: DateTime<Local> = t.into();
    let today = Local::now().date_naive();
    let d = dt.date_naive();
    if d == today {
        format!("Hoje, {}", dt.format("%H:%M"))
    } else if today.pred_opt() == Some(d) {
        format!("Ontem, {}", dt.format("%H:%M"))
    } else {
        dt.format("%d/%m/%Y %H:%M").to_string()
    }
}

pub fn format_date_long(t: SystemTime) -> String {
    use chrono::{DateTime, Local};
    let dt: DateTime<Local> = t.into();
    dt.format("%d/%m/%Y às %H:%M").to_string()
}

/// Display name for a path: the file name, or "C:" for drive roots.
pub fn display_name(path: &Path) -> String {
    match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => drive_label(path).unwrap_or_else(|| path.to_string_lossy().into_owned()),
    }
}

/// "C:" for "C:\" and similar roots.
pub fn drive_label(path: &Path) -> Option<String> {
    match path.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(format!("{}:", d as char)),
            _ => Some(p.as_os_str().to_string_lossy().into_owned()),
        },
        _ => None,
    }
}

/// All ancestors from the root to `path` inclusive: [C:\, C:\Users, C:\Users\me].
pub fn ancestry(path: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = path.ancestors().map(Path::to_path_buf).collect();
    v.reverse();
    v
}

pub fn is_ancestor_or_self(ancestor: &Path, path: &Path) -> bool {
    path.starts_with(ancestor)
}

/// Pick a name like "Nova pasta", "Nova pasta (2)" that doesn't exist in `dir`.
pub fn unique_name(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let make = |n: usize| {
        let stem = if n == 1 { base.to_string() } else { format!("{base} ({n})") };
        if ext.is_empty() { dir.join(stem) } else { dir.join(format!("{stem}.{ext}")) }
    };
    (1..).map(make).find(|p| !p.exists()).unwrap()
}

/// Round to the 8-pt grid.
pub fn snap8(v: f32) -> f32 {
    (v / 8.0).round() * 8.0
}

/// Nanoseconds since the Unix epoch (cheap unique-ish suffixes).
pub fn now_nanos() -> u128 {
    SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

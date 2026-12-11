//! In-memory file-name index for instant search.
//!
//! A background crawl (several threads) walks the configured roots and
//! builds a compact snapshot: every node stores offsets into two string
//! arenas (original and lowercase name), its parent and, because nodes are
//! laid out in depth-first order, the end of its subtree. Searching inside
//! any indexed folder is then a linear scan over a contiguous range, which
//! handles millions of names in milliseconds.
//!
//! The snapshot is cached in `%LOCALAPPDATA%\NeXFiles\index.bin`, so search
//! is instant right after start-up; a fresh crawl replaces it in the
//! background when it is older than `MAX_AGE`.

use eframe::egui;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NONE: u32 = u32::MAX;
const MAX_AGE: Duration = Duration::from_secs(30 * 60);
const MAGIC: &[u8; 8] = b"NXIDX02\0";

#[derive(Clone, Copy)]
struct Node {
    name: u32,
    name_len: u32,
    lower: u32,
    lower_len: u32,
    parent: u32,
    /// One past the last node of this subtree (== own index + 1 for files).
    end: u32,
    is_dir: bool,
}

pub struct Snapshot {
    roots: Vec<(PathBuf, u32)>,
    names: String,
    lower: String,
    nodes: Vec<Node>,
    pub built: SystemTime,
}

impl Snapshot {
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    fn name(&self, i: u32) -> &str {
        let n = &self.nodes[i as usize];
        &self.names[n.name as usize..(n.name + n.name_len) as usize]
    }

    fn lower_name(&self, i: u32) -> &str {
        let n = &self.nodes[i as usize];
        &self.lower[n.lower as usize..(n.lower + n.lower_len) as usize]
    }

    fn path(&self, mut i: u32) -> PathBuf {
        let mut parts = Vec::new();
        while i != NONE {
            parts.push(self.name(i));
            i = self.nodes[i as usize].parent;
        }
        let mut p = PathBuf::from(parts.pop().unwrap_or(""));
        for part in parts.into_iter().rev() {
            p.push(part);
        }
        p
    }

    /// Node of `dir` if it lies inside an indexed root.
    fn find(&self, dir: &Path) -> Option<u32> {
        let want = lower_path(dir);
        for (root, idx) in &self.roots {
            let r = lower_path(root);
            let Some(rest) = strip_prefix_ci(&want, &r) else { continue };
            let mut cur = *idx;
            for comp in Path::new(rest).components() {
                let Component::Normal(c) = comp else { continue };
                let c = c.to_string_lossy();
                cur = self.child(cur, &c)?;
            }
            return Some(cur);
        }
        None
    }

    fn child(&self, dir: u32, lower_name: &str) -> Option<u32> {
        let end = self.nodes[dir as usize].end;
        let mut i = dir + 1;
        while i < end {
            if self.lower_name(i) == lower_name {
                return Some(i);
            }
            i = self.nodes[i as usize].end;
        }
        None
    }

    /// Paths under `dir` whose name contains every term (lowercase).
    fn query(&self, dir: u32, terms: &[String], limit: usize) -> Vec<PathBuf> {
        let end = self.nodes[dir as usize].end;
        let mut out = Vec::new();
        for i in dir + 1..end {
            let name = self.lower_name(i);
            if terms.iter().all(|t| name.contains(t.as_str())) {
                out.push(self.path(i));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }
}

fn lower_path(p: &Path) -> String {
    let mut s = p.to_string_lossy().to_lowercase().replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

fn strip_prefix_ci<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    if path == root {
        return Some("");
    }
    let rest = path.strip_prefix(root)?;
    if root.ends_with('\\') {
        Some(rest)
    } else {
        rest.strip_prefix('\\')
    }
}

#[derive(Clone, Default)]
pub struct Status {
    pub building: bool,
    pub scanned: usize,
    pub count: usize,
    pub built: Option<SystemTime>,
}

struct Shared {
    snap: RwLock<Option<Arc<Snapshot>>>,
    building: AtomicBool,
    scanned: AtomicUsize,
    cancel: AtomicBool,
    loaded: AtomicBool,
}

pub struct Index {
    shared: Arc<Shared>,
    ctx: egui::Context,
    roots: Vec<PathBuf>,
    enabled: bool,
    last_check: std::time::Instant,
}

impl Index {
    pub fn new(ctx: egui::Context) -> Self {
        let shared = Arc::new(Shared {
            snap: RwLock::new(None),
            building: AtomicBool::new(false),
            scanned: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
        });
        let s2 = shared.clone();
        let c2 = ctx.clone();
        std::thread::Builder::new()
            .name("index-load".into())
            .spawn(move || {
                if let Some(snap) = load() {
                    *s2.snap.write().unwrap() = Some(Arc::new(snap));
                }
                s2.loaded.store(true, Ordering::Release);
                c2.request_repaint();
            })
            .ok();
        Self { shared, ctx, roots: Vec::new(), enabled: false, last_check: std::time::Instant::now() - Duration::from_secs(3600) }
    }

    /// Called every frame; (re)builds when roots change or the index is stale.
    pub fn configure(&mut self, enabled: bool, roots: Vec<PathBuf>) {
        let changed = enabled != self.enabled || roots != self.roots;
        self.enabled = enabled;
        if changed {
            self.roots = roots;
        }
        if !enabled || !self.shared.loaded.load(Ordering::Acquire) {
            return;
        }
        if !changed && self.last_check.elapsed() < Duration::from_secs(60) {
            return;
        }
        self.last_check = std::time::Instant::now();
        let needs = match self.snapshot() {
            None => true,
            Some(s) => {
                let same_roots = s.roots.iter().map(|r| &r.0).eq(self.roots.iter());
                !same_roots || s.built.elapsed().map(|a| a > MAX_AGE).unwrap_or(true)
            }
        };
        if needs {
            self.rebuild();
        }
    }

    pub fn rebuild(&mut self) {
        if !self.enabled || self.roots.is_empty() {
            return;
        }
        if self.shared.building.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shared.cancel.store(false, Ordering::Relaxed);
        self.shared.scanned.store(0, Ordering::Relaxed);
        let (shared, ctx, roots) = (self.shared.clone(), self.ctx.clone(), self.roots.clone());
        std::thread::Builder::new()
            .name("index-build".into())
            .spawn(move || {
                let snap = build(&roots, &shared);
                if let Some(snap) = snap {
                    save(&snap);
                    *shared.snap.write().unwrap() = Some(Arc::new(snap));
                }
                shared.building.store(false, Ordering::Release);
                ctx.request_repaint();
            })
            .ok();
    }

    pub fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.shared.snap.read().unwrap().clone()
    }

    pub fn status(&self) -> Status {
        let snap = self.snapshot();
        Status {
            building: self.shared.building.load(Ordering::Relaxed),
            scanned: self.shared.scanned.load(Ordering::Relaxed),
            count: snap.as_ref().map(|s| s.len()).unwrap_or(0),
            built: snap.as_ref().map(|s| s.built),
        }
    }

    /// A cheap handle the search thread can query after this frame.
    pub fn handle(&self) -> IndexHandle {
        IndexHandle { snap: if self.enabled { self.snapshot() } else { None } }
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}

/// Snapshot handle for background searches.
pub struct IndexHandle {
    snap: Option<Arc<Snapshot>>,
}

impl IndexHandle {
    pub fn query(&self, dir: &Path, query: &str, limit: usize) -> Option<Vec<PathBuf>> {
        let snap = self.snap.as_ref()?;
        let node = snap.find(dir)?;
        let terms: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
        Some(snap.query(node, &terms, limit))
    }
}

// ---------------------------------------------------------------------------
// Crawl

struct Raw {
    name: String,
    /// Directory id to recurse into (dirs only, NONE for unreadable/links).
    child: u32,
    is_dir: bool,
}

struct Work {
    queue: Mutex<(Vec<(u32, PathBuf)>, usize)>,
    cv: Condvar,
    next_id: AtomicU32,
}

fn build(roots: &[PathBuf], shared: &Shared) -> Option<Snapshot> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
    let work = Work { queue: Mutex::new((Vec::new(), 0)), cv: Condvar::new(), next_id: AtomicU32::new(0) };
    let mut root_ids = Vec::new();
    {
        let mut q = work.queue.lock().unwrap();
        for r in roots {
            if r.is_dir() {
                let id = work.next_id.fetch_add(1, Ordering::Relaxed);
                root_ids.push((r.clone(), id));
                q.0.push((id, r.clone()));
            }
        }
    }
    if root_ids.is_empty() {
        return None;
    }
    let results: Vec<Vec<(u32, Vec<Raw>)>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads).map(|_| s.spawn(|| crawl_worker(&work, shared))).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    if shared.cancel.load(Ordering::Relaxed) {
        return None;
    }
    let n_dirs = work.next_id.load(Ordering::Relaxed) as usize;
    let mut lists: Vec<Vec<Raw>> = (0..n_dirs).map(|_| Vec::new()).collect();
    for part in results {
        for (id, list) in part {
            lists[id as usize] = list;
        }
    }

    // Depth-first assembly.
    let total: usize = lists.iter().map(|l| l.len()).sum::<usize>() + root_ids.len();
    let mut snap = Snapshot {
        roots: Vec::new(),
        names: String::with_capacity(total * 16),
        lower: String::with_capacity(total * 16),
        nodes: Vec::with_capacity(total),
        built: SystemTime::now(),
    };
    for (root, id) in root_ids {
        let label = root.to_string_lossy().to_string();
        let ri = push_node(&mut snap, &label, NONE, true);
        snap.roots.push((root, ri));
        let mut stack: Vec<(u32, u32, usize)> = vec![(id, ri, 0)];
        while let Some(&mut (dir, node, ref mut pos)) = stack.last_mut() {
            let list = &lists[dir as usize];
            if *pos >= list.len() {
                snap.nodes[node as usize].end = snap.nodes.len() as u32;
                stack.pop();
                continue;
            }
            let c = &list[*pos];
            *pos += 1;
            let idx = push_node(&mut snap, &c.name, node, c.is_dir);
            if c.is_dir && c.child != NONE {
                stack.push((c.child, idx, 0));
            }
        }
    }
    Some(snap)
}

fn push_node(s: &mut Snapshot, name: &str, parent: u32, is_dir: bool) -> u32 {
    let idx = s.nodes.len() as u32;
    let lower = name.to_lowercase();
    let n = Node {
        name: s.names.len() as u32,
        name_len: name.len() as u32,
        lower: s.lower.len() as u32,
        lower_len: lower.len() as u32,
        parent,
        end: idx + 1,
        is_dir,
    };
    s.names.push_str(name);
    s.lower.push_str(&lower);
    s.nodes.push(n);
    idx
}

fn crawl_worker(work: &Work, shared: &Shared) -> Vec<(u32, Vec<Raw>)> {
    let mut out = Vec::new();
    loop {
        let job = {
            let mut q = work.queue.lock().unwrap();
            loop {
                if shared.cancel.load(Ordering::Relaxed) {
                    q.0.clear();
                }
                if let Some(j) = q.0.pop() {
                    q.1 += 1;
                    break Some(j);
                }
                if q.1 == 0 {
                    break None;
                }
                q = work.cv.wait(q).unwrap();
            }
        };
        let Some((id, dir)) = job else {
            work.cv.notify_all();
            return out;
        };
        let mut list = Vec::new();
        let mut subdirs = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for de in rd.flatten() {
                let name = de.file_name().to_string_lossy().to_string();
                let (is_dir, is_link) = match de.file_type() {
                    Ok(t) => (t.is_dir() || (t.is_symlink() && de.metadata().map(|m| m.file_attributes() & 0x10 != 0).unwrap_or(false)), t.is_symlink()),
                    Err(_) => (false, false),
                };
                let mut child = NONE;
                if is_dir && !is_link && !skip_dir(&name) {
                    child = work.next_id.fetch_add(1, Ordering::Relaxed);
                    subdirs.push((child, de.path()));
                }
                list.push(Raw { name, child, is_dir });
            }
        }
        shared.scanned.fetch_add(list.len(), Ordering::Relaxed);
        out.push((id, list));
        let mut q = work.queue.lock().unwrap();
        q.0.extend(subdirs);
        q.1 -= 1;
        drop(q);
        work.cv.notify_all();
    }
}

fn skip_dir(name: &str) -> bool {
    name.eq_ignore_ascii_case("$Recycle.Bin") || name.eq_ignore_ascii_case("System Volume Information")
}

// ---------------------------------------------------------------------------
// Cache file

fn cache_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("NeXFiles").join("index.bin"))
}

fn save(s: &Snapshot) {
    let Some(path) = cache_path() else { return };
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let mut b: Vec<u8> = Vec::with_capacity(s.names.len() + s.lower.len() + s.nodes.len() * 25 + 64);
    b.extend_from_slice(MAGIC);
    let secs = s.built.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    b.extend_from_slice(&secs.to_le_bytes());
    b.extend_from_slice(&(s.roots.len() as u32).to_le_bytes());
    for (r, i) in &s.roots {
        let rs = r.to_string_lossy();
        b.extend_from_slice(&(rs.len() as u32).to_le_bytes());
        b.extend_from_slice(rs.as_bytes());
        b.extend_from_slice(&i.to_le_bytes());
    }
    for arena in [&s.names, &s.lower] {
        b.extend_from_slice(&(arena.len() as u64).to_le_bytes());
        b.extend_from_slice(arena.as_bytes());
    }
    b.extend_from_slice(&(s.nodes.len() as u32).to_le_bytes());
    for n in &s.nodes {
        for v in [n.name, n.name_len, n.lower, n.lower_len, n.parent, n.end] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.push(n.is_dir as u8);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, &b).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn load() -> Option<Snapshot> {
    let b = std::fs::read(cache_path()?).ok()?;
    let mut r = Reader { b: &b, at: 0 };
    if r.take(8)? != MAGIC {
        return None;
    }
    let built = UNIX_EPOCH + Duration::from_secs(r.u64()?);
    let nroots = r.u32()? as usize;
    let mut roots = Vec::with_capacity(nroots);
    for _ in 0..nroots {
        let len = r.u32()? as usize;
        let s = std::str::from_utf8(r.take(len)?).ok()?.to_string();
        roots.push((PathBuf::from(s), r.u32()?));
    }
    let names = r.string()?;
    let lower = r.string()?;
    let n = r.u32()? as usize;
    let mut nodes = Vec::with_capacity(n);
    for _ in 0..n {
        let node = Node { name: r.u32()?, name_len: r.u32()?, lower: r.u32()?, lower_len: r.u32()?, parent: r.u32()?, end: r.u32()?, is_dir: r.take(1)?[0] != 0 };
        // Bounds + char-boundary checks so a corrupt file can't panic later.
        let ok = (node.name + node.name_len) as usize <= names.len()
            && (node.lower + node.lower_len) as usize <= lower.len()
            && names.is_char_boundary(node.name as usize)
            && names.is_char_boundary((node.name + node.name_len) as usize)
            && lower.is_char_boundary(node.lower as usize)
            && lower.is_char_boundary((node.lower + node.lower_len) as usize)
            && (node.end as usize) <= n
            && (node.parent == NONE || (node.parent as usize) < n);
        if !ok {
            return None;
        }
        nodes.push(node);
    }
    if roots.iter().any(|r| r.1 as usize >= n) {
        return None;
    }
    Some(Snapshot { roots, names, lower, nodes, built })
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn string(&mut self) -> Option<String> {
        let len = usize::try_from(self.u64()?).ok()?;
        String::from_utf8(self.take(len)?.to_vec()).ok()
    }
}

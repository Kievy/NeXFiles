//! Application state, navigation, actions and the per-frame layout.

use crate::fsmodel::{DirState, Entry, Lister, OrderKey};
use crate::icons::{self, Icon};
use crate::preview::Preview;
use crate::settings::{Backdrop, Settings, SortKey, ViewMode};
use crate::shell::{self, Drive, FileOp, Hwnd, KnownFolders};
use crate::theme::{self, Palette, Type, sp};
use crate::thumbs::Thumbs;
use crate::widgets::{self, WinButton, cr};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Id, Key, Modifiers, Pos2, Rect, ResizeDirection, Sense, Stroke, StrokeKind, Ui,
    ViewportCommand, pos2, vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Debug)]
pub enum Location {
    Dir(PathBuf),
    Overview,
    Recents,
    RecycleBin,
    Search { root: PathBuf, query: String },
}

impl Location {
    pub fn title(&self) -> String {
        match self {
            Location::Dir(p) => crate::util::display_name(p),
            Location::Overview => "Visão geral".into(),
            Location::Recents => "Recentes".into(),
            Location::RecycleBin => "Lixeira".into(),
            Location::Search { query, .. } => format!("Busca: “{query}”"),
        }
    }
}

#[derive(Default, Clone)]
pub struct Selection {
    set: HashSet<PathBuf>,
    // A weak reference identifies the listing without keeping its entries alive.
    stats: Option<(std::sync::Weak<Vec<Entry>>, Option<usize>, u64)>,
    pub anchor: Option<PathBuf>,
    pub cursor: Option<PathBuf>,
}

impl Selection {
    pub fn clear(&mut self) {
        self.stats = None;
        if self.set.capacity() > 4096 {
            self.set = HashSet::new();
        } else {
            self.set.clear();
        }
        self.anchor = None;
        self.cursor = None;
    }
    pub fn only(&mut self, p: &Path) {
        self.clear();
        self.set.insert(p.to_path_buf());
        self.anchor = Some(p.to_path_buf());
        self.cursor = Some(p.to_path_buf());
    }
    pub fn toggle(&mut self, p: &Path) {
        self.stats = None;
        if !self.set.remove(p) {
            self.set.insert(p.to_path_buf());
        }
        self.anchor = Some(p.to_path_buf());
        self.cursor = Some(p.to_path_buf());
    }
    pub fn paths(&self) -> &HashSet<PathBuf> {
        &self.set
    }
    pub fn replace(&mut self, paths: HashSet<PathBuf>) {
        self.stats = None;
        self.set = paths;
    }
    fn summary(&mut self, entries: &Arc<Vec<Entry>>) -> (Option<usize>, u64) {
        if let Some((source, index, size)) = &self.stats {
            if source.as_ptr() == Arc::as_ptr(entries) {
                return (*index, *size);
            }
        }
        let (index, size) = if let Some(path) = self.single() {
            let index = entries.iter().position(|e| &e.path == path);
            (index, index.map_or(0, |i| entries[i].size))
        } else if self.set.is_empty() {
            (None, 0)
        } else {
            (None, entries.iter().filter(|e| self.contains(&e.path)).map(|e| e.size).sum())
        };
        self.stats = Some((Arc::downgrade(entries), index, size));
        (index, size)
    }
    pub fn selected_entry<'a>(&mut self, entries: &'a Arc<Vec<Entry>>) -> Option<&'a Entry> {
        if self.set.len() != 1 { return None; }
        self.summary(entries).0.map(|i| &entries[i])
    }
    pub fn selected_bytes(&mut self, entries: &Arc<Vec<Entry>>) -> u64 {
        self.summary(entries).1
    }
    pub fn contains(&self, p: &Path) -> bool {
        self.set.contains(p)
    }
    pub fn single(&self) -> Option<&PathBuf> {
        if self.set.len() == 1 { self.set.iter().next() } else { None }
    }
}

#[test]
fn selection_summary_tracks_changes_without_keeping_listings_alive() {
    let mut a = Entry::from_path(Path::new("Cargo.toml")).unwrap();
    let mut b = Entry::from_path(Path::new("README.md")).unwrap();
    a.size = 10;
    b.size = 20;
    let entries = Arc::new(vec![a.clone(), b.clone()]);
    let mut sel = Selection::default();
    sel.only(&b.path);
    assert_eq!(sel.selected_bytes(&entries), 20);
    assert_eq!(sel.selected_entry(&entries).unwrap().path, b.path);
    sel.toggle(&a.path);
    assert_eq!(sel.selected_bytes(&entries), 30);
    sel.replace([a.path.clone()].into_iter().collect());
    assert_eq!(sel.selected_bytes(&entries), 10);
    let old = Arc::downgrade(&entries);
    drop(entries);
    assert!(old.upgrade().is_none());
    a.size = 42;
    let refreshed = Arc::new(vec![b, a]);
    assert_eq!(sel.selected_bytes(&refreshed), 42);
    sel.clear();
    assert_eq!(sel.selected_bytes(&refreshed), 0);
}

pub struct Rename {
    pub path: PathBuf,
    pub text: String,
    pub focus: bool,
}

pub enum Pending {
    Delete(Vec<PathBuf>, bool),
    EmptyRecycleBin,
    ClearRecents,
    PurgeRecycle(Vec<crate::recycle::Item>),
    CleanTemp(Vec<PathBuf>),
}

pub struct Confirm {
    pub title: String,
    pub body: String,
    pub ok: String,
    pub danger: bool,
    pub action: Pending,
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

pub struct OpDone {
    pub refresh: Vec<PathBuf>,
    pub error: Option<String>,
    pub select: Vec<PathBuf>,
}

pub struct SearchJob {
    pub root: PathBuf,
    pub query: String,
    pub results: DirState,
    pub found: Vec<Entry>,
    pub done: bool,
    pub cancel: Arc<AtomicBool>,
    pub rx: Receiver<Vec<Entry>>,
    /// Set by the worker when the results came from the index.
    pub indexed: Arc<AtomicBool>,
}

impl SearchJob {
    /// Drain finished batches into `results`.
    fn pump(&mut self) {
        let mut got = false;
        loop {
            match self.rx.try_recv() {
                Ok(batch) => {
                    self.found.extend(batch);
                    got = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.done = true;
                    got = true;
                    break;
                }
            }
        }
        if got {
            self.results.set(Path::new(""), Ok(self.found.clone()));
            self.results.loading = !self.done;
        }
    }
}

#[derive(Clone)]
pub enum Action {
    Navigate(Location),
    /// Columns view: make `dir` the active folder and select `item` in it.
    Focus { dir: PathBuf, item: Option<PathBuf> },
    OpenEntry(PathBuf, bool),
    OpenWith(PathBuf),
    Convert(crate::convert::Conversion),
    Properties(PathBuf),
    ShowInExplorer(PathBuf),
    Terminal(PathBuf),
    Copy,
    Cut,
    Paste(PathBuf),
    Delete(bool),
    StartRename(PathBuf),
    CopyPath,
    NewFolder(PathBuf),
    NewFile(PathBuf),
    AddFavorite(PathBuf),
    RemoveFavorite(PathBuf),
    /// Choose the icon of a pinned folder.
    PinIcon(PathBuf),
    MovePin { from: usize, to: usize },
    OpenLan,
    OpenDisks,
    /// Sidebar drive menu.
    RenameDrive(char),
    FormatDrive(char),
    EjectDrive(char),
    Toast(String),
    /// Share the selection on the local network and open the transfer panel.
    LanShareSelection,
    Back,
    Forward,
    Up,
    Refresh,
    SetView(ViewMode),
    Sort(SortKey),
    OpenSettings,
    OpenRecycleBin,
    AskEmptyRecycleBin,
    AskCleanTemp,
    AskClearRecents,
    /// Extract an archive into `dest` (None: next to it).
    Extract { archive: PathBuf, dest: Option<PathBuf> },
    /// Ask for a folder, then extract there.
    ExtractTo(PathBuf),
    /// Pick a folder and extract these entries of the archive there.
    ExtractItems { archive: PathBuf, items: Vec<String> },
    /// Extract one entry to a temp folder and open it.
    OpenArchiveItem { archive: PathBuf, item: String },
    /// Zip the selection.
    Compress,
    /// Recycle Bin: restore the selection (or everything).
    Restore { all: bool },
    /// Recycle Bin: delete the selection for good (asks first).
    AskPurge,
    /// Drop the selection from the recent items list.
    RemoveFromRecents,
    DropMove { sources: Vec<PathBuf>, dest: PathBuf, copy: bool },
    ExternalDrop(Vec<PathBuf>, bool),
    NewTab(Location),
    CloseTab(usize),
    SwitchTab(usize),
    ReopenClosedTab,
    MoveTab { from: usize, to: usize },
    ToggleSplit,
    /// Copy (false) or move (true) the selection to the other pane's folder.
    ToOtherPane(bool),
    Reindex,
}

#[derive(Default)]
pub struct DragState {
    pub paths: Vec<PathBuf>,
    pub active: bool,
    pub target: Option<PathBuf>,
    /// Pointer is over the sidebar's "Fixados" drop zone.
    pub pin: bool,
}

pub struct App {
    pub win_e: Option<crate::win_e::Binding>,
    win_e_check: std::time::Instant,
    win_e_enabled: bool,
    pub settings: Settings,
    saved: Settings,
    dirty_since: Option<Instant>,
    pub pal: Palette,
    pub ty: Type,
    style_key: Option<(Palette, u32)>,
    fonts_key: Option<(crate::settings::FontChoice, crate::settings::FontChoice)>,
    backdrop_key: Option<(Backdrop, bool)>,
    pub hwnd: Hwnd,

    /// The focused pane (of the active tab). Other panes live in `tabs`.
    pub p: Pane,
    /// All tabs. For the active tab, `panes[active]` holds a stale value:
    /// the real state of the focused pane is `p` (swapped in and out).
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    closed_tabs: Vec<Location>,
    /// True while drawing a pane that doesn't have keyboard focus.
    pub drawing_inactive: bool,
    pub index: crate::index::Index,

    pub dirs: HashMap<PathBuf, DirState>,
    lister: Lister,
    pub visible_dirs: Vec<PathBuf>,
    last_poll: Instant,

    pub thumbs: Thumbs,
    pub preview: Preview,
    pub actions: Vec<Action>,
    pub drag: DragState,

    pub search_id: Id,

    pub places: KnownFolders,
    pub drives: Arc<Mutex<Vec<Drive>>>,
    /// Recycle Bin (bytes, items), refreshed with the drives.
    pub recycle: Arc<Mutex<(u64, u64)>>,
    drives_at: Instant,
    pub recents: Option<DirState>,
    recents_rx: Option<Receiver<Vec<Entry>>>,

    ops_tx: Sender<OpDone>,
    ops_rx: Receiver<OpDone>,
    pub ops_running: usize,
    pub toasts: Vec<Toast>,
    pub confirm: Option<Confirm>,

    pub settings_open: bool,
    pub settings_tab: usize,
    pub font_catalog: Option<Arc<Vec<crate::fonts::FamilyEntry>>>,
    font_rx: Option<Receiver<Vec<crate::fonts::FamilyEntry>>>,

    pub overview: crate::overview::Overview,

    typeahead: (String, Instant),
    paste_was_down: bool,
    pub content_rect: Rect,
    /// Pinned rows of the last frame (for drag-reordering).
    pub pin_rows: Vec<Rect>,
    /// Local network transfer.
    pub lan: crate::lan::Lan,
    pub lan_open: bool,
    pub lan_url: usize,
    /// Partition manager.
    pub disk_open: bool,
    pub disk_ui: crate::disk_ui::DiskUi,
    /// Drive being renamed: (letter, new name, longest name its file system takes).
    pub drive_rename: Option<(char, String, usize)>,
    /// Rename/eject results from background threads: (message, error).
    drive_msgs: Arc<Mutex<Vec<(String, bool)>>>,
    /// Drives being ejected (their rows show it).
    pub ejecting: Arc<Mutex<Vec<char>>>,
    /// Last LAN request we flashed the taskbar for.
    pub lan_attention: u64,
    /// Set by an OLE drag-out: release the pointer in egui next frame.
    pub release_pointer: bool,
    last_pointer: Pos2,
    /// The window was minimized last frame (memory was trimmed).
    minimized: bool,
    /// Our Properties window.
    pub props: Option<crate::props::Props>,
    /// Recycle Bin listing ($R paths) and what each item was.
    pub recycle_list: Option<DirState>,
    pub recycle_items: HashMap<PathBuf, crate::recycle::Item>,
    recycle_rx: Option<Receiver<Vec<crate::recycle::Item>>>,
    /// Item count the listing was loaded at (reloads when it changes).
    recycle_seen: u64,
    /// Running archive jobs (progress cards).
    pub jobs: Vec<Arc<crate::archive::Job>>,
    /// Folder chosen in the picker for "Extrair para…".
    pub folder_pick: Option<crate::picker::FolderPick>,
    /// Zoom factor last set on the context.
    applied_zoom: f32,
    /// Pinned folder whose icon is being chosen.
    pub icon_pick: Option<PathBuf>,
    pub updater: crate::update::Updater,
}

/// Navigation state of one file pane (a tab holds one or two).
pub struct Pane {
    pub loc: Location,
    pub history: Vec<Location>,
    pub hist_idx: usize,
    pub col_root: PathBuf,
    pub sel: Selection,
    pub rename: Option<Rename>,
    pub search_text: String,
    pub search: Option<SearchJob>,
    pub path_edit: Option<String>,
    pub scroll_to_cursor: bool,
    pub grid_cols: usize,
    /// Rubber-band selection in progress.
    pub marquee: Option<crate::views::Marquee>,
    /// Stable id salt so two panes showing the same folder don't collide.
    pub uid: u64,
}

impl Pane {
    pub fn new(loc: Location) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let col_root = match &loc {
            Location::Dir(p) => p.clone(),
            _ => PathBuf::new(),
        };
        Pane {
            history: vec![loc.clone()],
            loc,
            hist_idx: 0,
            col_root,
            sel: Selection::default(),
            rename: None,
            search_text: String::new(),
            search: None,
            path_edit: None,
            scroll_to_cursor: false,
            marquee: None,
            grid_cols: 1,
            uid: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub fn current_dir(&self) -> Option<PathBuf> {
        match &self.loc {
            Location::Dir(p) => Some(p.clone()),
            Location::Search { root, .. } => Some(root.clone()),
            _ => None,
        }
    }
}

/// A tab: one pane, or two side by side (dual pane).
pub struct Tab {
    pub panes: Vec<Pane>,
    /// Index of the focused pane.
    pub active: usize,
    /// Stable id for the tab strip (survives reordering).
    pub uid: u64,
}

impl Tab {
    pub fn new(panes: Vec<Pane>, active: usize) -> Self {
        let uid = panes.first().map(|p| p.uid).unwrap_or(0);
        Tab { panes, active, uid }
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, mut settings: Settings) -> Self {
        let ctx = cc.egui_ctx.clone();
        if settings.ui_font.regular.is_none() {
            settings.ui_font = crate::fonts::default_ui_font();
        }
        if settings.mono_font.regular.is_none() {
            settings.mono_font = crate::fonts::default_mono_font();
        }
        crate::fonts::apply(&ctx, &settings.ui_font, &settings.mono_font);
        let pal = Palette::from_settings(&settings);
        theme::apply_style(&ctx, &pal, &settings);

        let places = KnownFolders::load();
        let arg = std::env::args_os().nth(1);
        let start = if arg.as_deref() == Some(std::ffi::OsStr::new("--nx-folder")) {
            std::env::args_os().nth(2)
        } else { arg };
        let start = start.map(PathBuf::from).filter(|p| p.is_dir()).unwrap_or_else(|| places.home.clone());
        let (ops_tx, ops_rx) = channel();
        let drives = Arc::new(Mutex::new(shell::drives()));

        let mut app = App {
            ty: Type { base: settings.font_size },
            saved: settings.clone(),
            settings,
            dirty_since: None,
            pal,
            style_key: None,
            fonts_key: None,
            backdrop_key: None,
            hwnd: Hwnd::default(),
            p: Pane::new(Location::Dir(start.clone())),
            tabs: Vec::new(),
            active_tab: 0,
            closed_tabs: Vec::new(),
            drawing_inactive: false,
            index: crate::index::Index::new(ctx.clone()),
            dirs: HashMap::new(),
            lister: Lister::new(ctx.clone()),
            visible_dirs: Vec::new(),
            last_poll: Instant::now(),
            thumbs: Thumbs::new(ctx.clone()),
            preview: Preview::new(ctx.clone()),
            actions: Vec::new(),
            drag: DragState::default(),
            search_id: Id::unique("sidebar-search"),
            places,
            drives,
            recycle: Arc::new(Mutex::new(shell::recycle_bin_info())),
            drives_at: Instant::now(),
            recents: None,
            recents_rx: None,
            win_e: None,
            win_e_check: std::time::Instant::now(),
            win_e_enabled: false,
            ops_tx,
            ops_rx,
            ops_running: 0,
            toasts: Vec::new(),
            confirm: None,
            settings_open: false,
            settings_tab: 0,
            font_catalog: None,
            font_rx: None,
            overview: crate::overview::Overview::default(),
            typeahead: (String::new(), Instant::now()),
            paste_was_down: false,
            content_rect: Rect::NOTHING,
            pin_rows: Vec::new(),
            lan: crate::lan::Lan::new(ctx.clone()),
            lan_open: false,
            lan_url: 0,
            disk_open: false,
            disk_ui: Default::default(),
            drive_rename: None,
            drive_msgs: Default::default(),
            ejecting: Default::default(),
            lan_attention: 0,
            release_pointer: false,
            last_pointer: Pos2::ZERO,
            minimized: false,
            props: None,
            recycle_list: None,
            recycle_items: HashMap::new(),
            recycle_rx: None,
            recycle_seen: u64::MAX,
            jobs: Vec::new(),
            folder_pick: None,
            applied_zoom: 1.0,
            icon_pick: None,
            updater: crate::update::Updater::new(),
        };
        app.fonts_key = Some((app.settings.ui_font.clone(), app.settings.mono_font.clone()));
        app.tabs.push(Tab::new(vec![Pane::new(Location::Dir(start.clone()))], 0));
        app.ensure_dir(&start);
        // Reopen the last session (unless a folder was passed on the command line).
        if app.settings.restore_tabs && std::env::args_os().nth(1).is_none() {
            app.restore_session();
        }
        if let Some(h) = hwnd_of(cc) {
            app.hwnd = h;
        }
        if app.settings.lan_autostart {
            app.lan.start();
        }
        app.sync_win_e();
        app
    }

    pub fn sync_win_e(&mut self) {
        self.win_e_check = std::time::Instant::now();
        let enabled = crate::integration::Action::Shortcut.enabled();
        if enabled == self.win_e_enabled { return; }
        self.win_e_enabled = enabled;
        if enabled {
            match crate::win_e::Binding::start() {
                Ok(binding) => self.win_e = Some(binding),
                Err(e) => self.toast(format!("Win + E disponível apenas pelo Windows: {e}"), true),
            }
        } else {
            self.win_e = None;
        }
    }

    // -----------------------------------------------------------------------
    // Directory cache

    pub fn ensure_dir(&mut self, path: &Path) {
        if !self.dirs.contains_key(path) {
            self.dirs.insert(path.to_path_buf(), DirState::loading());
            self.lister.request(path.to_path_buf());
        }
    }

    pub fn refresh_dir(&mut self, path: &Path) {
        if let Some(d) = self.dirs.get_mut(path) {
            d.loading = true;
            self.lister.request(path.to_path_buf());
        }
    }

    pub fn order_key(&self, filter: bool) -> OrderKey {
        OrderKey {
            sort: self.settings.sort_key,
            desc: self.settings.sort_desc,
            folders_first: self.settings.folders_first,
            show_hidden: self.settings.show_hidden,
            hide_protected: self.settings.hide_protected,
            filter: if filter { self.p.search_text.trim().to_string() } else { String::new() },
        }
    }

    /// Entries + display order for a directory (empty while loading).
    pub fn listing(&mut self, path: &Path, filter: bool) -> (Arc<Vec<Entry>>, Arc<Vec<u32>>, bool, Option<String>) {
        self.ensure_dir(path);
        let key = self.order_key(filter);
        let d = self.dirs.get_mut(path).unwrap();
        let order = d.ordered(&key);
        (d.entries.clone(), order, d.loading && d.entries.is_empty(), d.error.clone())
    }

    /// The directory where selection, paste and "new folder" apply.
    pub fn current_dir(&self) -> Option<PathBuf> {
        self.p.current_dir()
    }

    // -----------------------------------------------------------------------
    // Navigation

    pub fn navigate(&mut self, loc: Location) {
        if loc == self.p.loc {
            return;
        }
        self.p.history.truncate(self.p.hist_idx + 1);
        self.p.history.push(loc.clone());
        self.p.hist_idx = self.p.history.len() - 1;
        self.go(loc, None);
    }

    fn go(&mut self, loc: Location, select: Option<PathBuf>) {
        if let Location::Dir(p) = &loc {
            // Column view roots: keep the root when moving within it.
            if !crate::util::is_ancestor_or_self(&self.p.col_root, p) {
                self.p.col_root = p.clone();
            }
            self.ensure_dir(p);
            // The sidebar field doubles as a folder filter; never carry a
            // search query (or an old filter) into another folder.
            self.p.search_text.clear();
        }
        if let Location::Search { query, .. } = &loc {
            self.p.search_text = query.clone();
        }
        match &loc {
            // Returning to a search through history: re-run it if its job is gone.
            Location::Search { root, query } => {
                if !self.p.search.as_ref().is_some_and(|j| &j.root == root && &j.query == query) {
                    self.spawn_search(root.clone(), query.clone());
                }
            }
            _ => {
                if let Some(job) = self.p.search.take() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        if loc == Location::Recents {
            self.load_recents();
        }
        if loc == Location::RecycleBin {
            self.load_recycle();
        }
        if loc == Location::Overview {
            self.overview.ensure_started(&self.places, self.drives.lock().unwrap().clone(), self.ctx_clone());
        }
        self.p.loc = loc;
        self.p.sel.clear();
        if let Some(s) = select {
            self.p.sel.only(&s);
            self.p.scroll_to_cursor = true;
        }
        self.p.rename = None;
        self.p.path_edit = None;
        self.thumbs.clear_queue();
    }

    fn ctx_clone(&self) -> egui::Context {
        self.preview.ctx.clone()
    }

    pub fn can_back(&self) -> bool {
        self.p.hist_idx > 0
    }
    pub fn can_forward(&self) -> bool {
        self.p.hist_idx + 1 < self.p.history.len()
    }

    fn back(&mut self) {
        if self.can_back() {
            let from = self.p.loc.clone();
            self.p.hist_idx -= 1;
            let loc = self.p.history[self.p.hist_idx].clone();
            let sel = match (&from, &loc) {
                (Location::Dir(f), Location::Dir(t)) if f.parent() == Some(t.as_path()) => Some(f.clone()),
                _ => None,
            };
            self.go(loc, sel);
        }
    }

    fn forward(&mut self) {
        if self.can_forward() {
            self.p.hist_idx += 1;
            let loc = self.p.history[self.p.hist_idx].clone();
            self.go(loc, None);
        }
    }

    fn up(&mut self) {
        if let Some(dir) = self.current_dir() {
            if let Some(parent) = dir.parent() {
                let parent = parent.to_path_buf();
                if !crate::util::is_ancestor_or_self(&self.p.col_root, &parent) {
                    self.p.col_root = parent.clone();
                }
                self.p.history.truncate(self.p.hist_idx + 1);
                self.p.history.push(Location::Dir(parent.clone()));
                self.p.hist_idx = self.p.history.len() - 1;
                self.go(Location::Dir(parent), Some(dir));
            }
        }
    }

    /// Columns view focus change (no history spam: replaces the entry).
    fn focus(&mut self, dir: PathBuf, item: Option<PathBuf>) {
        if self.p.loc != Location::Dir(dir.clone()) {
            self.p.history.truncate(self.p.hist_idx + 1);
            self.p.history.push(Location::Dir(dir.clone()));
            self.p.hist_idx = self.p.history.len() - 1;
            self.go(Location::Dir(dir), item);
        } else if let Some(i) = item {
            self.p.sel.only(&i);
        } else {
            self.p.sel.clear();
        }
        self.p.scroll_to_cursor = true;
    }

    pub fn open_entry(&mut self, path: PathBuf, is_dir: bool) {
        if is_dir {
            self.navigate(Location::Dir(path));
        } else if crate::archive::is_archive(&path) {
            self.extract(path, None);
        } else if let Err(e) = shell::open(&path) {
            self.toast(e, true);
        }
    }

    // -----------------------------------------------------------------------
    // Tabs and panes
    //
    // The focused pane's state lives in `self.p`; every other pane sits in
    // `self.tabs`. Switching swaps the two, so the rest of the app only ever
    // deals with `self.p`.

    /// Load whatever a pane's location needs after it becomes visible.
    fn prepare_pane(&mut self) {
        match self.p.loc.clone() {
            Location::Dir(d) => self.ensure_dir(&d),
            Location::Recents => self.load_recents(),
            Location::RecycleBin => self.load_recycle(),
            Location::Overview => self.overview.ensure_started(&self.places, self.drives.lock().unwrap().clone(), self.ctx_clone()),
            Location::Search { root, query } => {
                if self.p.search.is_none() {
                    self.spawn_search(root, query);
                }
            }
        }
        self.thumbs.clear_queue();
    }

    pub fn switch_tab(&mut self, i: usize) {
        if i == self.active_tab || i >= self.tabs.len() {
            return;
        }
        let (at, ap) = (self.active_tab, self.tabs[self.active_tab].active);
        std::mem::swap(&mut self.p, &mut self.tabs[at].panes[ap]);
        self.active_tab = i;
        let np = self.tabs[i].active;
        std::mem::swap(&mut self.p, &mut self.tabs[i].panes[np]);
        self.prepare_pane();
        // Panes of a split tab that aren't focused still need their data.
        if self.tabs[i].panes.len() == 2 {
            if let Some(d) = self.tabs[i].panes[1 - np].current_dir() {
                self.ensure_dir(&d);
            }
        }
    }

    pub fn focus_pane(&mut self, i: usize) {
        let t = self.active_tab;
        let a = self.tabs[t].active;
        if i == a || i >= self.tabs[t].panes.len() {
            return;
        }
        if self.p.rename.is_some() {
            self.commit_rename();
        }
        std::mem::swap(&mut self.p, &mut self.tabs[t].panes[a]);
        self.tabs[t].active = i;
        std::mem::swap(&mut self.p, &mut self.tabs[t].panes[i]);
    }

    pub fn is_split(&self) -> bool {
        self.tabs[self.active_tab].panes.len() == 2
    }

    /// Folder shown by the other pane of a split tab.
    pub fn other_pane_dir(&self) -> Option<PathBuf> {
        let tab = &self.tabs[self.active_tab];
        if tab.panes.len() == 2 { tab.panes[1 - tab.active].current_dir() } else { None }
    }

    pub fn new_tab(&mut self, loc: Location) {
        let at = self.active_tab + 1;
        self.tabs.insert(at, Tab::new(vec![Pane::new(loc)], 0));
        self.switch_tab(at);
    }

    pub fn close_tab(&mut self, i: usize) {
        if self.tabs.len() <= 1 || i >= self.tabs.len() {
            return;
        }
        if i == self.active_tab {
            let next = if i + 1 < self.tabs.len() { i + 1 } else { i - 1 };
            self.switch_tab(next);
        }
        let tab = self.tabs.remove(i);
        if let Some(p) = tab.panes.get(tab.active) {
            self.closed_tabs.push(p.loc.clone());
        }
        for p in tab.panes {
            if let Some(job) = p.search {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        if self.active_tab > i {
            self.active_tab -= 1;
        }
    }

    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        let a = self.active_tab;
        self.active_tab = if a == from {
            to
        } else if from < a && to >= a {
            a - 1
        } else if from > a && to <= a {
            a + 1
        } else {
            a
        };
    }

    pub fn toggle_split(&mut self) {
        let t = self.active_tab;
        if self.tabs[t].panes.len() == 1 {
            let loc = Location::Dir(self.current_dir().unwrap_or_else(|| self.places.home.clone()));
            if let Location::Dir(d) = &loc {
                self.ensure_dir(d);
            }
            self.tabs[t].panes.push(Pane::new(loc));
        } else {
            let other = 1 - self.tabs[t].active;
            let pane = self.tabs[t].panes.remove(other);
            if let Some(job) = pane.search {
                job.cancel.store(true, Ordering::Relaxed);
            }
            self.tabs[t].active = 0;
        }
    }

    /// Title of tab `i` (the focused pane's location).
    pub fn tab_title(&self, i: usize) -> (String, Location) {
        let loc = if i == self.active_tab { self.p.loc.clone() } else { self.tabs[i].panes[self.tabs[i].active].loc.clone() };
        (loc.title(), loc)
    }

    fn restore_session(&mut self) {
        let session = self.settings.session.clone();
        let tabs: Vec<Tab> = session
            .iter()
            .filter_map(|s| {
                let panes: Vec<Pane> = s.panes.iter().filter(|p| p.is_dir()).take(2).map(|p| Pane::new(Location::Dir(p.clone()))).collect();
                if panes.is_empty() {
                    return None;
                }
                let active = s.active.min(panes.len() - 1);
                Some(Tab::new(panes, active))
            })
            .collect();
        if tabs.is_empty() {
            return;
        }
        let want = self.settings.session_active.min(tabs.len() - 1);
        // Install the restored tabs, then focus the saved one (its pane
        // becomes `self.p`).
        let old = std::mem::replace(&mut self.tabs, tabs);
        drop(old);
        let ap = self.tabs[want].active;
        std::mem::swap(&mut self.p, &mut self.tabs[want].panes[ap]);
        self.active_tab = want;
        self.prepare_pane();
        if self.tabs[want].panes.len() == 2 {
            if let Some(d) = self.tabs[want].panes[1 - ap].current_dir() {
                self.ensure_dir(&d);
            }
        }
    }

    fn session(&self) -> Vec<crate::settings::SessionTab> {
        let dir_of = |p: &Pane| p.current_dir().unwrap_or_else(|| self.places.home.clone());
        self.tabs
            .iter()
            .enumerate()
            .map(|(ti, tab)| crate::settings::SessionTab {
                panes: tab
                    .panes
                    .iter()
                    .enumerate()
                    .map(|(pi, p)| if ti == self.active_tab && pi == tab.active { dir_of(&self.p) } else { dir_of(p) })
                    .collect(),
                active: tab.active,
            })
            .collect()
    }

    /// Folders the search index covers.
    pub fn index_roots(&self) -> Vec<PathBuf> {
        if self.settings.index_all_drives {
            self.drives.lock().unwrap().iter().filter(|d| d.kind == shell::DriveKind::Fixed).map(|d| d.root.clone()).collect()
        } else {
            vec![self.places.home.clone()]
        }
    }

    // -----------------------------------------------------------------------
    // Selection helpers

    /// Selected paths in display order of the current listing.
    pub fn selected_paths(&mut self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.p.sel.set.iter().cloned().collect();
        v.sort();
        v
    }

    /// Click handling shared by all views.
    pub fn click_item(&mut self, path: &Path, order: &[PathBuf], mods: Modifiers) {
        if mods.ctrl {
            self.p.sel.toggle(path);
        } else if mods.shift {
            let anchor = self.p.sel.anchor.clone().unwrap_or_else(|| path.to_path_buf());
            let a = order.iter().position(|p| *p == anchor);
            let b = order.iter().position(|p| p == path);
            if let (Some(a), Some(b)) = (a, b) {
                let (lo, hi) = (a.min(b), a.max(b));
                self.p.sel.replace(order[lo..=hi].iter().cloned().collect());
                self.p.sel.cursor = Some(path.to_path_buf());
            } else {
                self.p.sel.only(path);
            }
        } else {
            self.p.sel.only(path);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toasts.push(Toast { text: text.into(), error, at: Instant::now() });
    }

    // -----------------------------------------------------------------------
    // Background work

    fn run_op(&mut self, op: FileOp, sources: Vec<PathBuf>, dest: Option<PathBuf>) {
        if sources.is_empty() {
            return;
        }
        let mut refresh: Vec<PathBuf> = sources.iter().filter_map(|s| s.parent().map(Path::to_path_buf)).collect();
        if let Some(d) = &dest {
            refresh.push(d.clone());
        }
        refresh.sort();
        refresh.dedup();
        let n = sources.len();
        let what = if n == 1 { format!("“{}”", crate::util::display_name(&sources[0])) } else { format!("{n} itens") };
        match (op, dest) {
            (FileOp::Copy | FileOp::Move, Some(dest)) => {
                let mv = op == FileOp::Move;
                let to = crate::util::display_name(&dest);
                let label = format!("{} {what} para “{to}”", if mv { "Movendo" } else { "Copiando" });
                let job = crate::jobs::Job::with_icon(label, if mv { Icon::Scissors } else { Icon::Copy });
                let ctx = self.ctx_clone();
                self.spawn_job(job, refresh, move |job| crate::fileops::transfer(&sources, &dest, mv, job, &ctx));
            }
            (FileOp::Copy | FileOp::Move, None) => {}
            (op, _) => {
                let label = if op == FileOp::Recycle { format!("Movendo {what} para a Lixeira") } else { format!("Excluindo {what}") };
                let job = crate::jobs::Job::with_icon(label, Icon::Trash2);
                let hwnd = self.hwnd;
                self.spawn_job(job, refresh, move |_| shell::file_operation(hwnd, op, &sources, None).map(|_| Vec::new()));
            }
        }
    }

    fn load_recycle(&mut self) {
        if self.recycle_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx_clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::recycle::list());
            ctx.request_repaint();
        });
        if self.recycle_list.is_none() {
            self.recycle_list = Some(DirState::loading());
        }
        self.recycle_rx = Some(rx);
    }

    /// Entries for the Recycle Bin view: the `$R` paths (so previews and
    /// thumbnails work) wearing the original names.
    fn recycle_entries(items: &[crate::recycle::Item]) -> Vec<Entry> {
        items
            .iter()
            .filter_map(|it| {
                let mut e = Entry::from_path(&it.data)?;
                let name = it.name();
                e.ext = if e.is_dir { String::new() } else { it.original.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default() };
                e.kind = if e.is_dir { crate::fsmodel::Kind::Folder } else { crate::fsmodel::kind_of(&e.ext) };
                e.lower = name.to_lowercase();
                e.name = name;
                e.size = it.size;
                e.modified = it.deleted;
                e.hidden = false;
                e.protected = false;
                Some(e)
            })
            .collect()
    }

    /// Run a job in the background with a progress card; on success the
    /// returned paths are selected.
    fn spawn_job(
        &mut self,
        job: Arc<crate::jobs::Job>,
        refresh: Vec<PathBuf>,
        work: impl FnOnce(&crate::jobs::Job) -> Result<Vec<PathBuf>, String> + Send + 'static,
    ) {
        self.jobs.push(job.clone());
        let tx = self.ops_tx.clone();
        let ctx = self.ctx_clone();
        self.ops_running += 1;
        std::thread::spawn(move || {
            let r = work(&job);
            job.done.store(true, Ordering::Release);
            let (select, error) = match r {
                Ok(p) => (p, None),
                Err(e) if e == "Cancelado" => (vec![], None),
                Err(e) => (vec![], Some(e)),
            };
            let _ = tx.send(OpDone { refresh, error, select });
            ctx.request_repaint();
        });
    }

    pub fn extract(&mut self, archive: PathBuf, dest: Option<PathBuf>) {
        let Some(parent) = dest.or_else(|| archive.parent().map(Path::to_path_buf)) else { return };
        let label = format!("Extraindo “{}”", crate::util::display_name(&archive));
        let p2 = parent.clone();
        self.spawn_job(crate::jobs::Job::new(label), vec![parent], move |job| crate::archive::extract(&archive, &p2, job).map(|p| vec![p]));
    }

    pub fn extract_items(&mut self, archive: PathBuf, items: Vec<String>, dest: PathBuf) {
        let label = if items.len() == 1 {
            format!("Extraindo “{}”", items[0].rsplit('/').next().unwrap_or(&items[0]))
        } else {
            format!("Extraindo {} itens de “{}”", items.len(), crate::util::display_name(&archive))
        };
        let d2 = dest.clone();
        self.spawn_job(crate::jobs::Job::new(label), vec![dest], move |job| crate::archive::extract_items(&archive, &items, &d2, job));
    }

    fn compress(&mut self, sources: Vec<PathBuf>) {
        let Some(parent) = sources.first().and_then(|p| p.parent()).map(Path::to_path_buf) else { return };
        if sources.iter().any(|p| p.parent() != Some(parent.as_path())) {
            self.toast("Selecione itens de uma mesma pasta para compactar", true);
            return;
        }
        let dest = crate::archive::zip_name_for(&sources);
        let label = format!("Compactando “{}”", crate::util::display_name(&dest));
        self.spawn_job(crate::jobs::Job::new(label), vec![parent], move |job| crate::archive::compress(&sources, &dest, job).map(|p| vec![p]));
    }

    /// Selected Recycle Bin items.
    fn selected_recycle(&self) -> Vec<crate::recycle::Item> {
        let mut v: Vec<_> = self.p.sel.set.iter().filter_map(|p| self.recycle_items.get(p).cloned()).collect();
        v.sort_by(|a, b| a.data.cmp(&b.data));
        v
    }

    fn load_recents(&mut self) {
        if self.recents_rx.is_some() {
            return;
        }
        self.load_recents_after(None);
    }

    /// Reload Recents, running `job` (e.g. a cleanup) on the worker first.
    fn load_recents_after(&mut self, job: Option<Box<dyn FnOnce() + Send>>) {
        let (tx, rx) = channel();
        let ctx = self.ctx_clone();
        std::thread::spawn(move || {
            if let Some(job) = job {
                job();
            }
            let items: Vec<Entry> = shell::recent_items(150).iter().filter_map(|p| Entry::from_path(p)).collect();
            let _ = tx.send(items);
            ctx.request_repaint();
        });
        if self.recents.is_none() {
            self.recents = Some(DirState::loading());
        }
        self.recents_rx = Some(rx);
    }

    /// (Re)start the background search job for `root`/`query`.
    fn spawn_search(&mut self, root: PathBuf, query: String) {
        if let Some(job) = self.p.search.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let indexed = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let (c2, r2, q2, i2, ctx) = (cancel.clone(), root.clone(), query.clone(), indexed.clone(), self.ctx_clone());
        let index = self.index.handle();
        std::thread::spawn(move || {
            // Fast path: the index covers this folder.
            if let Some(paths) = index.query(&r2, &q2, 5000) {
                i2.store(true, Ordering::Relaxed);
                for chunk in paths.chunks(256) {
                    if c2.load(Ordering::Relaxed) {
                        return;
                    }
                    // Entries come from disk, so deleted files drop out and
                    // sizes/dates are current.
                    let batch: Vec<Entry> = chunk.iter().filter_map(|p| Entry::from_path(p)).collect();
                    if tx.send(batch).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                return;
            }
            search_worker(r2, q2, c2, tx, ctx)
        });
        let mut results = DirState::loading();
        results.loading = true;
        self.p.search = Some(SearchJob { root, query, results, found: Vec::new(), done: false, cancel, rx, indexed });
    }

    pub fn start_search(&mut self, query: String) {
        let Some(root) = self.current_dir() else { return };
        if query.trim().is_empty() {
            return;
        }
        self.spawn_search(root.clone(), query.clone());
        let loc = Location::Search { root, query };
        self.p.history.truncate(self.p.hist_idx + 1);
        self.p.history.push(loc.clone());
        self.p.hist_idx = self.p.history.len() - 1;
        self.p.loc = loc;
        self.p.sel.clear();
    }

    /// Give memory back while the window is out of sight: textures, cached
    /// folders and previews are rebuilt on demand when it comes back.
    fn trim_memory(&mut self) {
        self.thumbs.trim();
        self.preview.trim();
        let keep: HashSet<PathBuf> = self.visible_dirs.iter().cloned().collect();
        self.dirs.retain(|k, _| keep.contains(k));
        shell::trim_working_set();
    }

    fn pump(&mut self, ctx: &egui::Context) {
        if self.win_e_check.elapsed().as_secs() >= 2 {
            self.sync_win_e();
        }
        let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        if minimized && !self.minimized {
            self.trim_memory();
        }
        self.minimized = minimized;
        let cur = self.current_dir();
        while let Ok(l) = self.lister.rx.try_recv() {
            let d = self.dirs.entry(l.path.clone()).or_insert_with(DirState::loading);
            d.set(&l.path, l.result);
            // Drop selection of items that vanished.
            if Some(&l.path) == cur.as_ref() {
                self.p.sel.stats = None;
                if self.p.sel.set.len() <= 4 {
                    self.p.sel.set.retain(|p| d.entries.iter().any(|e| &e.path == p));
                } else {
                    let names: HashSet<_> = d.entries.iter().map(|e| &e.path).collect();
                    self.p.sel.set.retain(|p| names.contains(p));
                }
            }
        }
        while let Ok(done) = self.ops_rx.try_recv() {
            // Deletes and "empty" change the Recycle Bin: re-check right away.
            self.drives_at = Instant::now() - Duration::from_secs(10);
            self.ops_running = self.ops_running.saturating_sub(1);
            for p in &done.refresh {
                self.refresh_dir(p);
                self.thumbs.invalidate(p);
            }
            if let Some(e) = done.error {
                self.toast(e, true);
            }
            if !done.select.is_empty() && done.select.iter().all(|p| p.parent() == self.current_dir().as_deref()) {
                self.p.sel.clear();
                for p in &done.select {
                    self.p.sel.set.insert(p.clone());
                }
            }
            self.overview.stale = true;
        }
        if let Some(rx) = &self.recycle_rx {
            if let Ok(items) = rx.try_recv() {
                let mut d = DirState::loading();
                d.set(Path::new(""), Ok(Self::recycle_entries(&items)));
                self.recycle_items = items.into_iter().map(|i| (i.data.clone(), i)).collect();
                if self.p.loc == Location::RecycleBin {
                    self.p.sel.stats = None;
                    self.p.sel.set.retain(|p| self.recycle_items.contains_key(p));
                }
                self.recycle_list = Some(d);
                self.recycle_rx = None;
            }
        }
        // Reload the Recycle Bin view when its item count changes.
        if self.p.loc == Location::RecycleBin || self.tabs.iter().any(|t| t.panes.iter().any(|p| p.loc == Location::RecycleBin)) {
            let n = self.recycle.lock().unwrap().1;
            if n != self.recycle_seen && self.recycle_rx.is_none() {
                self.recycle_seen = n;
                self.load_recycle();
            }
        } else if self.recycle_list.is_some() && self.recycle_rx.is_none() {
            // Not shown anywhere: free it.
            self.recycle_list = None;
            self.recycle_items.clear();
            self.recycle_seen = u64::MAX;
        }
        self.jobs.retain(|j| !j.done.load(Ordering::Acquire));
        if !self.jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some(rx) = &self.recents_rx {
            if let Ok(items) = rx.try_recv() {
                let mut d = DirState::loading();
                d.set(Path::new(""), Ok(items));
                self.recents = Some(d);
                self.recents_rx = None;
            }
        }
        if let Some(job) = &mut self.p.search {
            job.pump();
        }
        for tab in &mut self.tabs {
            for pane in &mut tab.panes {
                if let Some(job) = &mut pane.search {
                    job.pump();
                }
            }
        }
        self.updater.tick(self.settings.auto_update, ctx);
        let roots = self.index_roots();
        self.index.configure(self.settings.index_enabled, roots);
        if self.index.status().building {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if let Some(rx) = &self.font_rx {
            if let Ok(list) = rx.try_recv() {
                self.font_catalog = Some(Arc::new(list));
                self.font_rx = None;
            }
        }
        let msgs: Vec<(String, bool)> = std::mem::take(&mut *self.drive_msgs.lock().unwrap());
        if !msgs.is_empty() {
            for (m, e) in msgs {
                self.toast(m, e);
            }
            self.drives_at = Instant::now() - Duration::from_secs(60);
        }
        // Drives: refresh every few seconds off-thread.
        if self.drives_at.elapsed() > Duration::from_secs(5) {
            self.drives_at = Instant::now();
            let d = self.drives.clone();
            let rb = self.recycle.clone();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                let list = shell::drives();
                *d.lock().unwrap() = list;
                *rb.lock().unwrap() = shell::recycle_bin_info();
                ctx2.request_repaint();
            });
        }
        // Auto-refresh visible folders when they change on disk.
        if self.last_poll.elapsed() > Duration::from_millis(1500) {
            self.last_poll = Instant::now();
            let vis = self.visible_dirs.clone();
            for p in vis {
                let changed = match (self.dirs.get(&p), std::fs::metadata(&p).and_then(|m| m.modified())) {
                    (Some(d), Ok(m)) => !d.loading && d.mtime != Some(m),
                    _ => false,
                };
                if changed {
                    self.refresh_dir(&p);
                }
            }
            // Keep the cache bounded.
            if self.dirs.len() > 48 {
                let keep: HashSet<PathBuf> = self.visible_dirs.iter().cloned().collect();
                self.dirs.retain(|k, _| keep.contains(k));
            }
        }
        ctx.request_repaint_after(Duration::from_millis(1600));
        self.thumbs.begin_frame(ctx);
        self.preview.pump();
        self.overview.pump();
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_millis(4200));
        if self.lan.running() {
            self.pump_lan(ctx);
        }
    }

    /// Folder LAN transfers are saved to.
    pub fn lan_dest(&self) -> PathBuf {
        self.settings
            .lan_dest
            .clone()
            .filter(|p| p.is_dir())
            .or_else(|| self.places.downloads.clone())
            .unwrap_or_else(|| self.places.home.clone())
    }

    fn pump_lan(&mut self, ctx: &egui::Context) {
        use crate::lan::Event;
        let dest = self.lan_dest();
        for ev in self.lan.tick(dest) {
            match ev {
                Event::Received { from, count, dest } => {
                    self.refresh_dir(&dest);
                    let what = if count == 1 { "1 arquivo recebido".to_string() } else { format!("{count} arquivos recebidos") };
                    self.toast(format!("{what} de {from}"), false);
                }
                Event::Sent { to, count } => {
                    let what = if count == 1 { "1 arquivo enviado".to_string() } else { format!("{count} arquivos enviados") };
                    self.toast(format!("{what} para {to}"), false);
                }
                Event::Failed(e) => self.toast(e, true),
            }
        }
        // Flash the taskbar button when someone asks for approval.
        let newest = {
            let st = self.lan.state.lock().unwrap();
            let a = st.incoming.iter().filter(|r| r.status == crate::lan::Status::Pending).map(|r| r.id).max().unwrap_or(0);
            let b = st.access.iter().filter(|r| r.status == crate::lan::Status::Pending).map(|r| r.id).max().unwrap_or(0);
            a.max(b)
        };
        if newest > self.lan_attention {
            self.lan_attention = newest;
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    pub fn request_font_catalog(&mut self) {
        if self.font_catalog.is_none() && self.font_rx.is_none() {
            let (tx, rx) = channel();
            let ctx = self.ctx_clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::fonts::scan_system_fonts());
                ctx.request_repaint();
            });
            self.font_rx = Some(rx);
        }
    }

    // -----------------------------------------------------------------------
    // Actions

    fn apply_actions(&mut self, ctx: &egui::Context) {
        let actions = std::mem::take(&mut self.actions);
        for a in actions {
            match a {
                Action::Navigate(loc) => self.navigate(loc),
                Action::Focus { dir, item } => self.focus(dir, item),
                // Deleted items can't be opened or edited in place.
                Action::OpenEntry(p, _) if self.p.loc == Location::RecycleBin => self.open_properties(vec![p], ctx),
                Action::StartRename(_) | Action::Cut | Action::Paste(_) | Action::Compress if self.p.loc == Location::RecycleBin => {}
                Action::OpenEntry(p, d) => self.open_entry(p, d),
                Action::Convert(conversion) => {
                    let parent = conversion.path.parent().unwrap_or(Path::new("")).to_owned();
                    let label = format!("Convertendo para {} · {}", conversion.target.to_uppercase(), crate::util::display_name(&conversion.path));
                    self.spawn_job(crate::jobs::Job::with_icon(label, Icon::PartConvert), vec![parent], move |job| {
                        std::panic::catch_unwind(|| conversion.run(job))
                            .unwrap_or_else(|_| Err("Não foi possível converter este arquivo.".into()))
                            .map(|p| vec![p])
                    });
                }
                Action::OpenWith(p) => {
                    if let Err(e) = shell::open_with(self.hwnd, &p) {
                        self.toast(e, true);
                    }
                }
                Action::Properties(p) => {
                    // From a selection: describe all of it.
                    let paths = if self.p.sel.contains(&p) && self.p.sel.set.len() > 1 { self.selected_paths() } else { vec![p] };
                    self.open_properties(paths, ctx);
                }
                Action::ShowInExplorer(p) => shell::show_in_explorer(&p),
                Action::Terminal(p) => shell::open_terminal(&p),
                Action::Copy | Action::Cut => {
                    let paths = self.selected_paths();
                    if paths.is_empty() {
                        continue;
                    }
                    let cut = matches!(a, Action::Cut);
                    match shell::set_clipboard_files(self.hwnd, &paths, cut) {
                        Ok(()) => {
                            let n = paths.len();
                            let what = crate::util::format_count(n, "item", "itens");
                            self.toast(if cut { format!("{what} recortado(s)") } else { format!("{what} copiado(s)") }, false);
                        }
                        Err(e) => self.toast(e, true),
                    }
                }
                Action::Paste(dest) => {
                    if let Some((files, cut)) = shell::get_clipboard_files(self.hwnd) {
                        self.run_op(if cut { FileOp::Move } else { FileOp::Copy }, files, Some(dest));
                    }
                }
                Action::Delete(_) if self.p.loc == Location::RecycleBin => self.actions.push(Action::AskPurge),
                Action::Delete(permanent) => {
                    let paths = self.selected_paths();
                    if paths.is_empty() {
                        continue;
                    }
                    if self.settings.confirm_delete || permanent {
                        let name = if paths.len() == 1 {
                            format!("“{}”", crate::util::display_name(&paths[0]))
                        } else {
                            format!("{} itens", paths.len())
                        };
                        self.confirm = Some(if permanent {
                            Confirm {
                                title: format!("Excluir {name} permanentemente?"),
                                body: "Esta ação não pode ser desfeita.".into(),
                                ok: "Excluir".into(),
                                danger: true,
                                action: Pending::Delete(paths, true),
                            }
                        } else {
                            Confirm {
                                title: format!("Mover {name} para a Lixeira?"),
                                body: "Você pode restaurar os itens pela Lixeira.".into(),
                                ok: "Mover para a Lixeira".into(),
                                danger: false,
                                action: Pending::Delete(paths, false),
                            }
                        });
                    } else {
                        self.run_op(FileOp::Recycle, paths, None);
                    }
                }
                Action::StartRename(p) => {
                    let text = crate::util::display_name(&p);
                    self.p.sel.only(&p);
                    self.p.rename = Some(Rename { path: p, text, focus: true });
                }
                Action::CopyPath => {
                    let paths = self.selected_paths();
                    let text = if paths.is_empty() {
                        self.current_dir().map(|d| d.display().to_string()).unwrap_or_default()
                    } else {
                        paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\r\n")
                    };
                    ctx.copy_text(text);
                    self.toast("Caminho copiado", false);
                }
                Action::NewFolder(dir) => {
                    let p = crate::util::unique_name(&dir, "Nova pasta", "");
                    match std::fs::create_dir(&p) {
                        Ok(()) => self.after_create(&dir, p),
                        Err(e) => self.toast(crate::fsmodel::io_message(&e), true),
                    }
                }
                Action::NewFile(dir) => {
                    let p = crate::util::unique_name(&dir, "Novo documento de texto", "txt");
                    match std::fs::write(&p, b"") {
                        Ok(()) => self.after_create(&dir, p),
                        Err(e) => self.toast(crate::fsmodel::io_message(&e), true),
                    }
                }
                Action::AddFavorite(p) => {
                    if !self.settings.favorites.contains(&p) {
                        self.toast(format!("“{}” fixado na barra lateral", crate::util::display_name(&p)), false);
                        self.settings.favorites.push(p);
                        self.settings.show_sidebar = true;
                    }
                }
                Action::Toast(t) => self.toast(t, false),
                Action::OpenDisks => self.disk_open = true,
                Action::RenameDrive(l) => {
                    let d = self.drives.lock().unwrap().iter().find(|d| d.letter == l).cloned();
                    if let Some(d) = d {
                        let max = match shell::volume_fs(&d.root).to_uppercase().as_str() {
                            "FAT32" | "FAT" => 11,
                            "EXFAT" => 15,
                            _ => 32,
                        };
                        self.drive_rename = Some((l, d.label.clone(), max));
                    }
                }
                Action::FormatDrive(l) => {
                    self.disk_ui.open_format(l, ctx);
                    self.disk_open = true;
                }
                Action::EjectDrive(l) => self.eject_drive(l, ctx),
                Action::OpenLan => {
                    self.lan.start();
                    self.lan_open = true;
                }
                Action::LanShareSelection => {
                    let paths = self.selected_paths();
                    if !paths.is_empty() {
                        self.lan.add_shared(&paths);
                    }
                    self.lan.start();
                    self.lan_open = true;
                }
                Action::MovePin { from, to } => {
                    let n = self.settings.favorites.len();
                    if from < n && from != to {
                        let p = self.settings.favorites.remove(from);
                        let to = if to > from { to - 1 } else { to }.min(n - 1);
                        self.settings.favorites.insert(to, p);
                    }
                }
                Action::RemoveFavorite(p) => {
                    self.settings.favorites.retain(|f| *f != p);
                    self.settings.pin_icons.remove(&p.display().to_string());
                }
                Action::PinIcon(p) => self.icon_pick = Some(p),
                Action::Back => self.back(),
                Action::Forward => self.forward(),
                Action::Up => self.up(),
                Action::Refresh => {
                    let vis = self.visible_dirs.clone();
                    for p in vis {
                        self.refresh_dir(&p);
                        self.thumbs.invalidate(&p);
                    }
                    if self.p.loc == Location::Recents {
                        self.load_recents();
                    }
                    if self.p.loc == Location::RecycleBin {
                        self.load_recycle();
                    }
                    if self.p.loc == Location::Overview {
                        self.overview.restart(&self.places, self.drives.lock().unwrap().clone(), self.ctx_clone());
                    }
                }
                Action::SetView(v) => self.settings.view_mode = v,
                Action::Sort(k) => {
                    if self.settings.sort_key == k {
                        self.settings.sort_desc = !self.settings.sort_desc;
                    } else {
                        self.settings.sort_key = k;
                        self.settings.sort_desc = matches!(k, SortKey::Modified | SortKey::Size);
                    }
                }
                Action::OpenSettings => self.settings_open = true,
                Action::OpenRecycleBin => self.navigate(Location::RecycleBin),
                Action::AskEmptyRecycleBin => {
                    let (size, n) = shell::recycle_bin_info();
                    if n == 0 {
                        self.toast("A Lixeira já está vazia", false);
                    } else {
                        self.confirm = Some(Confirm {
                            title: "Esvaziar a Lixeira?".into(),
                            body: format!(
                                "{} ({}) serão excluídos permanentemente.",
                                crate::util::format_count(n as usize, "item", "itens"),
                                crate::util::format_size(size)
                            ),
                            ok: "Esvaziar Lixeira".into(),
                            danger: true,
                            action: Pending::EmptyRecycleBin,
                        });
                    }
                }
                Action::AskCleanTemp => {
                    let items = crate::overview::temp_items();
                    if items.is_empty() {
                        self.toast("Nada para limpar", false);
                    } else {
                        self.confirm = Some(Confirm {
                            title: "Mover arquivos temporários para a Lixeira?".into(),
                            body: "Arquivos em uso são ignorados. Os programas recriam o que precisarem.".into(),
                            ok: "Mover para a Lixeira".into(),
                            danger: false,
                            action: Pending::CleanTemp(items),
                        });
                    }
                }
                Action::AskClearRecents => {
                    self.confirm = Some(Confirm {
                        title: "Limpar itens recentes?".into(),
                        body: "O histórico de arquivos recentes do Windows será apagado (também some do Explorador e do Iniciar). Os arquivos em si não são excluídos.".into(),
                        ok: "Limpar recentes".into(),
                        danger: true,
                        action: Pending::ClearRecents,
                    });
                }
                Action::RemoveFromRecents => {
                    let paths = self.selected_paths();
                    if !paths.is_empty() {
                        if let Some(r) = &mut self.recents {
                            let keep: Vec<Entry> = r.entries.iter().filter(|e| !paths.contains(&e.path)).cloned().collect();
                            r.set(Path::new(""), Ok(keep));
                        }
                        self.p.sel.clear();
                        let n = paths.len();
                        self.load_recents_after(Some(Box::new(move || shell::remove_recent_items(&paths))));
                        self.toast(if n == 1 { "Removido dos recentes".to_string() } else { format!("{n} itens removidos dos recentes") }, false);
                    }
                }
                Action::Extract { archive, dest } => self.extract(archive, dest),
                Action::ExtractTo(archive) => {
                    let start = archive.parent().map(Path::to_path_buf).unwrap_or_default();
                    self.pick_folder_for("Extrair para", "Extrair aqui", start, crate::picker::PickFor::Extract(archive));
                }
                Action::ExtractItems { archive, items } => {
                    let start = archive.parent().map(Path::to_path_buf).unwrap_or_default();
                    let title = if items.len() == 1 {
                        format!("Extrair “{}” para", items[0].rsplit('/').next().unwrap_or(&items[0]))
                    } else {
                        format!("Extrair {} itens para", items.len())
                    };
                    self.pick_folder_for(&title, "Extrair aqui", start, crate::picker::PickFor::ExtractItems(archive, items));
                }
                Action::OpenArchiveItem { archive, item } => {
                    let name = item.rsplit('/').next().unwrap_or(&item).to_string();
                    let job = crate::jobs::Job::new(format!("Abrindo “{name}”"));
                    self.spawn_job(job, vec![], move |job| {
                        let p = crate::archive::extract_for_open(&archive, &item, job)?;
                        crate::shell::com_init();
                        crate::shell::open(&p)?;
                        Ok(vec![])
                    });
                }
                Action::Compress => {
                    let paths = self.selected_paths();
                    self.compress(paths);
                }
                Action::Restore { all } => {
                    let items: Vec<_> = if all { self.recycle_items.values().cloned().collect() } else { self.selected_recycle() };
                    if items.is_empty() {
                        continue;
                    }
                    let n = items.len();
                    let tx = self.ops_tx.clone();
                    let ctx2 = ctx.clone();
                    self.ops_running += 1;
                    self.p.sel.clear();
                    std::thread::spawn(move || {
                        let r = crate::recycle::restore(&items);
                        let mut refresh: Vec<PathBuf> = items.iter().filter_map(|i| i.original.parent().map(Path::to_path_buf)).collect();
                        refresh.sort();
                        refresh.dedup();
                        let _ = tx.send(OpDone { refresh, error: r.err(), select: vec![] });
                        ctx2.request_repaint();
                    });
                    self.toast(if n == 1 { "Item restaurado".to_string() } else { format!("{n} itens restaurados") }, false);
                    self.recycle_seen = u64::MAX;
                }
                Action::AskPurge => {
                    let items = self.selected_recycle();
                    if items.is_empty() {
                        continue;
                    }
                    let name = if items.len() == 1 { format!("“{}”", items[0].name()) } else { format!("{} itens", items.len()) };
                    self.confirm = Some(Confirm {
                        title: format!("Excluir {name} permanentemente?"),
                        body: "Esta ação não pode ser desfeita.".into(),
                        ok: "Excluir".into(),
                        danger: true,
                        action: Pending::PurgeRecycle(items),
                    });
                }
                Action::DropMove { sources, dest, copy } => {
                    let sources: Vec<PathBuf> =
                        sources.into_iter().filter(|s| s != &dest && !dest.starts_with(s) && s.parent() != Some(dest.as_path())).collect();
                    self.run_op(if copy { FileOp::Copy } else { FileOp::Move }, sources, Some(dest));
                }
                Action::ExternalDrop(files, mv) => {
                    if let Some(dir) = self.current_dir() {
                        self.run_op(if mv { FileOp::Move } else { FileOp::Copy }, files, Some(dir));
                    }
                }
                Action::NewTab(loc) => self.new_tab(loc),
                Action::CloseTab(i) => self.close_tab(i),
                Action::SwitchTab(i) => self.switch_tab(i),
                Action::ReopenClosedTab => {
                    if let Some(loc) = self.closed_tabs.pop() {
                        self.new_tab(loc);
                    }
                }
                Action::MoveTab { from, to } => self.move_tab(from, to),
                Action::ToggleSplit => self.toggle_split(),
                Action::ToOtherPane(mv) => {
                    let paths = self.selected_paths();
                    match self.other_pane_dir() {
                        Some(dest) if !paths.is_empty() => {
                            let paths: Vec<PathBuf> =
                                paths.into_iter().filter(|s| s.parent() != Some(dest.as_path()) && !dest.starts_with(s)).collect();
                            self.run_op(if mv { FileOp::Move } else { FileOp::Copy }, paths, Some(dest));
                        }
                        Some(_) => {}
                        None => self.toast("Abra o painel duplo (Ctrl+D) para copiar entre pastas", true),
                    }
                }
                Action::Reindex => self.index.rebuild(),
            }
        }
    }

    fn after_create(&mut self, dir: &Path, p: PathBuf) {
        self.refresh_dir(dir);
        let text = crate::util::display_name(&p);
        self.p.sel.only(&p);
        self.p.rename = Some(Rename { path: p, text, focus: true });
        self.p.scroll_to_cursor = true;
    }

    pub fn commit_rename(&mut self) {
        let Some(r) = self.p.rename.take() else { return };
        let new_name = r.text.trim();
        let old = crate::util::display_name(&r.path);
        if new_name.is_empty() || new_name == old {
            return;
        }
        if new_name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            self.toast("O nome não pode conter \\ / : * ? \" < > |", true);
            return;
        }
        let Some(parent) = r.path.parent() else { return };
        let target = parent.join(new_name);
        if target.exists() && !target.to_string_lossy().eq_ignore_ascii_case(&r.path.to_string_lossy()) {
            self.toast(format!("Já existe um item chamado “{new_name}”"), true);
            return;
        }
        match std::fs::rename(&r.path, &target) {
            Ok(()) => {
                let parent = parent.to_path_buf();
                self.refresh_dir(&parent);
                self.p.sel.only(&target);
                if let Location::Dir(d) = &self.p.loc {
                    if d.starts_with(&r.path) {
                        let rest = d.strip_prefix(&r.path).unwrap().to_path_buf();
                        self.p.loc = Location::Dir(target.join(rest));
                    }
                }
            }
            Err(e) => self.toast(crate::fsmodel::io_message(&e), true),
        }
    }

    fn run_pending(&mut self, p: Pending) {
        match p {
            Pending::Delete(paths, permanent) => {
                self.run_op(if permanent { FileOp::DeletePermanently } else { FileOp::Recycle }, paths, None)
            }
            Pending::EmptyRecycleBin => {
                self.recycle_seen = u64::MAX;
                self.p.sel.clear();
                let job = crate::jobs::Job::with_icon("Esvaziando a Lixeira".into(), Icon::Trash2);
                self.spawn_job(job, vec![], |job| crate::recycle::empty(job).map(|_| Vec::new()));
            }
            Pending::CleanTemp(items) => self.run_op(FileOp::Recycle, items, None),
            Pending::PurgeRecycle(items) => {
                self.p.sel.clear();
                let label = if items.len() == 1 {
                    format!("Excluindo “{}” permanentemente", items[0].name())
                } else {
                    format!("Excluindo {} itens permanentemente", crate::util::group_digits(items.len()))
                };
                let job = crate::jobs::Job::with_icon(label, Icon::Trash2);
                self.spawn_job(job, vec![], move |job| crate::recycle::purge(&items, job).map(|_| Vec::new()));
                self.recycle_seen = u64::MAX;
            }
            Pending::ClearRecents => {
                if let Some(r) = &mut self.recents {
                    r.set(Path::new(""), Ok(Vec::new()));
                }
                self.p.sel.clear();
                self.load_recents_after(Some(Box::new(shell::clear_recent_items)));
                self.toast("Itens recentes limpos", false);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Keyboard

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if self.settings_open || self.confirm.is_some() || self.props.is_some() || self.folder_pick.is_some() || self.icon_pick.is_some() {
            return;
        }
        let editing = ctx.egui_wants_keyboard_input();
        let (events, mods, back_btn, fwd_btn) = ctx.input(|i| {
            (
                i.events.clone(),
                i.modifiers,
                i.pointer.button_pressed(egui::PointerButton::Extra1),
                i.pointer.button_pressed(egui::PointerButton::Extra2),
            )
        });
        if back_btn {
            self.actions.push(Action::Back);
        }
        if fwd_btn {
            self.actions.push(Action::Forward);
        }
        let dir = self.current_dir();

        // Ctrl+V: read via Win32 because egui-winit drops it when the clipboard holds files.
        let paste_down = shell::key_down(0x56) && shell::key_down(0x11) && !shell::key_down(0x12);
        if paste_down && !self.paste_was_down && !editing && ctx.input(|i| i.focused) {
            if let Some(d) = &dir {
                self.actions.push(Action::Paste(d.clone()));
            }
        }
        self.paste_was_down = paste_down;

        for ev in events {
            match ev {
                egui::Event::Copy if !editing => self.actions.push(Action::Copy),
                egui::Event::Cut if !editing => {
                    // egui-winit maps Shift+Delete to Cut on Windows.
                    if mods.shift && !mods.ctrl {
                        self.actions.push(Action::Delete(true));
                    } else {
                        self.actions.push(Action::Cut);
                    }
                }
                egui::Event::Text(t) if !editing && !mods.ctrl && !mods.alt => self.typeahead(&t),
                egui::Event::Key { key, pressed: true, modifiers: m, .. } => self.key(key, m, editing, dir.as_deref()),
                _ => {}
            }
        }
    }

    fn key(&mut self, key: Key, m: Modifiers, editing: bool, dir: Option<&Path>) {
        let push = |s: &mut Self, a: Action| s.actions.push(a);
        // Global shortcuts (work while typing too).
        match (key, m.ctrl, m.shift, m.alt) {
            (Key::F, true, false, false) => {
                let id = self.search_id;
                self.preview.ctx.memory_mut(|mm| mm.request_focus(id));
                return;
            }
            (Key::L, true, false, false) | (Key::F4, false, false, false) => {
                if let Some(d) = dir {
                    self.p.path_edit = Some(d.display().to_string());
                }
                return;
            }
            (Key::Comma, true, _, _) => return push(self, Action::OpenSettings),
            (Key::T, true, false, false) => {
                let loc = Location::Dir(self.current_dir().unwrap_or_else(|| self.places.home.clone()));
                return push(self, Action::NewTab(loc));
            }
            (Key::T, true, true, false) => return push(self, Action::ReopenClosedTab),
            (Key::W, true, false, false) => return push(self, Action::CloseTab(self.active_tab)),
            (Key::Tab, true, shift, false) => {
                let n = self.tabs.len();
                let next = if shift { (self.active_tab + n - 1) % n } else { (self.active_tab + 1) % n };
                return push(self, Action::SwitchTab(next));
            }
            (Key::D, true, false, false) => return push(self, Action::ToggleSplit),
            (Key::F5, false, true, false) if !editing => return push(self, Action::ToOtherPane(false)),
            (Key::F6, false, true, false) if !editing => return push(self, Action::ToOtherPane(true)),
            (Key::ArrowLeft, false, false, true) => return push(self, Action::Back),
            (Key::ArrowRight, false, false, true) => return push(self, Action::Forward),
            (Key::ArrowUp, false, false, true) => return push(self, Action::Up),
            (Key::F5, ..) => return push(self, Action::Refresh),
            (Key::Enter, false, false, true) if !editing => {
                let sel = self.selected_paths();
                let target = sel.first().cloned().or_else(|| self.current_dir());
                if let Some(p) = target {
                    return push(self, Action::Properties(p));
                }
                return;
            }
            _ => {}
        }
        if editing {
            return;
        }
        match (key, m.ctrl, m.shift) {
            (Key::N, true, true) => {
                if let Some(d) = dir {
                    push(self, Action::NewFolder(d.to_path_buf()))
                }
            }
            (Key::Num1, true, _) => push(self, Action::SetView(ViewMode::Columns)),
            (Key::Num2, true, _) => push(self, Action::SetView(ViewMode::List)),
            (Key::Num3, true, _) => push(self, Action::SetView(ViewMode::Grid)),
            (Key::H, true, _) => self.settings.show_hidden = !self.settings.show_hidden,
            (Key::A, true, _) => self.select_all(),
            (Key::F2, ..) => {
                if let Some(p) = self.p.sel.single().cloned() {
                    push(self, Action::StartRename(p));
                }
            }
            (Key::Delete, false, false) => push(self, Action::Delete(false)),
            (Key::Backspace, ..) => push(self, Action::Up),
            (Key::Tab, false, false) if self.is_split() => {
                let other = 1 - self.tabs[self.active_tab].active;
                self.focus_pane(other);
            }
            (Key::Space, false, false) => self.settings.show_preview = !self.settings.show_preview,
            (Key::Escape, ..) => {
                if !self.p.search_text.is_empty() {
                    self.p.search_text.clear();
                } else {
                    self.p.sel.clear();
                }
            }
            (Key::Enter, ..) => {
                let sel = self.selected_paths();
                if sel.len() == 1 {
                    let is_dir = sel[0].is_dir();
                    if is_dir && self.settings.view_mode == ViewMode::Columns && matches!(self.p.loc, Location::Dir(_)) {
                        push(self, Action::Focus { dir: sel[0].clone(), item: None });
                    } else {
                        push(self, Action::OpenEntry(sel[0].clone(), is_dir));
                    }
                } else {
                    for p in sel {
                        if p.is_file() {
                            push(self, Action::OpenEntry(p, false));
                        }
                    }
                }
            }
            (Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End, false, _) => {
                self.arrow(key, m.shift)
            }
            _ => {}
        }
    }

    /// Ordered paths of the listing the keyboard acts on.
    pub fn active_order(&mut self) -> Vec<(PathBuf, bool)> {
        let (entries, order) = match &self.p.loc {
            Location::Dir(d) => {
                let d = d.clone();
                let (e, o, _, _) = self.listing(&d, true);
                (e, o)
            }
            Location::Recents => {
                let key = self.order_key(false);
                match &mut self.recents {
                    Some(r) => (r.entries.clone(), r.ordered(&key)),
                    None => return Vec::new(),
                }
            }
            Location::Search { .. } => {
                let key = self.order_key(false);
                match &mut self.p.search {
                    Some(s) => (s.results.entries.clone(), s.results.ordered(&key)),
                    None => return Vec::new(),
                }
            }
            Location::RecycleBin => {
                let key = self.order_key(false);
                match &mut self.recycle_list {
                    Some(r) => (r.entries.clone(), r.ordered(&key)),
                    None => return Vec::new(),
                }
            }
            Location::Overview => return Vec::new(),
        };
        order.iter().map(|&i| (entries[i as usize].path.clone(), entries[i as usize].is_dir)).collect()
    }

    fn select_all(&mut self) {
        let order = self.active_order();
        self.p.sel.replace(order.into_iter().map(|(p, _)| p).collect());
    }

    fn arrow(&mut self, key: Key, shift: bool) {
        let order = self.active_order();
        let columns = self.settings.view_mode == ViewMode::Columns && matches!(self.p.loc, Location::Dir(_));
        let grid = self.settings.view_mode == ViewMode::Grid;
        let dir = self.current_dir();

        if columns {
            match key {
                Key::ArrowRight => {
                    if let Some(p) = self.p.sel.single().cloned().filter(|p| p.is_dir()) {
                        let (e, o, _, _) = self.listing(&p, false);
                        let first = o.first().map(|&i| e[i as usize].path.clone());
                        self.actions.push(Action::Focus { dir: p, item: first });
                    }
                    return;
                }
                Key::ArrowLeft => {
                    if let Some(d) = dir {
                        if let Some(parent) = d.parent() {
                            if !crate::util::is_ancestor_or_self(&self.p.col_root, parent) {
                                self.p.col_root = parent.to_path_buf();
                            }
                            self.actions.push(Action::Focus { dir: parent.to_path_buf(), item: Some(d.clone()) });
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        if order.is_empty() {
            return;
        }
        let cur = self.p.sel.cursor.as_ref().and_then(|c| order.iter().position(|(p, _)| p == c));
        let step: isize = if grid { self.p.grid_cols.max(1) as isize } else { 1 };
        let n = order.len() as isize;
        let next = match (key, cur) {
            (Key::Home, _) => 0,
            (Key::End, _) => n - 1,
            (_, None) => 0,
            (Key::ArrowDown, Some(c)) => (c as isize + step).min(n - 1),
            (Key::ArrowUp, Some(c)) => (c as isize - step).max(0),
            (Key::ArrowRight, Some(c)) if grid => (c as isize + 1).min(n - 1),
            (Key::ArrowLeft, Some(c)) if grid => (c as isize - 1).max(0),
            (Key::ArrowRight, Some(c)) => {
                // List view: enter folder.
                if order[c].1 {
                    self.actions.push(Action::OpenEntry(order[c].0.clone(), true));
                }
                return;
            }
            (Key::ArrowLeft, Some(_)) => {
                self.actions.push(Action::Up);
                return;
            }
            _ => return,
        } as usize;
        let target = order[next].0.clone();
        if shift {
            let paths: Vec<PathBuf> = order.iter().map(|(p, _)| p.clone()).collect();
            self.click_item(&target, &paths, Modifiers::SHIFT);
        } else {
            self.p.sel.only(&target);
        }
        self.p.scroll_to_cursor = true;
    }

    fn typeahead(&mut self, t: &str) {
        if t.trim().is_empty() {
            return;
        }
        if self.typeahead.1.elapsed() > Duration::from_millis(900) {
            self.typeahead.0.clear();
        }
        self.typeahead.0.push_str(&t.to_lowercase());
        self.typeahead.1 = Instant::now();
        let prefix = self.typeahead.0.clone();
        let order = self.active_order();
        if let Some((p, _)) = order.iter().find(|(p, _)| crate::util::display_name(p).to_lowercase().starts_with(&prefix)) {
            self.p.sel.only(p);
            self.p.scroll_to_cursor = true;
        }
    }

    // -----------------------------------------------------------------------
    // Frame

    fn sync_style(&mut self, ctx: &egui::Context) {
        let pal = Palette::from_settings(&self.settings);
        let key = (pal.clone(), self.settings.font_size.to_bits());
        if self.style_key.as_ref() != Some(&key) {
            theme::apply_style(ctx, &pal, &self.settings);
            self.pal = pal;
            self.ty = Type { base: self.settings.font_size };
            self.style_key = Some(key);
        }
        let fk = (self.settings.ui_font.clone(), self.settings.mono_font.clone());
        if self.fonts_key.as_ref() != Some(&fk) {
            crate::fonts::apply(ctx, &fk.0, &fk.1);
            self.preview.invalidate_layout();
            self.fonts_key = Some(fk);
        }
        // Interface scale: the setting drives the zoom; Ctrl+= / Ctrl+- / Ctrl+0
        // (egui's keyboard zoom) write back into the setting.
        let want = self.settings.ui_scale.clamp(0.5, 2.5);
        if (want - self.applied_zoom).abs() > 1e-3 {
            ctx.set_zoom_factor(want);
            self.applied_zoom = want;
        } else {
            let z = ctx.zoom_factor();
            if (z - self.applied_zoom).abs() > 1e-3 {
                self.settings.ui_scale = z.clamp(0.5, 2.5);
                self.applied_zoom = z;
            }
        }
        let bk = (self.settings.backdrop, self.pal.dark);
        if self.backdrop_key != Some(bk) && self.hwnd != Hwnd::default() {
            shell::apply_backdrop(self.hwnd, bk.0, bk.1);
            self.backdrop_key = Some(bk);
        }
    }

    fn persist(&mut self, ctx: &egui::Context) {
        let (maximized, size) = ctx.input(|i| (i.viewport().maximized.unwrap_or(false), i.viewport().inner_rect.map(|r| r.size())));
        self.settings.maximized = maximized;
        if !maximized {
            if let Some(s) = size {
                self.settings.window_size = [s.x.round(), s.y.round()];
            }
        }
        let session = self.session();
        if session != self.settings.session {
            self.settings.session = session;
        }
        self.settings.session_active = self.active_tab;
        if self.settings != self.saved {
            let since = *self.dirty_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_millis(600) {
                self.settings.save();
                self.saved = self.settings.clone();
                self.dirty_since = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(650));
            }
        }
    }

    fn top_bar(&mut self, ui: &mut Ui, rect: Rect, sidebar_shown: bool) {
        let pal = self.pal.clone();
        let ty = self.ty;
        let ctx = ui.ctx().clone();

        // Background drag area first, so buttons on top win hit-testing.
        let bg = ui.interact(rect, Id::unique("topbar-drag"), Sense::click_and_drag());
        if bg.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if bg.double_clicked() {
            let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
        }

        let mut ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(sp::S1, sp::S1)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        ui.spacing_mut().item_spacing.x = sp::HALF;

        if !sidebar_shown {
            if widgets::icon_button(&mut ui, &pal, Icon::SidebarLeft, "Mostrar barra lateral", false).clicked() {
                self.settings.show_sidebar = true;
            }
            ui.add_space(sp::HALF);
        }
        let (cb, cf) = (self.can_back(), self.can_forward());
        if widgets::icon_button_sized(&mut ui, &pal, Icon::AngleLeft, "Voltar (Alt+←)", false, cb).clicked() {
            self.actions.push(Action::Back);
        }
        if widgets::icon_button_sized(&mut ui, &pal, Icon::AngleRight, "Avançar (Alt+→)", false, cf).clicked() {
            self.actions.push(Action::Forward);
        }
        ui.add_space(sp::S1);

        // Title / path editor
        let right_w = 32.0 * 3.0 + 4.0 * 2.0 + sp::S2 + 32.0 * 5.0 + 12.0 + 104.0 + sp::S2;
        let title_w = (ui.available_width() - right_w).max(120.0);
        if let Some(text) = &mut self.p.path_edit {
            let id = Id::unique("path-edit");
            let resp = ui.add_sized(
                vec2(title_w.min(640.0), sp::S4),
                egui::TextEdit::singleline(text)
                    .id(id)
                    .font(ty.body())
                    .margin(egui::Margin::symmetric(sp::S1 as i8, sp::HALF as i8))
                    .align(egui::Align2::LEFT_CENTER),
            );
            if !resp.has_focus() && !resp.lost_focus() {
                resp.request_focus();
            }
            if resp.lost_focus() {
                // Consume Enter so the key handler doesn't also open the selection.
                let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                let target = PathBuf::from(text.trim());
                self.p.path_edit = None;
                if enter {
                    if target.is_dir() {
                        self.actions.push(Action::Navigate(Location::Dir(target)));
                    } else if target.is_file() {
                        self.actions.push(Action::OpenEntry(target, false));
                    } else {
                        self.toast("Caminho não encontrado", true);
                    }
                }
            }
        } else {
            let title = self.p.loc.title();
            let (r, resp) = ui.allocate_exact_size(vec2(title_w, sp::S4), Sense::click());
            let g = widgets::galley_trunc(ui.painter(), &title, ty.title(), pal.text, title_w);
            let tr = Rect::from_min_size(pos2(r.min.x, r.center().y - g.size().y / 2.0), g.size());
            ui.painter().galley(tr.min, g, pal.text);
            let over_title = ui.rect_contains_pointer(tr.expand(4.0));
            if resp.double_clicked() || (resp.clicked() && over_title && matches!(self.p.loc, Location::Dir(_))) {
                if let Some(d) = self.current_dir() {
                    self.p.path_edit = Some(d.display().to_string());
                }
            } else if resp.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            if over_title && matches!(self.p.loc, Location::Dir(_)) {
                ui.ctx().set_cursor_icon(CursorIcon::Text);
            }
        }

        // Right side
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = sp::HALF;
            let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            if widgets::window_button(ui, &pal, WinButton::Close).clicked() {
                if let Some(editor) = &mut self.preview.editor {
                    editor.request_cancel();
                } else {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            let mk = if max { WinButton::Restore } else { WinButton::Maximize };
            if widgets::window_button(ui, &pal, mk).clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
            }
            if widgets::window_button(ui, &pal, WinButton::Minimize).clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                self.trim_memory();
                self.minimized = true;
            }
            ui.add_space(sp::S1);
            let (sr, _) = ui.allocate_exact_size(vec2(1.0, sp::S3), Sense::hover());
            widgets::hairline(ui.painter(), sr.center_top(), sr.center_bottom(), pal.separator);
            ui.add_space(sp::S1);

            let more = widgets::icon_button(ui, &pal, Icon::MoreH, "Mais opções", false);
            self.more_menu(&more);
            let sort = widgets::icon_button(ui, &pal, Icon::Sort, "Ordenar", false);
            self.sort_menu(&sort);
            if let Some(d) = self.current_dir() {
                if widgets::icon_button(ui, &pal, Icon::FolderAdd, "Nova pasta (Ctrl+Shift+N)", false).clicked() {
                    self.actions.push(Action::NewFolder(d));
                }
            }
            if widgets::icon_button(ui, &pal, Icon::RowHorizontal, "Painel duplo (Ctrl+D)", self.is_split()).clicked() {
                self.actions.push(Action::ToggleSplit);
            }
            if widgets::icon_button(ui, &pal, Icon::SidebarRight, "Painel de visualização (Espaço)", self.settings.show_preview)
                .clicked()
            {
                if let Some(editor) = &mut self.preview.editor {
                    editor.request_cancel();
                } else {
                    self.settings.show_preview = !self.settings.show_preview;
                }
            }
            ui.add_space(sp::HALF);
            let modes = [(Icon::Grid5, "Colunas (Ctrl+1)"), (Icon::List3, "Lista (Ctrl+2)"), (Icon::Grid, "Grade (Ctrl+3)")];
            let cur = match self.settings.view_mode {
                ViewMode::Columns => 0,
                ViewMode::List => 1,
                ViewMode::Grid => 2,
            };
            // right_to_left layout: allocate the whole control at once.
            ui.allocate_ui_with_layout(vec2(104.0, sp::S4), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if let Some(i) = widgets::segmented_icons(ui, &pal, &modes, cur) {
                    self.actions.push(Action::SetView([ViewMode::Columns, ViewMode::List, ViewMode::Grid][i]));
                }
            });
        });
    }

    fn sort_menu(&mut self, button: &egui::Response) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let mut chosen = None;
        let mut toggle_ff = false;
        let mut set_desc = None;
        egui::Popup::menu(button).show(|ui| {
            widgets::prepare_menu(ui);
            widgets::menu_header(ui, &pal, ty, "Ordenar por");
            for (k, label) in [(SortKey::Name, "Nome"), (SortKey::Modified, "Data de modificação"), (SortKey::Kind, "Tipo"), (SortKey::Size, "Tamanho")] {
                if widgets::menu_check(ui, &pal, ty, label, self.settings.sort_key == k).clicked() {
                    chosen = Some(k);
                }
            }
            widgets::menu_separator(ui, &pal);
            if widgets::menu_check(ui, &pal, ty, "Crescente", !self.settings.sort_desc).clicked() {
                set_desc = Some(false);
            }
            if widgets::menu_check(ui, &pal, ty, "Decrescente", self.settings.sort_desc).clicked() {
                set_desc = Some(true);
            }
            widgets::menu_separator(ui, &pal);
            if widgets::menu_check(ui, &pal, ty, "Pastas primeiro", self.settings.folders_first).clicked() {
                toggle_ff = true;
            }
        });
        if let Some(k) = chosen {
            self.settings.sort_key = k;
        }
        if let Some(d) = set_desc {
            self.settings.sort_desc = d;
        }
        if toggle_ff {
            self.settings.folders_first = !self.settings.folders_first;
        }
    }

    fn more_menu(&mut self, button: &egui::Response) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let dir = self.current_dir();
        let mut acts = Vec::new();
        let mut toggle_hidden = false;
        let mut toggle_protected = false;
        let mut toggle_ext = false;
        egui::Popup::menu(button).show(|ui| {
            widgets::prepare_menu(ui);
            if let Some(d) = &dir {
                if widgets::menu_item(ui, &pal, ty, Some(Icon::FolderAdd.into()), "Nova pasta", "Ctrl+Shift+N", false).clicked() {
                    acts.push(Action::NewFolder(d.clone()));
                }
                if widgets::menu_item(ui, &pal, ty, Some(Icon::FilePlus.into()), "Novo arquivo de texto", "", false).clicked() {
                    acts.push(Action::NewFile(d.clone()));
                }
                if shell::clipboard_has_files()
                    && widgets::menu_item(ui, &pal, ty, Some(Icon::Clipboard.into()), "Colar", "Ctrl+V", false).clicked()
                {
                    acts.push(Action::Paste(d.clone()));
                }
                widgets::menu_separator(ui, &pal);
                if widgets::menu_item(ui, &pal, ty, Some(Icon::TerminalSquare.into()), "Abrir no Terminal", "", false).clicked() {
                    acts.push(Action::Terminal(d.clone()));
                }
                if widgets::menu_item(ui, &pal, ty, Some(Icon::ArrowUpRightSquare.into()), "Abrir no Explorador", "", false).clicked() {
                    acts.push(Action::ShowInExplorer(d.clone()));
                }
                if self.settings.favorites.contains(d) {
                    if widgets::menu_item(ui, &pal, ty, Some(Icon::Pin.into()), "Desafixar da barra lateral", "", false).clicked() {
                        acts.push(Action::RemoveFavorite(d.clone()));
                    }
                } else if widgets::menu_item(ui, &pal, ty, Some(Icon::Pin.into()), "Fixar na barra lateral", "", false).clicked() {
                    acts.push(Action::AddFavorite(d.clone()));
                }
                widgets::menu_separator(ui, &pal);
            }
            if self.p.loc == Location::Recents {
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Brush.into()), "Limpar recentes…", "", true).clicked() {
                    acts.push(Action::AskClearRecents);
                }
                widgets::menu_separator(ui, &pal);
            }
            if widgets::menu_item(ui, &pal, ty, Some(Icon::Plus.into()), "Nova aba", "Ctrl+T", false).clicked() {
                acts.push(Action::NewTab(Location::Dir(dir.clone().unwrap_or_else(|| self.places.home.clone()))));
            }
            if widgets::menu_check(ui, &pal, ty, "Painel duplo", self.is_split()).clicked() {
                acts.push(Action::ToggleSplit);
            }
            if widgets::menu_item(ui, &pal, ty, Some(Icon::Airdrop.into()), "Transferência local…", "", false).clicked() {
                acts.push(Action::OpenLan);
            }
            if widgets::menu_item(ui, &pal, ty, Some(Icon::HardDrive.into()), "Gerenciador de partições…", "", false).clicked() {
                acts.push(Action::OpenDisks);
            }
            widgets::menu_separator(ui, &pal);
            if widgets::menu_check(ui, &pal, ty, "Mostrar itens ocultos", self.settings.show_hidden).clicked() {
                toggle_hidden = true;
            }
            if self.settings.show_hidden
                && widgets::menu_check_indented(ui, &pal, ty, "Ocultar arquivos do sistema", self.settings.hide_protected, sp::S3)
                    .on_hover_text("Arquivos protegidos do sistema operacional (recomendado)")
                    .clicked()
            {
                toggle_protected = true;
            }
            if widgets::menu_check(ui, &pal, ty, "Mostrar extensões", self.settings.show_extensions).clicked() {
                toggle_ext = true;
            }
            widgets::menu_separator(ui, &pal);
            if widgets::menu_item(ui, &pal, ty, Some(Icon::Refresh.into()), "Atualizar", "F5", false).clicked() {
                acts.push(Action::Refresh);
            }
            if widgets::menu_item(ui, &pal, ty, Some(Icon::Setting2.into()), "Configurações", "Ctrl+,", false).clicked() {
                acts.push(Action::OpenSettings);
            }
        });
        if toggle_hidden {
            self.settings.show_hidden = !self.settings.show_hidden;
        }
        if toggle_protected {
            self.settings.hide_protected = !self.settings.hide_protected;
        }
        if toggle_ext {
            self.settings.show_extensions = !self.settings.show_extensions;
        }
        self.actions.extend(acts);
    }

    fn resize_edges(&mut self, ui: &mut Ui, full: Rect) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)) {
            return;
        }
        let e = sp::RESIZE_EDGE;
        let c = e * 2.0;
        let zones = [
            (Rect::from_min_max(full.min, pos2(full.min.x + c, full.min.y + c)), ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
            (Rect::from_min_max(pos2(full.max.x - c, full.min.y), pos2(full.max.x, full.min.y + c)), ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
            (Rect::from_min_max(pos2(full.min.x, full.max.y - c), pos2(full.min.x + c, full.max.y)), ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
            (Rect::from_min_max(full.max - vec2(c, c), full.max), ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
            (Rect::from_min_max(full.min, pos2(full.max.x, full.min.y + e)), ResizeDirection::North, CursorIcon::ResizeVertical),
            (Rect::from_min_max(pos2(full.min.x, full.max.y - e), full.max), ResizeDirection::South, CursorIcon::ResizeVertical),
            (Rect::from_min_max(full.min, pos2(full.min.x + e, full.max.y)), ResizeDirection::West, CursorIcon::ResizeHorizontal),
            (Rect::from_min_max(pos2(full.max.x - e, full.min.y), full.max), ResizeDirection::East, CursorIcon::ResizeHorizontal),
        ];
        for (i, (r, dir, cursor)) in zones.into_iter().enumerate() {
            let resp = ui.interact(r, Id::unique(("resize", i)), Sense::drag());
            if resp.hovered() || resp.dragged() {
                ctx.set_cursor_icon(cursor);
            }
            if resp.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    }

    fn overlays(&mut self, ctx: &egui::Context) {
        let pal = self.pal.clone();
        let ty = self.ty;

        // Confirmation dialog
        if let Some(c) = &self.confirm {
            let mut result = None;
            let modal = egui::Modal::new(Id::unique("confirm"))
                .backdrop_color(Color32::from_black_alpha(if pal.dark { 110 } else { 60 }))
                .frame(egui::Frame::new().fill(pal.elevated).corner_radius(cr(sp::R_XL)).inner_margin(sp::S3 as i8).stroke(Stroke::new(1.0, pal.elevated_border)))
                .show(ctx, |ui| {
                    ui.set_width(400.0);
                    ui.spacing_mut().item_spacing.y = sp::S1;
                    ui.label(egui::RichText::new(&c.title).font(ty.title()).color(pal.text));
                    ui.label(egui::RichText::new(&c.body).font(ty.body()).color(pal.text_2));
                    ui.add_space(sp::S2);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::button(ui, &pal, ty, &c.ok, true, c.danger).clicked() {
                            result = Some(true);
                        }
                        if widgets::button(ui, &pal, ty, "Cancelar", false, false).clicked() {
                            result = Some(false);
                        }
                    });
                    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                        result = Some(true);
                    }
                });
            if modal.should_close() && result.is_none() {
                result = Some(false);
            }
            if let Some(ok) = result {
                let c = self.confirm.take().unwrap();
                if ok {
                    self.run_pending(c.action);
                }
            }
        }

        if self.props.is_some() {
            self.properties_window(ctx);
        }
        if self.folder_pick.is_some() {
            self.folder_picker(ctx);
        } else if self.icon_pick.is_some() {
            self.icon_picker(ctx);
        }
        if self.drive_rename.is_some() {
            self.drive_rename_dialog(ctx);
        }
        self.job_cards(ctx);
        self.update_card(ctx);
        if self.settings_open {
            crate::settings_ui::show(self, ctx);
        }
        if self.lan_open {
            crate::lan_ui::panel(self, ctx);
        }
        if self.disk_open {
            crate::disk_ui::panel(self, ctx);
        }
        if self.lan.running() {
            crate::lan_ui::approvals(self, ctx);
        }

        // Toasts
        if !self.toasts.is_empty() {
            let area = self.content_rect;
            let mut y = area.max.y - sp::STATUS_H - sp::S2;
            let toasts: Vec<(String, bool, f32)> =
                self.toasts.iter().rev().take(3).map(|t| (t.text.clone(), t.error, t.at.elapsed().as_secs_f32())).collect();
            for (i, (text, error, age)) in toasts.into_iter().enumerate() {
                let alpha = ((4.2 - age) / 0.3).clamp(0.0, 1.0) * (age / 0.12).clamp(0.0, 1.0);
                egui::Area::new(Id::unique(("toast", i)))
                    .order(egui::Order::Tooltip)
                    .fixed_pos(pos2(area.center().x, y))
                    .pivot(Align2::CENTER_BOTTOM)
                    .interactable(false)
                    .show(ctx, |ui| {
                        ui.set_opacity(alpha);
                        egui::Frame::new()
                            .fill(pal.elevated)
                            .stroke(Stroke::new(1.0, pal.elevated_border))
                            .corner_radius(cr(sp::R_MD))
                            .inner_margin(egui::Margin::symmetric(sp::S2 as i8, sp::S1 as i8))
                            .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: pal.shadow })
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(sp::ICON), Sense::hover());
                                    let (ic, col) = if error { (Icon::InfoCircle, pal.danger) } else { (Icon::Check, pal.accent) };
                                    icons::paint(ui.painter(), ic, r, col);
                                    ui.label(egui::RichText::new(text).font(ty.body()).color(pal.text));
                                });
                            });
                    });
                y -= sp::S6;
                ctx.request_repaint();
            }
        }

        // Files dragged in from Explorer.
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering && self.current_dir().is_some() {
            let r = self.content_rect.shrink(sp::S1);
            let layer = egui::LayerId::new(egui::Order::Foreground, Id::unique("drop-overlay"));
            let p = ctx.layer_painter(layer);
            p.rect_filled(r, cr(sp::R_LG), pal.accent.gamma_multiply(0.12));
            p.rect_stroke(r, cr(sp::R_LG), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
            p.text(r.center(), Align2::CENTER_CENTER, "Solte para copiar aqui (Shift para mover)", ty.title(), pal.text);
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            let mv = ctx.input(|i| i.modifiers.shift);
            self.actions.push(Action::ExternalDrop(dropped, mv));
        }

        // Internal drag label.
        if self.drag.active {
            if let Some(pos) = ctx.pointer_hover_pos() {
                let n = self.drag.paths.len();
                let label = if n == 1 { crate::util::display_name(&self.drag.paths[0]) } else { format!("{n} itens") };
                let copy = ctx.input(|i| i.modifiers.ctrl);
                let verb = match (&self.drag.target, copy) {
                    (Some(_), true) => "Copiar: ",
                    (Some(_), false) => "Mover: ",
                    _ => "",
                };
                egui::Area::new(Id::unique("drag-label"))
                    .order(egui::Order::Tooltip)
                    .fixed_pos(pos + vec2(sp::S2, sp::S2))
                    .interactable(false)
                    .show(ctx, |ui| {
                        egui::Frame::new()
                            .fill(pal.accent)
                            .corner_radius(cr(sp::R_MD))
                            .inner_margin(egui::Margin::symmetric(sp::S1 as i8, sp::HALF as i8))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(format!("{verb}{label}")).font(ty.small()).color(Color32::WHITE));
                            });
                    });
            }
        }
    }

    /// Finish an internal drag on pointer release.
    fn finish_drag(&mut self, ctx: &egui::Context) {
        if !self.drag.active {
            return;
        }
        // Leaving the window hands the drag to OLE, so items can be dropped
        // on Explorer, the desktop or any other app.
        let (down, pos) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos()));
        let window = ctx.content_rect().shrink(2.0);
        let outside = ctx.input(|i| !i.pointer.has_pointer()) || pos.is_some_and(|p| !window.contains(p));
        if down && outside {
            let paths = std::mem::take(&mut self.drag.paths);
            self.drag = DragState::default();
            self.last_pointer = pos.unwrap_or(Pos2::ZERO);
            self.release_pointer = true;
            let result = shell::drag_out(self.hwnd, &paths);
            let parents: HashSet<PathBuf> = paths.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
            for d in parents {
                self.refresh_dir(&d);
            }
            match result {
                Ok(shell::DragOutcome::Moved) => self.toast(format!("{} movido(s)", crate::util::format_count(paths.len(), "item", "itens")), false),
                Ok(shell::DragOutcome::Copied) => self.toast(format!("{} copiado(s)", crate::util::format_count(paths.len(), "item", "itens")), false),
                Ok(_) => {}
                Err(e) => self.toast(e, true),
            }
            ctx.request_repaint();
            return;
        }
        if ctx.input(|i| !i.pointer.any_down()) {
            if self.drag.pin {
                for p in std::mem::take(&mut self.drag.paths) {
                    if p.is_dir() {
                        self.actions.push(Action::AddFavorite(p));
                    }
                }
            } else if let Some(dest) = self.drag.target.take() {
                let copy = ctx.input(|i| i.modifiers.ctrl);
                let sources = std::mem::take(&mut self.drag.paths);
                self.actions.push(Action::DropMove { sources, dest, copy });
            }
            self.drag = DragState::default();
        } else {
            self.drag.target = None; // re-evaluated by drop targets next frame
            self.drag.pin = false;
            ctx.request_repaint();
        }
    }

    /// Drop-target bookkeeping for folders under the pointer.
    pub fn drop_target(&mut self, ui: &Ui, rect: Rect, folder: &Path) -> bool {
        if !self.drag.active || self.drag.paths.iter().any(|p| p == folder) {
            return false;
        }
        if ui.rect_contains_pointer(rect) {
            self.drag.target = Some(folder.to_path_buf());
            return true;
        }
        false
    }

    pub fn begin_drag(&mut self, path: &Path) {
        if !self.p.sel.contains(path) {
            self.p.sel.only(path);
        }
        self.drag.paths = self.selected_paths();
        self.drag.active = !self.drag.paths.is_empty();
    }
}

fn hwnd_of(cc: &eframe::CreationContext<'_>) -> Option<Hwnd> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(Hwnd(h.hwnd.get())),
        _ => None,
    }
}

/// Live (non-indexed) search: walk `root`, match names containing every term.
fn search_worker(root: PathBuf, query: String, cancel: Arc<AtomicBool>, tx: Sender<Vec<Entry>>, ctx: egui::Context) {
    let terms: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
    let mut stack = vec![root];
    let mut batch = Vec::new();
    let mut last = Instant::now();
    let mut total = 0usize;
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for de in rd.flatten() {
            let name = de.file_name().to_string_lossy().to_lowercase();
            let ft = de.file_type();
            let is_dir = ft.as_ref().map(|t| t.is_dir()).unwrap_or(false);
            let is_link = ft.as_ref().map(|t| t.is_symlink()).unwrap_or(false);
            if !terms.is_empty() && terms.iter().all(|q| name.contains(q.as_str())) {
                if let Some(e) = Entry::from_path(&de.path()) {
                    batch.push(e);
                    total += 1;
                }
            }
            if is_dir && !is_link {
                stack.push(de.path());
            }
        }
        if !batch.is_empty() && (last.elapsed() > Duration::from_millis(120) || batch.len() > 200) {
            if tx.send(std::mem::take(&mut batch)).is_err() {
                return;
            }
            ctx.request_repaint();
            last = Instant::now();
        }
        if total > 20_000 {
            break;
        }
    }
    let _ = tx.send(batch);
    ctx.request_repaint();
}

impl App {
    /// Progress cards for archive jobs (bottom-right, with cancel).
    fn job_cards(&mut self, ctx: &egui::Context) {
        if self.jobs.is_empty() {
            return;
        }
        let (pal, ty) = (self.pal.clone(), self.ty);
        let area = self.content_rect;
        let mut y = area.max.y - sp::STATUS_H - sp::S1;
        let mut asking: Option<(Arc<crate::jobs::Job>, crate::jobs::Conflict)> = None;
        for (i, job) in self.jobs.iter().enumerate() {
            if let Some(q) = job.question() {
                asking.get_or_insert((job.clone(), q));
            }
            // Quick jobs finish before a card would just flash.
            if job.started.elapsed() < Duration::from_millis(350) {
                ctx.request_repaint_after(Duration::from_millis(100));
                continue;
            }
            let resp = egui::Area::new(Id::unique(("job", i)))
                .order(egui::Order::Foreground)
                .fixed_pos(pos2(area.max.x - sp::S2, y))
                .pivot(Align2::RIGHT_BOTTOM)
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(pal.elevated)
                        .stroke(Stroke::new(1.0, pal.elevated_border))
                        .corner_radius(cr(sp::R_LG))
                        .inner_margin(egui::Margin::same(sp::S2 as i8))
                        .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: pal.shadow })
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            ui.spacing_mut().item_spacing = vec2(sp::S1, sp::S1);
                            let p = job.progress.load(Ordering::Relaxed);
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(sp::ICON), Sense::hover());
                                icons::paint(ui.painter(), job.icon, r, pal.accent);
                                let pct = if p == crate::jobs::UNKNOWN { String::new() } else { format!("  {}%", p / 10) };
                                let w = ui.available_width() - sp::S3;
                                let (tr, _) = ui.allocate_exact_size(vec2(w, sp::S2), Sense::hover());
                                widgets::text_left(ui.painter(), tr.left_center(), &format!("{}{pct}", job.label), ty.body(), pal.text, w);
                                if widgets::icon_button(ui, &pal, Icon::X, "Cancelar", false).clicked() {
                                    job.abort();
                                }
                            });
                            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
                            if p == crate::jobs::UNKNOWN {
                                // Indeterminate: a sliding segment.
                                ui.painter().rect_filled(bar, cr(2), pal.track);
                                let t = (ui.input(|i| i.time) * 0.8).fract() as f32;
                                let seg = bar.width() * 0.3;
                                let x = bar.min.x - seg + (bar.width() + seg) * t;
                                let r = egui::Rect::from_x_y_ranges(x.max(bar.min.x)..=(x + seg).min(bar.max.x), bar.y_range());
                                ui.painter().rect_filled(r, cr(2), pal.accent);
                            } else {
                                widgets::usage_bar(ui.painter(), bar, p as f32 / 1000.0, &pal, false);
                            }
                            // Copy/move details: item, counts, speed, time left.
                            let current = job.current.lock().unwrap().clone();
                            let (bd, bt) = (job.bytes_done.load(Ordering::Relaxed), job.bytes_total.load(Ordering::Relaxed));
                            let (id, it) = (job.items_done.load(Ordering::Relaxed), job.items_total.load(Ordering::Relaxed));
                            let w = ui.available_width();
                            if !current.is_empty() {
                                let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
                                widgets::text_left(ui.painter(), r.left_center(), &current, ty.small(), pal.text_2, w);
                            }
                            if it > 0 {
                                let secs = job.started.elapsed().as_secs_f64().max(0.001);
                                let speed = bd as f64 / secs;
                                let mut line = format!("{} de {}", crate::util::group_digits(id.min(it) as usize), crate::util::group_digits(it as usize));
                                if bt > 0 {
                                    line.push_str(&format!(" · {} de {}", crate::util::format_size(bd), crate::util::format_size(bt)));
                                } else {
                                    line.push_str(" itens");
                                }
                                if bt > 0 && secs > 1.0 && speed > 0.0 {
                                    line.push_str(&format!(" · {}/s", crate::util::format_size(speed as u64)));
                                    let left = (bt.saturating_sub(bd)) as f64 / speed;
                                    if left >= 1.0 {
                                        line.push_str(&format!(" · {}", eta(left)));
                                    }
                                }
                                let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
                                widgets::text_left(ui.painter(), r.left_center(), &line, ty.small(), pal.text_3, w);
                            }
                        });
                });
            y = resp.response.rect.min.y - sp::S1;
        }
        if let Some((job, q)) = asking {
            self.conflict_dialog(ctx, &job, &q);
        }
    }

    /// "Replace or skip?" for a running copy/move.
    fn conflict_dialog(&mut self, ctx: &egui::Context, job: &crate::jobs::Job, q: &crate::jobs::Conflict) {
        use crate::jobs::Choice;
        let (pal, ty) = (self.pal.clone(), self.ty);
        let all_id = Id::unique("conflict-all");
        let mut all = ctx.data(|d| d.get_temp::<bool>(all_id)).unwrap_or(false);
        let mut pick: Option<Choice> = None;
        let mut cancel = false;
        let modal = egui::Modal::new(Id::unique("nx-conflict"))
            .backdrop_color(Color32::from_black_alpha(if pal.dark { 110 } else { 60 }))
            .frame(
                egui::Frame::new()
                    .fill(pal.elevated)
                    .corner_radius(cr(sp::R_XL))
                    .inner_margin(sp::S3 as i8)
                    .stroke(Stroke::new(1.0, pal.elevated_border)),
            )
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.spacing_mut().item_spacing = vec2(sp::S1, sp::S1);
                ui.label(egui::RichText::new("Já existe um item com este nome").font(ty.title()).color(pal.text));
                ui.label(
                    egui::RichText::new(format!("“{}” já está em “{}”.", q.name, crate::util::display_name(&q.dest_dir)))
                        .font(ty.body())
                        .color(pal.text_2),
                );
                ui.add_space(sp::HALF);
                let side = |ui: &mut Ui, title: &str, s: &crate::jobs::Side| {
                    egui::Frame::new().fill(pal.input_bg).corner_radius(cr(sp::R_MD)).inner_margin(sp::S1 as i8 + 2).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new(title).font(ty.body_strong()).color(pal.text));
                        let when = s.modified.map(crate::util::format_date_long).unwrap_or_default();
                        ui.label(egui::RichText::new(format!("{} · modificado em {when}", crate::util::format_size(s.size))).font(ty.small()).color(pal.text_2));
                    });
                };
                side(ui, "Item que está chegando", &q.source);
                side(ui, "Item que já existe", &q.existing);
                ui.add_space(sp::HALF);
                crate::props::checkbox(ui, &pal, ty, "Fazer isso para todos os conflitos", &mut all);
                ui.add_space(sp::S1);
                ui.horizontal(|ui| {
                    if widgets::button(ui, &pal, ty, "Cancelar", false, false).clicked() {
                        cancel = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::button(ui, &pal, ty, "Substituir", true, false).clicked() {
                            pick = Some(Choice::Replace);
                        }
                        if widgets::button(ui, &pal, ty, "Manter ambos", false, false).clicked() {
                            pick = Some(Choice::KeepBoth);
                        }
                        if widgets::button(ui, &pal, ty, "Ignorar", false, false).clicked() {
                            pick = Some(Choice::Skip);
                        }
                    });
                });
            });
        ctx.data_mut(|d| d.insert_temp(all_id, all));
        if let Some(c) = pick {
            job.answer(c, all);
            ctx.data_mut(|d| d.remove::<bool>(all_id));
        } else if cancel || modal.should_close() {
            job.abort();
            ctx.data_mut(|d| d.remove::<bool>(all_id));
        }
    }
}

impl App {
    /// Install the downloaded update and restart into it.
    pub fn restart_to_update(&mut self, ctx: &egui::Context) {
        self.settings.save();
        match self.updater.apply(true) {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.toast(e, true),
        }
    }

    /// "Version x is ready" card, top right under the toolbar.
    fn update_card(&mut self, ctx: &egui::Context) {
        let crate::update::State::Ready { version, notes_url } = self.updater.state() else { return };
        if self.updater.dismissed.as_deref() == Some(version.as_str()) {
            return;
        }
        let (pal, ty) = (self.pal.clone(), self.ty);
        let area = self.content_rect;
        let mut restart = false;
        let mut later = false;
        egui::Area::new(Id::unique("update-card"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(area.max.x - sp::S2, area.min.y + sp::S2))
            .pivot(Align2::RIGHT_TOP)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(pal.elevated)
                    .stroke(Stroke::new(1.0, pal.elevated_border))
                    .corner_radius(cr(sp::R_LG))
                    .inner_margin(egui::Margin::same(sp::S2 as i8))
                    .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: pal.shadow })
                    .show(ui, |ui| {
                        ui.set_width(320.0);
                        ui.spacing_mut().item_spacing = vec2(sp::S1, sp::S1);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(sp::ICON), Sense::hover());
                            icons::paint(ui.painter(), Icon::Download, r, pal.accent);
                            ui.label(egui::RichText::new(format!("NeXFiles {version} está pronto")).font(ty.body_strong()).color(pal.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if widgets::icon_button(ui, &pal, Icon::X, "Depois", false).clicked() {
                                    later = true;
                                }
                            });
                        });
                        ui.label(
                            egui::RichText::new("A atualização já foi baixada. Reinicie para instalar agora, ou ela será instalada quando você fechar o app.")
                                .font(ty.small())
                                .color(pal.text_2),
                        );
                        ui.add_space(sp::HALF);
                        ui.horizontal(|ui| {
                            if widgets::button(ui, &pal, ty, "Reiniciar e atualizar", true, false).clicked() {
                                restart = true;
                            }
                            if widgets::button(ui, &pal, ty, "Novidades", false, false).clicked() {
                                shell::open_url(&notes_url);
                            }
                        });
                    });
            });
        if later {
            self.updater.dismissed = Some(version);
        }
        if restart {
            self.restart_to_update(ctx);
        }
    }
}

/// "~2 min restantes".
fn eta(secs: f64) -> String {
    let s = secs.round() as u64;
    if s < 60 {
        format!("{s} s restantes")
    } else if s < 3600 {
        format!("{} min restantes", s.div_ceil(60))
    } else {
        format!("{} h {} min restantes", s / 3600, (s % 3600) / 60)
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        self.sync_style(&ctx);
        let pal = self.pal.clone();

        let full = ctx.content_rect();
        ui.painter().rect_filled(full, 0, pal.window_bg);
        crate::fx::paint(ui.painter(), full, egui::CornerRadius::ZERO, &self.settings, &pal);

        let sidebar_shown = self.settings.show_sidebar && full.width() > 560.0;
        let sw = if sidebar_shown { self.settings.sidebar_width.clamp(184.0, 360.0) } else { 0.0 };
        let sidebar = Rect::from_min_max(full.min, pos2(full.min.x + sw, full.max.y));
        let main = Rect::from_min_max(pos2(sidebar.max.x, full.min.y), full.max);
        let topbar = Rect::from_min_max(main.min, pos2(main.max.x, main.min.y + sp::TOPBAR_H));
        let left = main.min.x + if sidebar_shown { 0.0 } else { sp::S1 };
        let show_tabs = self.tabs.len() > 1;
        let tabs_rect = Rect::from_min_max(pos2(left, topbar.max.y), pos2(main.max.x - sp::S1, topbar.max.y + if show_tabs { sp::TAB_H } else { 0.0 }));
        let content = Rect::from_min_max(
            pos2(left, tabs_rect.max.y + if show_tabs { sp::S1 } else { 0.0 }),
            pos2(main.max.x - sp::S1, main.max.y - sp::S1),
        );
        self.content_rect = content;

        self.top_bar(ui, topbar, sidebar_shown);
        if show_tabs {
            self.tab_bar(ui, tabs_rect);
        }
        if sidebar_shown {
            self.sidebar(ui, sidebar);
        }
        self.visible_dirs.clear();
        self.panes(ui, content);
        self.resize_edges(ui, full);
        self.overlays(&ctx);
        self.finish_drag(&ctx);
        if self.preview.editor.is_none() {
            self.handle_keys(&ctx);
        }
        self.apply_actions(&ctx);
        self.persist(&ctx);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // After an OLE drag-out the system ate the button release; give egui
        // one so its own drag state ends too.
        if self.release_pointer {
            self.release_pointer = false;
            raw.events.push(egui::Event::PointerButton {
                pos: self.last_pointer,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.settings.save();
        // A downloaded update the user didn't restart for goes in now.
        if self.settings.auto_update && self.updater.ready() {
            let _ = self.updater.apply(false);
        }
    }
}

/// Helper used by views: a fixed-size child ui.
pub fn child(ui: &mut Ui, rect: Rect) -> Ui {
    ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)))
}

#[allow(dead_code)]
pub fn dot(p: &egui::Painter, c: Pos2, color: Color32) {
    p.circle_filled(c, 4.0, color);
}

impl App {
    /// Safely remove a USB drive: leave it first so nothing of ours holds it open.
    /// Move every view off drive `letter` (before ejecting or formatting it).
    pub fn leave_drive(&mut self, letter: char) {
        let root = PathBuf::from(format!("{letter}:\\"));
        let on_drive = |loc: &Location| matches!(loc, Location::Dir(d) if d.starts_with(&root)) || matches!(loc, Location::Search { root: r, .. } if r.starts_with(&root));
        if on_drive(&self.p.loc) {
            self.navigate(Location::Overview);
        }
        for t in &mut self.tabs {
            for p in &mut t.panes {
                if on_drive(&p.loc) {
                    p.loc = Location::Overview;
                }
            }
        }
    }

    fn eject_drive(&mut self, letter: char, ctx: &egui::Context) {
        self.leave_drive(letter);
        {
            let mut e = self.ejecting.lock().unwrap();
            if e.contains(&letter) {
                return;
            }
            e.push(letter);
        }
        let (msgs, ejecting, ctx) = (self.drive_msgs.clone(), self.ejecting.clone(), ctx.clone());
        let name = self.drives.lock().unwrap().iter().find(|d| d.letter == letter).map(|d| d.title()).unwrap_or_else(|| format!("{letter}:"));
        std::thread::spawn(move || {
            // Let the views drop what they were reading from the drive.
            std::thread::sleep(Duration::from_millis(300));
            let r = crate::disk::win::eject(letter);
            msgs.lock().unwrap().push(match r {
                Ok(()) => (format!("{name} pode ser removido com segurança"), false),
                Err(e) => (e, true),
            });
            ejecting.lock().unwrap().retain(|&l| l != letter);
            ctx.request_repaint();
        });
    }

    fn drive_rename_dialog(&mut self, ctx: &egui::Context) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let Some((letter, mut text, max)) = self.drive_rename.clone() else { return };
        let mut result = None;
        let modal = egui::Modal::new(Id::unique("nx-drive-rename"))
            .backdrop_color(Color32::from_black_alpha(if pal.dark { 110 } else { 60 }))
            .frame(egui::Frame::new().fill(pal.elevated).corner_radius(cr(sp::R_XL)).inner_margin(sp::S3 as i8).stroke(Stroke::new(1.0, pal.elevated_border)))
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.spacing_mut().item_spacing.y = sp::S1;
                ui.label(egui::RichText::new(format!("Renomear a unidade {letter}:")).font(ty.title()).color(pal.text));
                ui.label(egui::RichText::new(format!("Até {max} caracteres.")).font(ty.caption()).color(pal.text_3));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .font(ty.body())
                        .text_color(pal.text)
                        .background_color(pal.input_bg)
                        .char_limit(max)
                        .margin(egui::Margin::symmetric(sp::S1 as i8, sp::HALF as i8))
                        .desired_width(f32::INFINITY),
                );
                if !r.has_focus() && !ui.memory(|m| m.focused().is_some()) {
                    r.request_focus();
                }
                ui.add_space(sp::S1);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::button(ui, &pal, ty, "Renomear", true, false).clicked() {
                        result = Some(true);
                    }
                    if widgets::button(ui, &pal, ty, "Cancelar", false, false).clicked() {
                        result = Some(false);
                    }
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    result = Some(true);
                }
            });
        if modal.should_close() && result.is_none() {
            result = Some(false);
        }
        match result {
            None => self.drive_rename = Some((letter, text, max)),
            Some(false) => self.drive_rename = None,
            Some(true) => {
                self.drive_rename = None;
                let name: String = text.trim().chars().take(max).collect();
                let (msgs, hwnd, ctx) = (self.drive_msgs.clone(), self.hwnd, ctx.clone());
                std::thread::spawn(move || {
                    let r = crate::disk::win::set_label(letter, &name, hwnd);
                    msgs.lock().unwrap().push(match r {
                        Ok(()) => (format!("Unidade {letter}: renomeada"), false),
                        Err(e) => (e, true),
                    });
                    ctx.request_repaint();
                });
            }
        }
    }
}

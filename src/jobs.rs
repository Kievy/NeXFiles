//! Background jobs shown as progress cards (extract, compress, copy, move,
//! delete), and the question a job can ask the user mid-way (name conflicts).

use crate::icons::Icon;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// `progress` value while the total is unknown.
pub const UNKNOWN: u32 = u32::MAX;

/// What to do when the destination already has an item with the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Replace,
    Skip,
    KeepBoth,
}

/// One side of a conflict, for the comparison in the dialog.
#[derive(Clone, Debug)]
pub struct Side {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub name: String,
    pub dest_dir: PathBuf,
    pub source: Side,
    pub existing: Side,
}

#[derive(Default)]
struct Ask {
    question: Option<Conflict>,
    answer: Option<(Choice, bool)>,
}

/// A running background job.
pub struct Job {
    pub label: String,
    pub icon: Icon,
    /// 0..=1000, or `UNKNOWN`.
    pub progress: AtomicU32,
    pub cancel: AtomicBool,
    pub done: AtomicBool,
    pub started: Instant,
    /// Transfer counters (copy/move); zero totals hide the detail line.
    pub bytes_done: AtomicU64,
    pub bytes_total: AtomicU64,
    pub items_done: AtomicU64,
    pub items_total: AtomicU64,
    /// Item being worked on.
    pub current: Mutex<String>,
    ask: Mutex<Ask>,
    cv: Condvar,
}

impl Job {
    pub fn new(label: String) -> Arc<Job> {
        Self::with_icon(label, Icon::FileZip)
    }

    pub fn with_icon(label: String, icon: Icon) -> Arc<Job> {
        Arc::new(Job {
            label,
            icon,
            progress: AtomicU32::new(UNKNOWN),
            cancel: AtomicBool::new(false),
            done: AtomicBool::new(false),
            started: Instant::now(),
            bytes_done: AtomicU64::new(0),
            bytes_total: AtomicU64::new(0),
            items_done: AtomicU64::new(0),
            items_total: AtomicU64::new(0),
            current: Mutex::new(String::new()),
            ask: Mutex::new(Ask::default()),
            cv: Condvar::new(),
        })
    }

    pub fn set(&self, done: u64, total: u64) {
        if total > 0 {
            self.progress.store(((done.min(total) as f64 / total as f64) * 1000.0) as u32, Ordering::Relaxed);
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn set_current(&self, name: &str) {
        let mut c = self.current.lock().unwrap();
        c.clear();
        c.push_str(name);
    }

    /// Ask the user (from the worker thread) and wait for the answer.
    /// `None` when the job was cancelled meanwhile.
    pub fn ask(&self, c: Conflict, ctx: &eframe::egui::Context) -> Option<(Choice, bool)> {
        let mut g = self.ask.lock().unwrap();
        g.question = Some(c);
        g.answer = None;
        ctx.request_repaint();
        loop {
            if let Some(a) = g.answer.take() {
                return Some(a);
            }
            if self.cancelled() {
                g.question = None;
                return None;
            }
            g = self.cv.wait_timeout(g, Duration::from_millis(200)).unwrap().0;
        }
    }

    /// The pending question, if any (UI thread).
    pub fn question(&self) -> Option<Conflict> {
        self.ask.lock().unwrap().question.clone()
    }

    pub fn answer(&self, choice: Choice, all: bool) {
        let mut g = self.ask.lock().unwrap();
        g.question = None;
        g.answer = Some((choice, all));
        self.cv.notify_all();
    }

    pub fn abort(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let mut g = self.ask.lock().unwrap();
        g.question = None;
        self.cv.notify_all();
    }
}

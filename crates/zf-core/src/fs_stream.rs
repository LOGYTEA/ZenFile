//! Bounded streaming directory enumeration.
//!
//! * A `sync_channel(6)` is the memory ceiling: a fast disk cannot outrun the UI.
//! * Each request carries a generation; stale batches are dropped on arrival.
//! * Batches are flushed at 100 items or 4 ms, whichever comes first, so a huge
//!   directory never produces a frame-time spike.
//! * `collect::<Vec<_>>()` over a directory is deliberately absent.

use crate::model::{drive_entry, Entry, MAX_ENTRIES};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;

const CHANNEL_CAP: usize = 6;
const BATCH_ITEMS: usize = 100;
const BATCH_FLUSH_MS: u64 = 4;

pub struct EnumEvent {
    pub tab_id: u64,
    pub generation: u64,
    pub batch: Vec<Entry>,
    pub done: bool,
    pub truncated: bool,
    pub error: Option<String>,
}

pub struct Enumerator {
    tx: SyncSender<EnumEvent>,
    pub rx: Receiver<EnumEvent>,
    next_gen: AtomicU64,
    cancels: HashMap<u64, (u64, Arc<AtomicBool>)>,
    pub active: HashMap<u64, u64>,
}

impl Enumerator {
    pub fn new() -> Self {
        let (tx, rx) = sync_channel(CHANNEL_CAP);
        Self {
            tx,
            rx,
            next_gen: AtomicU64::new(1),
            cancels: HashMap::new(),
            active: HashMap::new(),
        }
    }

    pub fn start(&mut self, tab_id: u64, path: PathBuf, show_hidden: bool, show_system: bool) -> u64 {
        if let Some((_, flag)) = self.cancels.get(&tab_id) {
            flag.store(true, Ordering::Relaxed);
        }
        let gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancels.insert(tab_id, (gen, cancel.clone()));
        self.active.insert(tab_id, gen);

        let tx = self.tx.clone();
        let work_path = path.clone();
        std::thread::Builder::new()
            .name(format!("zenfile-enum-{tab_id}"))
            .stack_size(256 * 1024)
            .spawn(move || {
                enumerate_worker(tab_id, gen, work_path, show_hidden, show_system, cancel, tx);
            })
            .ok();
        gen
    }

    pub fn is_current(&self, tab_id: u64, generation: u64) -> bool {
        self.active.get(&tab_id).copied().unwrap_or(0) == generation
    }

    pub fn has_active(&self) -> bool { !self.active.is_empty() }

    pub fn pump(&mut self, views: &mut [(&mut crate::model::DirView, u64)]) -> usize {
        let mut n = 0;
        while let Ok(mut ev) = self.rx.try_recv() {
            if !self.is_current(ev.tab_id, ev.generation) {
                continue; // stale generation: drop the batch on the floor
            }
            let hit = views.iter().position(|(v, id)| {
                *id == ev.tab_id && v.generation == ev.generation
            });
            let Some(pos) = hit else { continue; };
            let view = &mut views[pos].0;
            if !ev.batch.is_empty() {
                view.push_batch(std::mem::take(&mut ev.batch));
                n += 1;
            }
            if let Some(e) = ev.error.take() {
                view.error = Some(e);
            }
            if ev.truncated { view.truncated = true; }
            if ev.done {
                view.complete = true;
                view.dirty = true;
                self.active.remove(&ev.tab_id);
            }
        }
        n
    }
}

impl Default for Enumerator {
    fn default() -> Self {
        Self::new()
    }
}

fn enumerate_worker(
    tab_id: u64,
    generation: u64,
    path: PathBuf,
    show_hidden: bool,
    show_system: bool,
    cancel: Arc<AtomicBool>,
    tx: SyncSender<EnumEvent>,
) {
    let mut batch: Vec<Entry> = Vec::with_capacity(BATCH_ITEMS);
    let mut last_flush = std::time::Instant::now();
    let mut truncated = false;
    let mut error: Option<String> = None;

    let items: Box<dyn Iterator<Item = Entry>> = if crate::model::is_this_pc(&path) {
        Box::new(crate::model::list_drives().into_iter())
    } else if crate::model::is_network(&path) {
        error = Some("此设备没有可用的网络位置".into());
        Box::new(std::iter::empty())
    } else if crate::model::is_settings(&path) || crate::model::is_tasks(&path) {
        // The settings tab is a pure UI page; never touch the filesystem.
        Box::new(std::iter::empty())
    } else if crate::model::device_source(&path).is_some()
        || crate::model::archive_source(&path).is_some()
        || crate::model::reader_source(&path).is_some()
        || crate::model::is_recycle(&path)
    {
        // Virtual Shell pages have their own loaders in the host. A stray
        // Enumerator::start must never fall through to std::fs::read_dir on a
        // "::{ZENFILE-…}" string (that produced the red os error 3 banner
        // when navigating back inside an MTP phone).
        Box::new(std::iter::empty())
    } else {
        match std::fs::read_dir(&path) {
            // One metadata syscall per entry. The old path called
            // `de.metadata()` twice (hidden check + Entry::from_dir_entry),
            // which made large folders appear EMPTY for seconds while the
            // worker crawled the directory.
            Ok(rd) => Box::new(rd.filter_map(|r| {
                let de = r.ok()?;
                let md = de.metadata().ok();
                let attributes = md.as_ref()
                    .map(crate::model::attributes_from_metadata).unwrap_or(0);
                if !keep_entry(show_hidden, show_system, attributes) { return None; }
                let ft = de.file_type().ok()?;
                let (size, modified) = md
                    .map(|m| {
                        let t = m.modified().ok()
                            .and_then(|x| x.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64).unwrap_or(0);
                        (m.len(), t)
                    })
                    .unwrap_or((0, 0));
                let path = de.path();
                Some(Entry {
                    name: de.file_name().to_string_lossy().into_owned(),
                    is_dir: ft.is_dir(),
                    kind: crate::model::classify(&path, ft.is_dir()),
                    path, size, modified, attributes,
                })
            })),
            Err(e) => {
                error = Some(e.to_string());
                Box::new(std::iter::empty())
            }
        }
    };

    for (index, entry) in items.enumerate() {
        if cancel.load(Ordering::Relaxed) { return; }
        if index >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        batch.push(entry);
        if batch.len() >= BATCH_ITEMS || last_flush.elapsed().as_millis() as u64 >= BATCH_FLUSH_MS {
            let payload = std::mem::replace(&mut batch, Vec::with_capacity(BATCH_ITEMS));
            if tx.send(EnumEvent {
                tab_id,
                generation,
                batch: payload,
                done: false,
                truncated: false,
                error: None,
            }).is_err() {
                return;
            }
            last_flush = std::time::Instant::now();
        }
    }

    let _ = tx.send(EnumEvent {
        tab_id,
        generation,
        batch,
        done: true,
        truncated,
        error,
    });
}

/// 与资源管理器一致的两级显示开关：带 SYSTEM 属性的「受保护」条目只由
/// `show_system` 决定；仅带 HIDDEN 属性的普通隐藏条目只由 `show_hidden`
/// 决定。非 Windows 平台 attributes 恒为 0，任何开关都不过滤。
fn keep_entry(show_hidden: bool, show_system: bool, attributes: u32) -> bool {
    const ATTR_HIDDEN: u32 = 0x2;
    const ATTR_SYSTEM: u32 = 0x4;
    if !show_system && attributes & ATTR_SYSTEM != 0 { return false; }
    if !show_hidden && attributes & ATTR_SYSTEM == 0 && attributes & ATTR_HIDDEN != 0 {
        return false;
    }
    true
}

/// Cheap change signal for the currently open directories only. No recursive
/// watcher, no directory-size walk, no per-file event stream.
pub fn dir_stamp(path: &Path) -> Option<(u64, u64)> {
    if crate::model::is_virtual(path) {
        return None;
    }
    let m = std::fs::metadata(path).ok()?;
    let t = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some((m.len(), t))
}

/// Drive letter convenience for the "This PC" virtual folder icon.
#[allow(dead_code)]
pub fn drive_letter_entry(letter: char) -> Entry { drive_entry(letter) }

#[cfg(test)]
mod hidden_filter_tests {
    use super::keep_entry;

    const ARCHIVE: u32 = 0x20;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;

    #[test]
    fn plain_entries_are_never_filtered() {
        assert!(keep_entry(false, false, 0));
        assert!(keep_entry(false, false, ARCHIVE));
        assert!(keep_entry(true, true, ARCHIVE));
    }

    #[test]
    fn hidden_only_follows_the_hidden_toggle() {
        assert!(!keep_entry(false, false, HIDDEN | ARCHIVE));
        assert!(keep_entry(true, false, HIDDEN | ARCHIVE));
        // 「受保护」开关不影响纯隐藏条目：它仍是关的。
        assert!(!keep_entry(false, true, HIDDEN | ARCHIVE));
    }

    #[test]
    fn system_attributes_follow_the_protected_toggle_only() {
        // pagefile.sys 这类 Hidden+System 条目：关「受保护」必须隐藏，
        // 开「受保护」即显示——即使「显示隐藏的项目」仍是关的。
        assert!(!keep_entry(false, false, HIDDEN | SYSTEM | ARCHIVE));
        assert!(!keep_entry(true, false, HIDDEN | SYSTEM | ARCHIVE));
        assert!(keep_entry(false, true, HIDDEN | SYSTEM | ARCHIVE));
        // 只带 SYSTEM 不带 HIDDEN 的条目同样归「受保护」开关。
        assert!(!keep_entry(false, false, SYSTEM | ARCHIVE));
        assert!(keep_entry(false, true, SYSTEM | ARCHIVE));
    }
}

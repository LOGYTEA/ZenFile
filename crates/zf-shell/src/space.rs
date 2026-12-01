//! Disk / folder space analysis.
//!
//! A bounded background walk builds a real size tree; a squarified treemap
//! turns it into rectangles (the SpaceSniffer presentation). Everything in
//! this module is pure data + geometry so both the scanner and the layout can
//! be unit-tested without a window or a real volume.

use egui::{pos2, vec2, Rect};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Hard bounds keep a whole-volume scan from allocating without limit.
pub const MAX_NODES: usize = 60_000;
pub const MAX_DEPTH: usize = 12;
/// Rectangles drawn per level. The long tail is merged into one 其他 tile.
pub const MAX_TILES: usize = 42;

#[derive(Clone, Debug)]
pub struct SpaceNode {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub disk_size: u64,
    pub files: u64,
    pub dirs: u64,
    pub is_dir: bool,
    pub children: Vec<SpaceNode>,
}

impl SpaceNode {
    /// Find the node that represents `path`, used when drilling down.
    pub fn find(&self, path: &Path) -> Option<&SpaceNode> {
        if same_path(&self.path, path) { return Some(self); }
        for c in &self.children {
            if let Some(n) = c.find(path) { return Some(n); }
        }
        None
    }
}

/// `Path` equality on Windows is case-insensitive and separator tolerant.
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy()
        .trim_end_matches(['\\', '/']).replace('/', "\\").to_ascii_lowercase();
    norm(a) == norm(b)
}

#[derive(Clone, Debug, Default)]
pub struct ScanProgress {
    pub entries: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub current: String,
    pub done: bool,
    pub truncated: bool,
}

type ScanResultSlot = Arc<Mutex<Option<Result<Arc<SpaceNode>, String>>>>;

pub struct ScanHandle {
    /// Arc so the per-frame UI snapshot is O(1) even for a 60k-node tree.
    result: ScanResultSlot,
    progress: Arc<Mutex<ScanProgress>>,
    cancel: Arc<AtomicBool>,
}

impl ScanHandle {
    pub fn snapshot(&self) -> (Option<Result<Arc<SpaceNode>, String>>, ScanProgress) {
        let r = self.result.lock().ok().and_then(|g| g.clone());
        let p = self.progress.lock().map(|g| g.clone()).unwrap_or_default();
        (r, p)
    }
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }

    /// A finished tree reused from the App-level scan cache. No worker is
    /// spawned, so reopening an analysis window costs one Arc clone instead of
    /// walking the whole volume again.
    pub fn completed(root: Arc<SpaceNode>, progress: ScanProgress) -> ScanHandle {
        ScanHandle {
            result: Arc::new(Mutex::new(Some(Ok(root)))),
            progress: Arc::new(Mutex::new(progress)),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// State shared by the pool of directory walkers.
struct Shared {
    nodes: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<ScanProgress>>,
}

/// Per-thread budget. Progress is flushed in batches so a 60k-file volume does
/// not take a mutex (and allocate a path string) for every single entry.
struct Budget {
    shared: Arc<Shared>,
    pending_entries: u64,
    pending_bytes: u64,
}

impl Budget {
    fn new(shared: Arc<Shared>) -> Self {
        Budget { shared, pending_entries: 0, pending_bytes: 0 }
    }
    fn cancelled(&self) -> bool { self.shared.cancel.load(Ordering::Relaxed) }
    /// Reserve one node; false once the hard bound is reached.
    fn take_node(&self) -> bool {
        self.shared.nodes.fetch_add(1, Ordering::Relaxed) + 1 < MAX_NODES
    }
    fn tick(&mut self, bytes: u64, path: &Path) {
        self.pending_entries += 1;
        self.pending_bytes = self.pending_bytes.saturating_add(bytes);
        if self.pending_entries >= 64 {
            if let Ok(mut g) = self.shared.progress.lock() {
                g.entries += self.pending_entries;
                g.bytes = g.bytes.saturating_add(self.pending_bytes);
                g.current = path.to_string_lossy().into_owned();
            }
            self.pending_entries = 0;
            self.pending_bytes = 0;
        }
    }
    fn flush(&mut self) {
        if self.pending_entries == 0 { return; }
        if let Ok(mut g) = self.shared.progress.lock() {
            g.entries += self.pending_entries;
            g.bytes = g.bytes.saturating_add(self.pending_bytes);
        }
        self.pending_entries = 0;
        self.pending_bytes = 0;
    }
}

/// Kick off a bounded, parallel walk. A fresh Arc per scan means a slow old
/// worker can never overwrite the result of a newer one.
pub fn spawn_scan(path: PathBuf) -> ScanHandle {
    let result = Arc::new(Mutex::new(None));
    let progress = Arc::new(Mutex::new(ScanProgress::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (r2, p2, c2) = (result.clone(), progress.clone(), cancel.clone());
    let _ = std::thread::Builder::new()
        .name("zenfile-space".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let shared = Arc::new(Shared {
                nodes: Arc::new(AtomicUsize::new(0)),
                cancel: c2,
                progress: p2,
            });
            let cluster = cluster_size(&path);
            let mut outcome: Result<SpaceNode, String> = if path.is_dir() {
                walk_root(&path, cluster, &shared).map_err(|e| e.to_owned())
            } else {
                Err("目标不是文件夹或磁盘".to_owned())
            };
            if let Ok(st) = outcome.as_mut() { sort_owned(st); }
            let published = outcome.map(Arc::new);
            if let Ok(mut g) = r2.lock() { *g = Some(published); }
            if let Ok(mut g) = shared.progress.lock() {
                g.done = true;
                g.truncated = shared.nodes.load(Ordering::Relaxed) >= MAX_NODES;
            };
        });
    ScanHandle { result, progress, cancel }
}

/// The root level is enumerated once. Its immediate subdirectories are then
/// handed to a small worker pool (one thread per core, capped at 4), which is
/// the dominant cost on a volume with many top-level folders.
fn walk_root(path: &Path, cluster: u64, shared: &Arc<Shared>)
    -> Result<SpaceNode, &'static str>
{
    let name = path.file_name().map(|x| x.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let mut root = SpaceNode {
        name, path: path.to_path_buf(), size: 0, disk_size: 0,
        files: 0, dirs: 0, is_dir: true, children: Vec::new(),
    };
    if !Budget::new(shared.clone()).take_node() { return Err("已达到扫描上限"); }
    let rd = match std::fs::read_dir(path) {
        Ok(v) => v,
        Err(_) => return Ok(root),
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut local = Budget::new(shared.clone());
    for de in rd.flatten() {
        if local.cancelled() { return Err("扫描已取消"); }
        // DirEntry::metadata() reuses the WIN32_FIND_DATAW already fetched by
        // read_dir on Windows. The old code called symlink_metadata(path) for
        // every entry, doubling the syscalls on large volumes.
        let md = match de.metadata() { Ok(m) => m, Err(_) => continue };
        if is_reparse(&md) { continue; }
        let child_path = de.path();
        if md.is_dir() {
            dirs.push(child_path);
        } else if md.is_file() {
            if !local.take_node() { break; }
            let len = md.len();
            let allocated = allocated_size(len, cluster);
            root.size = root.size.saturating_add(len);
            root.disk_size = root.disk_size.saturating_add(allocated);
            root.files += 1;
            local.tick(len, &child_path);
            root.children.push(SpaceNode {
                name: child_path.file_name()
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(),
                path: child_path, size: len, disk_size: allocated,
                files: 1, dirs: 0, is_dir: false, children: Vec::new(),
            });
        }
    }
    local.flush();

    let queue: Arc<Mutex<std::collections::VecDeque<PathBuf>>> =
        Arc::new(Mutex::new(std::collections::VecDeque::from(dirs)));
    let collected: Arc<Mutex<Vec<SpaceNode>>> = Arc::new(Mutex::new(Vec::new()));
    let workers = queue.lock().map(|q| q.len()).unwrap_or(0).clamp(1, 4);
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let (q, out, s) = (queue.clone(), collected.clone(), shared.clone());
        let ok = std::thread::Builder::new()
            .name("zenfile-space-w".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let mut b = Budget::new(s);
                loop {
                    let next = q.lock().ok().and_then(|mut g| g.pop_front());
                    let Some(p) = next else { break; };
                    if b.cancelled() { break; }
                    if let Ok(child) = walk(&p, 1, cluster, &mut b) {
                        b.flush();
                        if let Ok(mut g) = out.lock() { g.push(child); }
                    }
                }
                b.flush();
            });
        if let Ok(h) = ok { handles.push(h); }
    }
    for h in handles { let _ = h.join(); }
    let children = collected.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
    for child in children {
        root.size = root.size.saturating_add(child.size);
        root.disk_size = root.disk_size.saturating_add(child.disk_size);
        root.files = root.files.saturating_add(child.files);
        root.dirs = root.dirs.saturating_add(child.dirs + 1);
        root.children.push(child);
    }
    Ok(root)
}

fn allocated_size(len: u64, cluster: u64) -> u64 {
    if cluster > 0 {
        (len.saturating_add(cluster - 1)).checked_div(cluster).unwrap_or(0).saturating_mul(cluster)
    } else { len }
}

/// Bytes per allocation unit for the volume containing `root`. Logical file
/// lengths are rounded up to this so the treemap reflects real disk usage.
#[cfg(windows)]
fn cluster_size(root: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceW;
    let w: Vec<u16> = root.as_os_str().encode_wide()
        .chain(std::iter::once(0)).collect();
    let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
    let ok = unsafe {
        GetDiskFreeSpaceW(w.as_ptr(), &mut spc, &mut bps, &mut free, &mut total)
    };
    if ok == 0 { 4096 } else { (spc as u64).saturating_mul(bps as u64).max(512) }
}

#[cfg(not(windows))]
fn cluster_size(_root: &Path) -> u64 { 4096 }

/// Reparse points (junctions / symlinks) must not be followed: a loop such as
/// `C:\Users\X\AppData\Local\Application Data` would otherwise never end.
#[cfg(windows)]
fn is_reparse(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse(md: &std::fs::Metadata) -> bool { md.file_type().is_symlink() }

fn walk(path: &Path, depth: usize, cluster: u64, b: &mut Budget)
    -> Result<SpaceNode, &'static str>
{
    if b.cancelled() { return Err("扫描已取消"); }
    if !b.take_node() { return Err("已达到扫描上限"); }
    let name = path.file_name().map(|x| x.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let mut node = SpaceNode {
        name, path: path.to_path_buf(), size: 0, disk_size: 0,
        files: 0, dirs: 0, is_dir: true, children: Vec::new(),
    };
    let rd = match std::fs::read_dir(path) {
        Ok(v) => v,
        Err(_) => return Ok(node),     // unreadable folder: an empty tile
    };
    for de in rd.flatten() {
        if b.cancelled() || b.shared.nodes.load(Ordering::Relaxed) >= MAX_NODES { break; }
        let md = match de.metadata() { Ok(m) => m, Err(_) => continue };
        if is_reparse(&md) { continue; }
        let child_path = de.path();
        if md.is_dir() && depth + 1 < MAX_DEPTH {
            if let Ok(child) = walk(&child_path, depth + 1, cluster, b) {
                node.size = node.size.saturating_add(child.size);
                node.disk_size = node.disk_size.saturating_add(child.disk_size);
                node.files = node.files.saturating_add(child.files);
                node.dirs = node.dirs.saturating_add(child.dirs + 1);
                node.children.push(child);
            }
        } else if md.is_file() {
            if !b.take_node() { break; }
            let len = md.len();
            let allocated = allocated_size(len, cluster);
            node.size = node.size.saturating_add(len);
            node.disk_size = node.disk_size.saturating_add(allocated);
            node.files += 1;
            b.tick(len, &child_path);
            // Only large files become their own tiles; the small-file tail is
            // merged by `prepare_children` so the treemap stays legible.
            node.children.push(SpaceNode {
                name: child_path.file_name()
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(),
                path: child_path, size: len, disk_size: allocated,
                files: 1, dirs: 0, is_dir: false, children: Vec::new(),
            });
        }
    }
    b.flush();
    Ok(node)
}

/// Sort every level by descending size. `walk` returns an owned tree, so the
/// caller invokes this on the root before publishing it.
pub fn sort_owned(node: &mut SpaceNode) {
    node.children.sort_by(|a, b| b.size.cmp(&a.size)
        .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
    for c in &mut node.children {
        if c.is_dir { sort_owned(c); }
    }
}

// ---------------------------------------------------------------------------
// Squarified treemap
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Tile {
    pub rect: Rect,
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub disk_size: u64,
    pub files: u64,
    pub dirs: u64,
    pub is_dir: bool,
    pub depth: usize,
    /// Share of the current zoom root (0..1).
    pub frac: f64,
}

struct Item<'a> {
    node: Option<&'a SpaceNode>,
    name: String,
    path: PathBuf,
    size: u64,
    disk_size: u64,
    files: u64,
    dirs: u64,
    is_dir: bool,
}

/// Keep the largest children and fold the long tail into one synthetic tile.
fn prepare_children<'a>(node: &'a SpaceNode, limit: usize) -> Vec<Item<'a>> {
    let mut kids: Vec<&SpaceNode> = node.children.iter()
        .filter(|c| c.size > 0).collect();
    kids.sort_by_key(|a| std::cmp::Reverse(a.size));
    let mut out: Vec<Item<'a>> = kids.iter().take(limit.saturating_sub(1))
        .map(|n| Item {
            node: Some(*n), name: n.name.clone(), path: n.path.clone(),
            size: n.size, disk_size: n.disk_size, files: n.files,
            dirs: n.dirs, is_dir: n.is_dir,
        }).collect();
    if kids.len() >= limit {
        let rest = &kids[limit.saturating_sub(1)..];
        let size = rest.iter().fold(0u64, |a, n| a.saturating_add(n.size));
        let disk = rest.iter().fold(0u64, |a, n| a.saturating_add(n.disk_size));
        let files = rest.iter().fold(0u64, |a, n| a.saturating_add(n.files));
        out.push(Item {
            node: None, name: format!("其他 {} 项", rest.len()),
            path: node.path.join("…"), size, disk_size: disk,
            files, dirs: 0, is_dir: true,
        });
    }
    out
}

fn worst(row: &[f64], short: f64) -> f64 {
    if row.is_empty() || short <= 0.0 { return f64::MAX; }
    let sum: f64 = row.iter().sum();
    if sum <= 0.0 { return f64::MAX; }
    let thickness = sum / short;
    let mut w = 1.0f64;
    for &a in row {
        if a <= 0.0 { continue; }
        let along = a / thickness;
        let ratio = (along / thickness).max(thickness / along);
        w = w.max(ratio);
    }
    w
}

/// Squarified layout: values (already sorted descending) -> disjoint rects.
pub fn squarify(values: &[f64], bounds: Rect) -> Vec<Rect> {
    let total: f64 = values.iter().sum();
    let mut out = Vec::with_capacity(values.len());
    if total <= 0.0 || bounds.width() < 2.0 || bounds.height() < 2.0 {
        return out;
    }
    let area = bounds.width() as f64 * bounds.height() as f64;
    let scale = area / total;
    let areas: Vec<f64> = values.iter().map(|v| (v * scale).max(0.0)).collect();
    let mut rem = bounds;
    let mut i = 0usize;
    while i < areas.len() {
        if rem.width() < 1.0 || rem.height() < 1.0 { break; }
        let horizontal = rem.width() >= rem.height();
        let short = if horizontal { rem.height() as f64 } else { rem.width() as f64 };
        let mut row = vec![areas[i]];
        let mut w = worst(&row, short);
        let mut j = i + 1;
        while j < areas.len() {
            let mut trial = row.clone();
            trial.push(areas[j]);
            let wt = worst(&trial, short);
            if wt <= w { row = trial; w = wt; j += 1; } else { break; }
        }
        let sum: f64 = row.iter().sum();
        let thickness = (sum / short.max(1e-6)) as f32;
        if horizontal {
            let tw = thickness.min(rem.width());
            let mut y = rem.top();
            for (k, &a) in row.iter().enumerate() {
                let h = if k + 1 == row.len() { rem.bottom() - y }
                        else { (a / tw.max(1e-6) as f64) as f32 };
                out.push(Rect::from_min_size(pos2(rem.left(), y), vec2(tw, h.max(0.0))));
                y += h.max(0.0);
            }
            rem = Rect::from_min_max(pos2((rem.left() + tw).min(rem.right()), rem.top()), rem.max);
        } else {
            let th = thickness.min(rem.height());
            let mut x = rem.left();
            for (k, &a) in row.iter().enumerate() {
                let ww = if k + 1 == row.len() { rem.right() - x }
                         else { (a / th.max(1e-6) as f64) as f32 };
                out.push(Rect::from_min_size(pos2(x, rem.top()), vec2(ww.max(0.0), th)));
                x += ww.max(0.0);
            }
            rem = Rect::from_min_max(pos2(rem.left(), (rem.top() + th).min(rem.bottom())), rem.max);
        }
        i = j;
    }
    out
}

/// Build the full tile list for a zoom root. Parents are pushed BEFORE their
/// children so the painter can draw containers first and nested boxes on top.
pub fn build_tiles(root: &SpaceNode, bounds: Rect, max_depth: usize) -> Vec<Tile> {
    let mut out = Vec::new();
    let total = root.size.max(1) as f64;
    layout_level(root, bounds, 0, max_depth, total, &mut out);
    out
}

fn layout_level(node: &SpaceNode, bounds: Rect, depth: usize, max_depth: usize,
                total: f64, out: &mut Vec<Tile>) {
    if depth >= max_depth || bounds.width() < 26.0 || bounds.height() < 26.0 { return; }
    let items = prepare_children(node, MAX_TILES);
    if items.is_empty() { return; }
    let values: Vec<f64> = items.iter().map(|i| i.size as f64).collect();
    let rects = squarify(&values, bounds);
    for (item, r0) in items.iter().zip(rects) {
        let r = r0.shrink(1.5);
        if r.width() < 2.0 || r.height() < 2.0 { continue; }
        out.push(Tile {
            rect: r, name: item.name.clone(), path: item.path.clone(),
            size: item.size, disk_size: item.disk_size,
            files: item.files, dirs: item.dirs, is_dir: item.is_dir,
            depth, frac: item.size as f64 / total,
        });
        if let Some(kid) = item.node {
            if kid.is_dir && depth + 1 < max_depth {
                // A 17 px header strip leaves room for the folder name and
                // keeps nested tiles visually inside their parent.
                let inner = Rect::from_min_max(
                    pos2(r.left() + 3.0, r.top() + 17.0),
                    pos2(r.right() - 3.0, r.bottom() - 3.0));
                if inner.width() > 24.0 && inner.height() > 24.0 {
                    layout_level(kid, inner, depth + 1, max_depth, total, out);
                }
            }
        }
    }
}

/// Flattened ranking for the sidebar.
#[derive(Clone, Debug)]
pub struct RankEntry {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub is_dir: bool,
}

pub fn largest(root: &SpaceNode, limit: usize) -> Vec<RankEntry> {
    let mut v = Vec::new();
    fn visit(n: &SpaceNode, v: &mut Vec<RankEntry>) {
        for c in &n.children {
            v.push(RankEntry {
                name: c.name.clone(), path: c.path.clone(),
                size: c.size, is_dir: c.is_dir,
            });
            if c.is_dir { visit(c, v); }
        }
    }
    visit(root, &mut v);
    v.sort_by_key(|a| std::cmp::Reverse(a.size));
    v.truncate(limit);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, size: u64, kids: Vec<SpaceNode>) -> SpaceNode {
        SpaceNode {
            name: name.into(), path: PathBuf::from(name), size, disk_size: size,
            files: 1, dirs: kids.len() as u64, is_dir: !kids.is_empty(),
            children: kids,
        }
    }

    #[test]
    fn squarify_covers_the_whole_area_without_overlap() {
        let b = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 400.0));
        let rs = squarify(&[40.0, 25.0, 15.0, 10.0, 6.0, 4.0], b);
        assert_eq!(rs.len(), 6);
        let want = b.width() as f64 * b.height() as f64;
        let got: f64 = rs.iter().map(|r| r.width() as f64 * r.height() as f64).sum();
        assert!((got - want).abs() < want * 0.001, "area {got} vs {want}");
        for i in 0..rs.len() {
            assert!(b.contains_rect(rs[i]), "tile {i} escapes bounds");
            for j in (i + 1)..rs.len() {
                let inter = rs[i].intersect(rs[j]);
                let a = inter.width() as f64 * inter.height() as f64;
                assert!(a < 1.0, "tiles {i}/{j} overlap by {a}");
            }
        }
    }

    #[test]
    fn squarify_rejects_degenerate_input() {
        assert!(squarify(&[], Rect::from_min_size(pos2(0.0, 0.0), vec2(10.0, 10.0))).is_empty());
        assert!(squarify(&[0.0, 0.0], Rect::from_min_size(pos2(0.0, 0.0), vec2(10.0, 10.0))).is_empty());
        assert!(squarify(&[1.0], Rect::from_min_size(pos2(0.0, 0.0), vec2(1.0, 1.0))).is_empty());
    }

    #[test]
    fn tiles_respect_depth_and_fraction() {
        let leaf = |n: &str, s: u64| node(n, s, vec![]);
        let mut root = node("root", 100, vec![
            node("a", 60, vec![leaf("a1", 40), leaf("a2", 20)]),
            node("b", 40, vec![leaf("b1", 40)]),
        ]);
        sort_owned(&mut root);
        let b = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0));
        let tiles = build_tiles(&root, b, 3);
        assert!(tiles.len() >= 4);
        assert!(tiles.iter().all(|t| t.frac > 0.0 && t.frac <= 1.0));
        assert!(tiles.iter().all(|t| b.contains_rect(t.rect)));
        assert!(tiles.iter().any(|t| t.depth == 1), "nested level must be emitted");
        // 排行按自身大小降序：顶层目录 a (60) 大于它的子项 a1 (40)。
        assert_eq!(largest(&root, 2)[0].name, "a");
    }

    #[test]
    fn long_tail_is_merged_into_one_tile() {
        let kids: Vec<SpaceNode> = (0..120)
            .map(|i| node(&format!("f{i}"), (i + 1) as u64, vec![])).collect();
        let root = node("root", 7260, kids);
        let items = prepare_children(&root, MAX_TILES);
        assert!(items.len() <= MAX_TILES);
        assert!(items.last().unwrap().name.starts_with("其他"));
        let before = squarify(&[1.0], Rect::from_min_size(pos2(0.0, 0.0), vec2(20.0, 20.0)));
        assert_eq!(before.len(), 1);
    }

    #[test]
    fn find_locates_a_nested_path_case_insensitively() {
        fn bind_paths(n: &mut SpaceNode, parent: &Path) {
            n.path = parent.join(&n.name);
            let own = n.path.clone();
            for c in &mut n.children { bind_paths(c, &own); }
        }
        let mut root = node("Root", 10, vec![node("Sub", 10, vec![node("File.txt", 10, vec![])])]);
        bind_paths(&mut root, Path::new("D:\\"));
        sort_owned(&mut root);
        let got = root.find(Path::new("d:\\root\\SUB\\file.txt"));
        assert_eq!(got.map(|n| n.name.as_str()), Some("File.txt"));
        assert!(root.find(Path::new("D:\\nope")).is_none());
    }
}

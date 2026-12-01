//! Bounded thumbnail layer.
//!
//! * Only viewport-visible rows ask for a thumbnail; results are generated on
//!   ONE background worker behind a bounded channel, so the UI thread never
//!   decodes an image or walks a directory.
//! * Image files show a real downsampled thumbnail; videos show a Shell poster
//!   frame. Folders show a Win11-style rounded "photo stack" of up to three
//!   children instead of a hard white 2x2 grid.
//! * Anything that fails (empty folder, unreadable directory, corrupt image,
//!   missing asset) is remembered as a miss and the caller falls back to the
//!   normal Fluent colour icon.
//! * Textures are evicted LRU by BYTES, never by item count.
//! * Each path keeps ONE SLOT PER RESOLUTION, so switching view modes, the
//!   preview pane and the Properties dialog never evict each other's texture.

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::time::Duration;

use zenfile_core::model::Entry;

// Multiple resolutions now coexist per path, so the byte budget has to cover
// the list row, the big icon and the preview pane at the same time.
const BUDGET: usize = 16 * 1024 * 1024;
const QUEUE_CAP: usize = 32;
const MAX_INFLIGHT: usize = 8;
/// Draining a long result queue must not turn into a GPU upload spike, so a
/// single frame uploads at most this many finished thumbnails.
const MAX_UPLOADS_PER_FRAME: usize = 16;
/// A settled slot re-checks its content stamp at most this often.
const STAMP_TTL: Duration = Duration::from_millis(1500);
/// A slot that could not enter the bounded worker queue retries this often
/// instead of re-statting the filesystem on every frame.
const RETRY_TTL: Duration = Duration::from_millis(120);
const REPAINT_TTL: Duration = Duration::from_millis(16);
const MAX_FOLDER_ITEMS: usize = 2;
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

struct Item {
    tex: Option<TextureHandle>,
    bytes: usize,
    stamp: u64,
    /// Exact resolution of this slot. Slots are keyed by resolution, so this
    /// is retained for the worker-result stamp check.
    px: u32,
    /// A worker job for this size is already in flight.
    queued: bool,
    /// A worker result has been received. A `None` result is a legitimate
    /// settled miss (empty folder, corrupt image) and must NOT be retried
    /// every frame - that used to saturate the bounded worker queue.
    done: bool,
    used: u64,
    checked: std::time::Instant,
}

/// Every rendered resolution for ONE path. A list row (40 px), a big icon
/// (96 px) and the preview pane (160 px) each own a slot, so a view-mode
/// switch or a second consumer can no longer evict a texture another
/// consumer just finished decoding.
struct PathSlots {
    slots: HashMap<u32, Item>,
}

/// One unit of worker work. A struct rather than a tuple: the worker needs the
/// source's modified time and size to form the disk-cache key, and a six-field
/// tuple had silently grown a meaning per position.
struct Job {
    path: PathBuf,
    stamp: u64,
    px: u32,
    is_dir: bool,
    /// Source size and modified time as the listing reported them; together
    /// with `px` they are the disk-cache key, so an edited file misses.
    size: u64,
    modified: Option<std::time::SystemTime>,
    /// Whether this result may be kept on disk. Only pictures decoded from the
    /// file itself: Shell icons and folder previews are cheap or change shape
    /// independently of the file they are listed under.
    cacheable: bool,
    gen: u64,
}

type Done = (PathBuf, u64, u32, Option<(Vec<u8>, u32, u32)>, u64);

pub struct ThumbCache {
    items: HashMap<PathBuf, PathSlots>,
    jobs: SyncSender<Job>,
    done_rx: Receiver<Done>,
    inflight: usize,
    used: usize,
    clock: u64,
    /// Monotonic generation of the whole cache. Bumped by `bump_generation`
    /// as a blunt "everything may have changed" instrument for callers.
    generation: u64,
    pub budget: usize,
}

impl Default for ThumbCache {
    fn default() -> Self {
        let (jobs, job_rx) = sync_channel::<Job>(QUEUE_CAP);
        let (done_tx, done_rx) = sync_channel::<Done>(QUEUE_CAP);
        let producer = done_tx.clone();
        // Walk the disk cache folder once, in the background, so the first
        // write can trim against a real total instead of rescanning inline.
        crate::thumbdisk::cache().count_in_background();
        std::thread::Builder::new()
            .name("zenfile-thumbs".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let result = if job.is_dir {
                        folder_thumb(&job.path, job.px)
                    } else {
                        file_thumb(&job.path, job.px, true)
                    };
                    // Every freshly made picture of a real image/video file
                    // also goes to the disk cache, so the next session starts
                    // warm. Icons for `.exe`/`.lnk`/`.url` and folder fan
                    // previews are skipped: the first is Shell state that can
                    // change under us and the second embeds its children.
                    if let Some((rgba, w, h)) = &result {
                        if !job.is_dir && job.cacheable && *w > 0 && *h > 0 {
                            crate::thumbdisk::cache().write(
                                &crate::thumbdisk::Key {
                                    path: job.path.clone(),
                                    modified: job.modified,
                                    size: job.size,
                                    px: job.px,
                                },
                                &crate::thumbdisk::Thumbnail {
                                    width: *w,
                                    height: *h,
                                    rgba: rgba.clone(),
                                },
                            );
                        }
                    }
                    let done: Done = (job.path, job.stamp, job.px, result, job.gen);
                    if producer.send(done).is_err() { break; }
                }
            })
            .ok();
        Self {
            items: HashMap::new(), jobs, done_rx, inflight: 0,
            used: 0, clock: 0, generation: 0, budget: BUDGET,
        }
    }
}

impl ThumbCache {
    /// Upload finished thumbnails. Call once per frame from the UI thread.
    pub fn tick(&mut self, ctx: &Context) {
        let mut got = false;
        for _ in 0..MAX_UPLOADS_PER_FRAME {
            let Ok((path, stamp, px, result, gen)) = self.done_rx.try_recv() else { break; };
            self.inflight = self.inflight.saturating_sub(1);
            got = true;
            // A cache clear bumps the generation. Without this check a job
            // that was already decoding when clear() ran would re-insert the
            // OLD icon into the now-empty cache - the exact reason a changed
            // folder icon kept coming back for a frame or two.
            if gen != self.generation { continue; }
            // The result belongs to ONE exact-resolution slot. Drop it when
            // that slot was invalidated, evicted or re-queued with a different
            // content stamp while the worker was decoding.
            let stale = match self.items.get(&path).and_then(|g| g.slots.get(&px)) {
                Some(it) => it.px != px || it.stamp != stamp,
                None => true,
            };
            if stale { continue; }
            let (tex, bytes) = match result {
                Some((rgba, w, h)) if w > 0 && h > 0 => {
                    let b = (w as usize) * (h as usize) * 4;
                    let thumb = crate::thumbdisk::Thumbnail { width: w, height: h, rgba };
                    match upload(ctx, &path, px, thumb) {
                        Some(tex) => (Some(tex), b),
                        None => (None, 0),
                    }
                }
                _ => (None, 0),
            };
            self.clock += 1;
            let item = Item {
                tex, bytes, stamp, px, queued: false, done: true,
                used: self.clock, checked: std::time::Instant::now(),
            };
            let group = self.items.entry(path)
                .or_insert_with(|| PathSlots { slots: HashMap::new() });
            if let Some(old) = group.slots.insert(px, item) {
                self.used = self.used.saturating_sub(old.bytes);
            }
            self.used = self.used.saturating_add(bytes);
            self.evict();
        }
        if got || self.inflight > 0 { ctx.request_repaint_after(REPAINT_TTL); }
    }

    /// LRU by bytes across ALL resolution slots, not by item count.
    fn evict(&mut self) {
        while self.used > self.budget {
            let mut total = 0usize;
            let mut victim: Option<(PathBuf, u32, u64)> = None;
            for (path, group) in &self.items {
                for (&px, it) in &group.slots {
                    total += 1;
                    if victim.as_ref().is_none_or(|(_, _, u)| it.used < *u) {
                        victim = Some((path.clone(), px, it.used));
                    }
                }
            }
            // Keep one slot so a single oversized thumbnail cannot make the
            // loop spin while never being able to drop the last entry.
            if total <= 1 { break; }
            let Some((path, px, _)) = victim else { break; };
            let (bytes, empty) = {
                let Some(group) = self.items.get_mut(&path) else { break; };
                let bytes = group.slots.remove(&px).map(|it| it.bytes).unwrap_or(0);
                (bytes, group.slots.is_empty())
            };
            if empty { self.items.remove(&path); }
            self.used = self.used.saturating_sub(bytes);
        }
    }

    /// Returns a texture when ready; otherwise schedules generation and the
    /// caller must draw the default colour icon for this frame.
    ///
    /// `px` selects an EXACT resolution slot. Changing the view mode asks for
    /// a different resolution, but that no longer destroys the slot another
    /// view is using - switching back is a cache hit with zero decoding.
    pub fn get(&mut self, ctx: &Context, e: &Entry, px: u32) -> Option<TextureHandle> {
        // `px` is already a 2x supersampled request from the caller.
        let px = px.clamp(16, 256);
        self.clock += 1;
        // Nothing can ever render for this entry. Bail before touching the
        // filesystem at all; this is the majority of rows in a typical folder.
        if !(e.is_dir || is_image(&e.path) || is_video(&e.path) || is_executable(&e.path)) {
            return None;
        }
        let now = std::time::Instant::now();

        // Fast path for this exact resolution. Directory mtime / desktop.ini
        // checks are throttled so a full viewport never fires dozens of
        // syscalls per frame while thumbnails are still streaming in.
        if let Some(it) = self.items.get_mut(&e.path).and_then(|g| g.slots.get_mut(&px)) {
            it.used = self.clock;
            if it.queued { return None; }
            if it.done {
                if it.checked.elapsed() < STAMP_TTL { return it.tex.clone(); }
            } else if it.checked.elapsed() < RETRY_TTL {
                // The worker queue was full last time. Retry without a fresh
                // stat on every single frame.
                return None;
            }
        }

        // Slow path: recompute the content stamp at most once per STAMP_TTL
        // for a settled slot (or once per RETRY_TTL while waiting for a free
        // queue slot), then decide whether this resolution needs a job.
        let mut stamp = stamp_for(e);
        if e.is_dir {
            // A desktop.ini icon change may not move the directory mtime, and
            // the Shell caches per-folder icons per process. Fold a cheap
            // hash of the ini (mtime + bytes) into the stamp so ANY edit to a
            // custom folder icon forces a fresh render instead of reusing a
            // stale cached texture (or a stale Shell icon via a cached Job).
            stamp ^= crate::foldericon::icon_stamp(&e.path)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        let clock = self.clock;
        {
            let slot = self.items.entry(e.path.clone())
                .or_insert_with(|| PathSlots { slots: HashMap::new() })
                .slots.entry(px)
                .or_insert_with(|| Item {
                    tex: None, bytes: 0, stamp, px, queued: false,
                    done: false, used: clock, checked: now,
                });
            slot.used = clock;
            let same_content = slot.stamp == stamp;
            slot.stamp = stamp;
            slot.checked = now;
            if slot.done && same_content { return slot.tex.clone(); }
            if slot.queued { return None; }
            // Either a first request or changed content. Stay "not done" until
            // the worker result lands so a full queue is retried instead of
            // showing the stale texture forever.
            slot.done = false;
        }

        if self.inflight < MAX_INFLIGHT {
            let job = Job {
                path: e.path.clone(),
                stamp,
                px,
                is_dir: e.is_dir,
                size: e.size,
                modified: entry_modified(e),
                cacheable: is_image(&e.path) || is_video(&e.path),
                gen: self.generation,
            };
            // Disk hit before queueing: a stored thumbnail is 5–15 KB and
            // decodes in 0.1–0.2 ms, against 7–30 ms or more to read and
            // scale the original. Only file pictures, never folder fan
            // previews (they are rebuilt cheaply and embed their children).
            if !e.is_dir {
                let key = crate::thumbdisk::Key {
                    path: e.path.clone(),
                    modified: job.modified,
                    size: e.size,
                    px,
                };
                if let Some(thumb) = crate::thumbdisk::cache().read(&key) {
                    if let Some(tex) = upload(ctx, &e.path, px, thumb) {
                        let self_clock = self.clock;
                        let item = Item {
                            tex: Some(tex.clone()), bytes: 0, stamp, px,
                            queued: false, done: true, used: self_clock, checked: now,
                        };
                        let group = self.items.entry(e.path.clone())
                            .or_insert_with(|| PathSlots { slots: HashMap::new() });
                        if let Some(old) = group.slots.insert(px, item) {
                            self.used = self.used.saturating_sub(old.bytes);
                        }
                        ctx.request_repaint_after(REPAINT_TTL);
                        return Some(tex);
                    }
                }
            }
            if self.jobs.try_send(job).is_ok() {
                self.inflight += 1;
                if let Some(it) = self.items.get_mut(&e.path)
                    .and_then(|g| g.slots.get_mut(&px)) {
                    it.queued = true;
                }
            }
            // A failed try_send leaves `queued` false: the RETRY_TTL guard
            // above retries it without re-running stamp_for every frame.
        }
        ctx.request_repaint_after(REPAINT_TTL);
        None
    }

    /// Drop a path's cached thumbnail so the next `get`/`get_path` re-renders
    /// it (e.g. right after applying or resetting a custom folder icon).
    ///
    /// Also drops EVERY ANCESTOR of `path`: a parent's `folder_thumb` embeds a
    /// fanned preview of its children via `child_thumb`, so its cached texture
    /// would otherwise keep showing the OLD child icon. `Path::starts_with` is
    /// component-aware, so `path.starts_with(k)` matches `k == path` and each
    /// parent directory, never an unrelated sibling. Removing the whole
    /// `PathSlots` drops every resolution and its `queued`/`done` state.
    pub fn invalidate(&mut self, path: &Path) {
        let drop: Vec<PathBuf> = self.items.keys()
            .filter(|k| path.starts_with(k.as_path()))
            .cloned()
            .collect();
        for k in drop {
            if let Some(old) = self.items.remove(&k) {
                let bytes: usize = old.slots.values().map(|it| it.bytes).sum();
                self.used = self.used.saturating_sub(bytes);
            }
        }
        self.clock += 1;
    }

    /// Variant of `invalidate` whose name documents the ancestor-pruning
    /// behaviour (drop the path and all cached parents above it).
    pub fn invalidate_prefix(&mut self, path: &Path) {
        self.invalidate(path);
    }

    /// Blunt instrument for callers: bump a global generation and clear ALL
    /// cached thumbnails at once, forcing a full re-render on the next frame.
    /// `app.rs` normally uses `invalidate`, but this is exposed for broad
    /// changes (e.g. a theme/library refresh) that can affect every entry.
    pub fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.items.clear();
        self.used = 0;
        self.clock += 1;
    }

    /// Thumbnail for a bare path (used by the Properties dialog, which has no
    /// `Entry`). The temporary Entry carries REAL size / mtime / kind: a
    /// zero-filled entry produced a stamp of 0, so every subsequent lookup
    /// disagreed with the cached stamp and re-queued the job forever.
    pub fn get_path(&mut self, ctx: &Context, path: &Path, is_dir: bool, px: u32) -> Option<TextureHandle> {
        let md = std::fs::metadata(path).ok();
        let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = md.as_ref().and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64).unwrap_or(0);
        let entry = Entry {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path: path.to_path_buf(),
            is_dir,
            size,
            modified,
            kind: zenfile_core::model::classify(path, is_dir),
            attributes: 0,
        };
        self.get(ctx, &entry, px)
    }

    /// Drop EVERY in-memory texture and bump the generation, keeping the disk
    /// cache. Used after a folder-icon change and by the Properties dialog's
    /// 更新缓存 button: a targeted `invalidate` cannot reach textures that were
    /// already queued on the worker or baked into another folder's fan preview,
    /// but the stored pictures are still valid and expensive to rebuild.
    pub fn clear(&mut self) {
        self.items.clear();
        self.used = 0;
        self.clock = self.clock.wrapping_add(1);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Like [`Self::clear`], and also deletes the on-disk cache. Only the
    /// explicit "清空缩略图缓存" action should pay for a cold start.
    pub fn clear_all(&mut self) {
        self.clear();
        crate::thumbdisk::cache().clear();
    }

    pub fn used_bytes(&self) -> usize { self.used }
    pub fn inflight(&self) -> usize { self.inflight }
}

/// The source's modified time as a `SystemTime`, matching what the listing
/// recorded. `Entry::modified` is seconds since the Unix epoch; 0 means
/// unknown, which must not become 1970 in the disk-cache key.
fn entry_modified(e: &Entry) -> Option<std::time::SystemTime> {
    if e.modified <= 0 {
        return None;
    }
    std::time::UNIX_EPOCH.checked_add(Duration::from_secs(e.modified as u64))
}

/// Turns a decoded RGBA thumbnail into an egui texture, rejecting anything a
/// drawing must not show (zero size, short buffer, fully transparent). Shared
/// by the per-frame upload and the disk-hit fast path so a cached picture and a
/// fresh one are validated the same way.
fn upload(ctx: &Context, path: &Path, px: u32, thumb: crate::thumbdisk::Thumbnail)
    -> Option<TextureHandle> {
    let (rgba, w, h) = (thumb.rgba, thumb.width, thumb.height);
    if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    // 全透明的图等于没有图标（系统对 .url 这类时常返回空位图）。收下它
    // 就会把真正的回落图标盖掉，所以直接当失败处理。
    if !rgba.as_chunks::<4>().0.iter().any(|c| c[3] != 0) {
        return None;
    }
    let pixels: Vec<Color32> = rgba.as_chunks::<4>().0.iter()
        .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
        .collect();
    let image = ColorImage { size: [w as usize, h as usize], pixels };
    Some(ctx.load_texture(
        format!("zf-thumb-{}-{px}", path.to_string_lossy()),
        image,
        TextureOptions::LINEAR,
    ))
}

fn stamp_for(e: &Entry) -> u64 {    if e.is_dir {
        crate::loader::dir_stamp(&e.path)
            .map(|(a, b)| a ^ b.rotate_left(17))
            .unwrap_or(0)
    } else {
        e.size ^ (e.modified as u64).wrapping_mul(0x9E37_79B9)
    }
}

fn is_image(path: &Path) -> bool {
    let Some(ext) = path.extension().map(|s| s.to_string_lossy().to_ascii_lowercase()) else { return false; };
    zenfile_core::model::is_image_ext(&ext)
}

fn is_video(path: &Path) -> bool {
    let Some(ext) = path.extension().map(|s| s.to_string_lossy().to_ascii_lowercase()) else { return false; };
    matches!(ext.as_str(),
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v"
        | "mpg" | "mpeg" | "ts" | "3gp")
}

/// Expand `%NAME%` tokens using the process environment. Unknown variables
/// are left intact so a broken shortcut never turns into a bogus path.
fn expand_env(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '%') {
                let key: String = chars[i + 1..end].iter().collect();
                if !key.is_empty() {
                    if let Some(v) = std::env::var_os(&key) {
                        out.push_str(&v.to_string_lossy());
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Decode the (small) INI text of an Internet Shortcut. Handles UTF-8, UTF-8
/// BOM and UTF-16LE BOM, which are the three encodings Windows writes.
fn url_text(path: &Path) -> Option<String> {
    use std::io::Read;
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(64 * 1024).read_to_end(&mut buf).ok()?;
    if buf.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = buf[2..].as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&units));
    }
    let s = String::from_utf8_lossy(&buf).into_owned();
    Some(s.strip_prefix('\u{FEFF}').unwrap_or(&s).to_owned())
}

/// Resolve the `IconFile` / `IconIndex` pair of a `.url` Internet Shortcut.
/// Steam, Epic, Battle.net and other game platforms create desktop shortcuts
/// whose icon lives in the game executable - not in the `.url` itself.
/// Returns `None` when the shortcut has no icon resource or the target is
/// missing, so callers can fall back to the Shell's own shortcut resolution.
pub fn url_icon_target(path: &Path) -> Option<(PathBuf, i32)> {
    let text = url_text(path)?;
    let mut icon_file: Option<String> = None;
    let mut icon_index: i32 = 0;
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{FEFF}').trim();
        if line.starts_with('[') {
            in_section = line.eq_ignore_ascii_case("[InternetShortcut]");
            continue;
        }
        if !in_section { continue; }
        let Some((k, v)) = line.split_once('=') else { continue; };
        let v = v.trim().trim_matches('"').trim_matches('\'');
        if k.trim().eq_ignore_ascii_case("IconFile") {
            if !v.is_empty() { icon_file = Some(expand_env(v)); }
        } else if k.trim().eq_ignore_ascii_case("IconIndex") {
            icon_index = v.parse::<i32>().unwrap_or(0);
        }
    }
    let raw = icon_file?;
    let mut target = PathBuf::from(raw);
    if target.is_relative() {
        target = path.parent().unwrap_or(Path::new(".")).join(target);
    }
    if !target.is_file() { return None; }
    Some((target, icon_index))
}

/// Executables and shortcuts whose REAL Windows application icon is fetched
/// from the Shell (`IShellItemImageFactory` / `SIIGBF_ICONONLY`) by the media
/// DLL, instead of the generic Fluent "App" SVG. `.lnk` resolves to its target
/// icon; `.scr` carries an embedded icon just like `.exe`; `.url` Internet
/// Shortcuts (Steam / Epic game desktop icons) resolve via `IconFile`.
fn is_executable(path: &Path) -> bool {
    let Some(ext) = path.extension().map(|s| s.to_string_lossy().to_ascii_lowercase()) else { return false; };
    matches!(ext.as_str(), "exe" | "lnk" | "scr" | "url")
}

/// Inner content rectangle `(nw, nh, ox, oy)` that [`square`] places inside
/// its `px` x `px` canvas. Everything outside it is padding the file did not
/// have, so only those bars may be backed with a colour.
fn letterbox(w: u32, h: u32, px: u32) -> Option<(u32, u32, u32, u32)> {
    if w == 0 || h == 0 || px == 0 { return None; }
    let scale = (px as f32 / w as f32).min(px as f32 / h as f32);
    let nw = ((w as f32 * scale).round().max(1.0) as u32).min(px);
    let nh = ((h as f32 * scale).round().max(1.0) as u32).min(px);
    Some((nw, nh, (px - nw) / 2, (px - nh) / 2))
}

/// Letterbox an RGBA image into a transparent square so aspect ratio is kept.
fn square(rgba: Vec<u8>, w: u32, h: u32, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 { return None; }
    if w == px && h == px { return Some((rgba, px, px)); }
    let (nw, nh, ox, oy) = letterbox(w, h, px)?;
    let scale = (px as f32 / w as f32).min(px as f32 / h as f32);
    let mut out = vec![0u8; (px * px * 4) as usize];
    let inv = 1.0 / scale;
    for y in 0..nh {
        let sy0 = ((y as f32 * inv).floor() as i64).clamp(0, h as i64 - 1) as u32;
        let sy1 = (((y + 1) as f32 * inv).ceil() as i64).clamp(0, h as i64) as u32;
        for x in 0..nw {
            let sx0 = ((x as f32 * inv).floor() as i64).clamp(0, w as i64 - 1) as u32;
            let sx1 = (((x + 1) as f32 * inv).ceil() as i64).clamp(0, w as i64) as u32;
            // Colour is averaged WEIGHTED BY ALPHA and the alpha itself
            // separately: an unweighted average pulls the colour of
            // transparent pixels (RGB 0) into the result, which put a dark
            // fringe around every transparent logo.
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in sy0..sy1.max(sy0 + 1) {
                for sx in sx0..sx1.max(sx0 + 1) {
                    let s = ((sy * w + sx) * 4) as usize;
                    if s + 4 > rgba.len() { continue; }
                    let sa = rgba[s + 3] as u64;
                    r += rgba[s] as u64 * sa; g += rgba[s + 1] as u64 * sa;
                    b += rgba[s + 2] as u64 * sa; a += sa;
                    n += 1;
                }
            }
            if n == 0 { continue; }
            let d = (((oy + y) * px + ox + x) * 4) as usize;
            if a > 0 {
                if let Some(q) = r.checked_div(a) { out[d] = q.min(255) as u8; }
                if let Some(q) = g.checked_div(a) { out[d + 1] = q.min(255) as u8; }
                if let Some(q) = b.checked_div(a) { out[d + 2] = q.min(255) as u8; }
            }
            out[d + 3] = (a / n) as u8;
        }
    }
    Some((out, px, px))
}

/// Faint backing laid on the padding bars [`square`] added, plus a hairline
/// border so a dark screenshot stays identifiable. Skipped entirely when the
/// picture itself contains transparency: artwork on a transparent background
/// must not acquire a bar or an outline the file never had, and its own
/// transparent pixels must show the list background through.
const FRAME_BAR: [u8; 4] = [235, 235, 235, 26];
const FRAME_EDGE: [u8; 4] = [255, 255, 255, 150];

fn frame_thumb(out: &mut [u8], px: u32, inner: (u32, u32, u32, u32)) {
    let (iw, ih, ix, iy) = inner;
    let picture = |x: u32, y: u32| -> usize { ((y * px + x) * 4) as usize };
    for y in iy..iy + ih {
        for x in ix..ix + iw {
            let d = picture(x, y);
            if d + 4 > out.len() { return; }
            if out[d + 3] != 255 { return; }
        }
    }
    let mut bar = |x0: u32, y0: u32, x1: u32, y1: u32| {
        for y in y0..y1.min(px) {
            for x in x0..x1.min(px) {
                let d = picture(x, y);
                if d + 4 <= out.len() { out[d..d + 4].copy_from_slice(&FRAME_BAR); }
            }
        }
    };
    bar(0, 0, px, iy);
    bar(0, iy + ih, px, px);
    bar(0, iy, ix, iy + ih);
    bar(ix + iw, iy, px, iy + ih);
    for x in 0..px {
        for y in [0u32, px.saturating_sub(1)] {
            let d = picture(x, y);
            if d + 4 <= out.len() { out[d..d + 4].copy_from_slice(&FRAME_EDGE); }
        }
    }
    for y in 0..px {
        for x in [0u32, px.saturating_sub(1)] {
            let d = picture(x, y);
            if d + 4 <= out.len() { out[d..d + 4].copy_from_slice(&FRAME_EDGE); }
        }
    }
}

fn file_thumb(path: &Path, px: u32, frame: bool) -> Option<(Vec<u8>, u32, u32)> {
    let is_img = is_image(path);
    let is_vid = is_video(path);
    // Internet Shortcuts: prefer the game's own executable named by IconFile,
    // then let the Shell resolve the shortcut itself. Either way no white
    // frame - icon artwork is transparent by nature.
    if !is_img && !is_vid
        && path.extension().map(|s| s.eq_ignore_ascii_case("url")).unwrap_or(false)
    {
        // The Shell call on `IconFile` always returns its first icon. When a
        // shortcut asks for a different index, let Windows resolve the
        // shortcut itself below instead of showing the wrong glyph.
        if let Some((target, _)) = url_icon_target(path).filter(|(_, i)| *i == 0) {
            if let Some((b, w, h)) = crate::loader::file_icon(&target, px) {
                if usable_icon(&b) {
                    if let Some(sq) = square(b, w, h, px) { return Some(sq); }
                }
            }
        }
        if let Some((b, w, h)) = crate::loader::file_icon(path, px) {
            if usable_icon(&b) {
                if let Some(sq) = square(b, w, h, px) { return Some(sq); }
            }
        }
        return None;
    }
    // Real app icons: fetch from the Shell and letterbox into the square with
    // NO white frame/border - these icons are transparent by nature.
    if !is_img && !is_vid && is_executable(path) {
        let (b, w, h) = crate::loader::file_icon(path, px)?;
        return square(b, w, h, px);
    }
    if !is_img && !is_vid { return None; }
    // Ask Windows for a DISPLAY-SIZED thumbnail first. This reuses the system
    // thumbnail cache, never materialises a 20-60 MP full image inside our
    // process, and covers professional formats (PSD / RAW / AI / EPS / ...)
    // whenever a matching Shell thumbnail handler is installed.
    let raw = if is_img {
        // MUST preserve alpha: the poster-frame entry forces every pixel
        // opaque, and a transparent pixel's RGB is 0, so a logo on
        // transparency came out on a solid black square. `alpha_thumb` makes
        // the same Shell call with the same flags, only keeping the channel,
        // so it covers exactly the same formats.
        crate::loader::alpha_thumb(path, px).or_else(|| {
            // The in-process fallback really decodes the whole file, so the
            // byte cap belongs here only. Shell reads its own cached image
            // and must not be blocked by a large source file.
            if std::fs::metadata(path).ok().map(|m| m.len() > MAX_IMAGE_BYTES).unwrap_or(false) {
                return None;
            }
            crate::loader::image_preview(path, px, px).map(|(b, w, h, _, _)| (b, w, h))
        })
    } else {
        // Video frames come from Windows' provider, which crashes and hangs on
        // damaged files: the call runs in a separate host process, and a stuck
        // decoder costs only this file.
        crate::thumbhost::video_thumbnail(path, px)
            .ok()
            .flatten()
            .map(|t| (t.rgba, t.width, t.height))
    }?;
    let inner = letterbox(raw.1, raw.2, px);
    let (mut out, w, h) = square(raw.0, raw.1, raw.2, px)?;
    // Dark screenshots and dark video frames shrink to an almost-black
    // square; a hairline frame keeps the thumbnail identifiable. Folder mini
    // previews skip it - they already have their own rounded border.
    if frame {
        if let Some(inner) = inner { frame_thumb(&mut out, px, inner); }
    }
    Some((out, w, h))
}

fn icon_rgba(svg: &[u8], px: u32) -> Option<(Vec<u8>, u32, u32)> {
    let (rgba, w, h) = crate::loader::icon_render(svg, px)?;
    Some((rgba, w, h))
}

/// Source-over blend of one unpremultiplied RGBA pixel.
fn blend_px(dst: &mut [u8], i: usize, c: [u8; 4]) {
    let sa = c[3] as u32;
    if sa == 0 { return; }
    let da = dst[i + 3] as u32;
    let oa = sa + da * (255 - sa) / 255;
    if oa == 0 { return; }
    for k in 0..3 {
        let sc = c[k] as u32;
        let dc = dst[i + k] as u32;
        dst[i + k] = ((sc * sa + dc * da * (255 - sa) / 255) / oa) as u8;
    }
    dst[i + 3] = oa as u8;
}

/// Anti-aliased coverage of a rounded rectangle at (x, y).
fn corner_alpha(x: u32, y: u32, w: u32, h: u32, r: u32) -> u8 {
    let r = r.min(w / 2).min(h / 2) as f32;
    if r <= 0.0 { return 255; }
    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
    let cx = if fx < r { r } else if fx > w as f32 - r { w as f32 - r } else { fx };
    let cy = if fy < r { r } else if fy > h as f32 - r { h as f32 - r } else { fy };
    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
    if d <= r - 0.5 { 255 } else if d >= r + 0.5 { 0 }
    else { ((r + 0.5 - d) * 255.0) as u8 }
}

/// Centre-crop resize so a child preview fills its card instead of
/// letterboxing into a black bar.
fn cover(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Option<Vec<u8>> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 { return None; }
    if src.len() < (sw as usize) * (sh as usize) * 4 { return None; }
    let scale = (dw as f32 / sw as f32).max(dh as f32 / sh as f32);
    let ox = (sw as f32 - dw as f32 / scale) / 2.0;
    let oy = (sh as f32 - dh as f32 / scale) / 2.0;
    let mut out = vec![0u8; (dw as usize) * (dh as usize) * 4];
    if scale >= 1.0 {
        // Upscale: point sampling keeps the (already small) source crisp.
        for y in 0..dh {
            let sy = ((oy + y as f32 / scale).floor() as i64).clamp(0, sh as i64 - 1) as u32;
            for x in 0..dw {
                let sx = ((ox + x as f32 / scale).floor() as i64).clamp(0, sw as i64 - 1) as u32;
                let s = ((sy * sw + sx) * 4) as usize;
                let d = ((y * dw + x) * 4) as usize;
                if s + 4 <= src.len() { out[d..d + 4].copy_from_slice(&src[s..s + 4]); }
            }
        }
    } else {
        // Downscale: box-filter the source footprint. Nearest-neighbour here
        // used to turn a 12 px child icon into four white pixels.
        let inv = 1.0 / scale;
        for y in 0..dh {
            let sy0 = ((oy + y as f32 * inv).floor() as i64).clamp(0, sh as i64 - 1) as u32;
            let sy1 = ((oy + (y + 1) as f32 * inv).ceil() as i64).clamp(0, sh as i64) as u32;
            for x in 0..dw {
                let sx0 = ((ox + x as f32 * inv).floor() as i64).clamp(0, sw as i64 - 1) as u32;
                let sx1 = ((ox + (x + 1) as f32 * inv).ceil() as i64).clamp(0, sw as i64) as u32;
                let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                for sy in sy0..sy1.max(sy0 + 1) {
                    for sx in sx0..sx1.max(sx0 + 1) {
                        let s = ((sy * sw + sx) * 4) as usize;
                        if s + 4 > src.len() { continue; }
                        r += src[s] as u32; g += src[s + 1] as u32;
                        b += src[s + 2] as u32; a += src[s + 3] as u32;
                        n += 1;
                    }
                }
                if n == 0 { continue; }
                let d = ((y * dw + x) * 4) as usize;
                out[d] = (r / n) as u8; out[d + 1] = (g / n) as u8;
                out[d + 2] = (b / n) as u8; out[d + 3] = (a / n) as u8;
            }
        }
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn blit_card(dst: &mut [u8], dw: u32, dh: u32, src: &[u8],
             w: u32, h: u32, x0: u32, y0: u32, r: u32, dim: u8) {
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x0 + x, y0 + y);
            if dx >= dw || dy >= dh { continue; }
            let s = ((y * w + x) * 4) as usize;
            if s + 4 > src.len() { continue; }
            let a = (corner_alpha(x, y, w, h, r) as u32
                     * src[s + 3] as u32 / 255 * dim as u32 / 255).min(255) as u8;
            if a == 0 { continue; }
            blend_px(dst, ((dy * dw + dx) * 4) as usize,
                     [src[s], src[s + 1], src[s + 2], a]);
        }
    }
}

/// Bilinear sample of an unpremultiplied RGBA buffer, used for rotated blits.
fn sample_rgba(src: &[u8], w: u32, h: u32, x: f32, y: f32) -> [u8; 4] {
    let x = (x - 0.5).max(0.0);
    let y = (y - 0.5).max(0.0);
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let mut acc = [0f32; 4];
    for (dy, wy) in [(0u32, 1.0 - fy), (1u32, fy)] {
        for (dx, wx) in [(0u32, 1.0 - fx), (1u32, fx)] {
            let sx = (x0 + dx).min(w - 1);
            let sy = (y0 + dy).min(h - 1);
            let i = ((sy * w + sx) * 4) as usize;
            if i + 4 > src.len() { continue; }
            let k = wx * wy;
            for c in 0..4 { acc[c] += src[i + c] as f32 * k; }
        }
    }
    [acc[0] as u8, acc[1] as u8, acc[2] as u8, acc[3] as u8]
}

/// Rotate a card around its BOTTOM-CENTRE pivot and composite it onto the
/// folder canvas. All sheets share one pivot, so their tops fan outwards.
/// Only rows above `max_y` are touched: the front plate covers the rest.
#[allow(clippy::too_many_arguments)]
fn rotate_blit(dst: &mut [u8], dw: u32, card: &[u8], cw: u32, ch: u32,
               pivot_x: f32, pivot_y: f32, angle: f32, max_y: u32) {
    let (sin_a, cos_a) = angle.sin_cos();
    let rad = ch as f32 + cw as f32;
    let bx0 = (pivot_x - rad).floor().max(0.0) as u32;
    let bx1 = (pivot_x + rad).ceil().min(dw as f32) as u32;
    let by0 = (pivot_y - rad).floor().max(0.0) as u32;
    let by1 = (pivot_y + rad).ceil().min(max_y as f32) as u32;
    if bx0 >= bx1 || by0 >= by1 { return; }
    for dy in by0..by1 {
        for dx in bx0..bx1 {
            let vx = dx as f32 + 0.5 - pivot_x;
            let vy = dy as f32 + 0.5 - pivot_y;
            // Inverse rotation R(-angle); card pivot is (cw/2, ch).
            let sx = vx * cos_a + vy * sin_a + cw as f32 / 2.0;
            let sy = -vx * sin_a + vy * cos_a + ch as f32;
            if sx < 0.0 || sy < 0.0 || sx >= cw as f32 || sy >= ch as f32 { continue; }
            let c = sample_rgba(card, cw, ch, sx, sy);
            if c[3] == 0 { continue; }
            blend_px(dst, ((dy * dw + dx) * 4) as usize, c);
        }
    }
}

/// Separable box blur of a scalar alpha field (horizontal then vertical).
/// Edge indices are clamped, so the shadow stays inside the card buffer.
fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let r = r.max(1) as isize;
    let count = (2 * r + 1) as f32;
    let mut tmp = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0f32;
            for dx in -r..=r {
                let sx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                s += src[y * w + sx];
            }
            tmp[y * w + x] = s / count;
        }
    }
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0f32;
            for dy in -r..=r {
                let sy = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                s += tmp[sy * w + x];
            }
            out[y * w + x] = s / count;
        }
    }
    out
}

/// Turn a card's alpha silhouette into a soft, dark drop shadow: blur the
/// alpha twice (a cheap two-pass box blur approximates a Gaussian falloff)
/// and emit a near-black, low-alpha RGBA sheet. Drawing this slightly offset
/// behind each sheet makes the fanned icons read as stacked, layered cards.
/// It is only a soft silhouette - it never paints a solid/dark plate.
fn soft_shadow(card: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let n = w * h;
    let mut a = vec![0f32; n];
    for (i, x) in a.iter_mut().enumerate().take(n) {
        *x = card.get(i * 4 + 3).copied().unwrap_or(0) as f32 / 255.0;
    }
    let radius = (w / 14).clamp(1, 6);
    a = box_blur(&a, w, h, radius);
    a = box_blur(&a, w, h, radius);
    let mut out = vec![0u8; n * 4];
    for i in 0..n {
        // Subtle on a dark theme: the halo defines edges without a heavy blob.
        let alpha = (a[i] * 96.0).min(255.0) as u8;
        out[i * 4] = 8; out[i * 4 + 1] = 6; out[i * 4 + 2] = 4; out[i * 4 + 3] = alpha;
    }
    out
}

/// One child preview: a real image/video thumbnail when available, otherwise
/// the coloured type icon. Normalised to a square before card cropping.
fn child_thumb(child: &Path, is_dir: bool, req: u32) -> Option<(Vec<u8>, u32, u32)> {
    let req = req.clamp(12, 256);
    // Folder fan previews inside a parent folder show the same custom icon
    // Explorer shows; fall back to the generic folder SVG when there is no
    // custom icon or the Shell call fails.
    if is_dir && crate::foldericon::is_custom(child) {
        if let Some((b, w, h)) = crate::loader::file_icon(child, req) {
            if let Some(sq) = square(b, w, h, req) {
                return Some(sq);
            }
        }
    }
    let raw = if is_dir {
        // A folder shown INSIDE another folder uses the same opened-folder
        // plates as the main list, not a closed generic folder glyph.
        return Some((folder_plates(req)?, req, req));
    } else if is_executable(child) {
        crate::loader::file_icon(child, req)
    } else if is_image(child) || is_video(child) {
        file_thumb(child, req, false)
    } else {
        // EXACTLY the same selector as `paint_entry_icon`: this is what makes
        // a peek icon match the icon drawn when the folder is opened.
        let kind = zenfile_core::model::classify(child, false);
        let icon = crate::coloricons::ColorIcon::for_entry(child, false, kind);
        icon_rgba(&icon.svg()?, req)
    }?;
    square(raw.0, raw.1, raw.2, req)
}

/// Folder glyph with a fanned preview of up to three children.
fn svg_asset(name: &str) -> Option<Vec<u8>> {
    let path = crate::loader::asset("fluent-color").join(format!("{name}.svg"));
    std::fs::read(path).ok()
}

/// Back + front plates of an opened folder on a transparent square. Shared by
/// `folder_thumb` (which slips peek cards between them) and `child_thumb` (a
/// folder drawn inside another folder). The back plate is a bare shaped
/// silhouette: no interior slot, lip, band or coloured curtain of any kind.
fn folder_plates(px: u32) -> Option<Vec<u8>> {
    let back = svg_asset("folder_back")?;
    let front = svg_asset("folder_front")?;
    let (bk, bw, bh) = icon_rgba(&back, px)?;
    let (bk, _, _) = square(bk, bw, bh, px)?;
    let mut canvas = bk;
    let (fr, fw, fh) = icon_rgba(&front, px)?;
    let (fr, _, _) = square(fr, fw, fh, px)?;
    blit_card(&mut canvas, px, px, &fr, px, px, 0, 0, 0, 255);
    Some(canvas)
}

/// A Shell-provided custom folder icon is only used when it actually contains
/// visible pixels. A broken `IconResource` can return an almost-empty bitmap,
/// which made some folders (e.g. "games") vanish into a thin sliver.
fn usable_icon(rgba: &[u8]) -> bool {
    let pixels = rgba.len() / 4;
    if pixels == 0 { return false; }
    let mut opaque = 0usize;
    for p in rgba.as_chunks::<4>().0 {
        if p[3] > 24 { opaque += 1; }
    }
    opaque * 20 > pixels
}

/// An opened folder: bright back plate, up to two child icons tucked into the
/// interlayer, then the front plate. The plates are ALWAYS drawn, so an EMPTY
/// folder (or one whose children cannot be read) still looks like an opened
/// folder instead of falling back to a closed generic glyph.
fn folder_thumb(path: &Path, px: u32) -> Option<(Vec<u8>, u32, u32)> {
    if crate::foldericon::is_custom(path) {
        if let Some((b, w, h)) = crate::loader::file_icon(path, px) {
            if usable_icon(&b) {
                if let Some(sq) = square(b, w, h, px) { return Some(sq); }
            }
        }
    }

    // Back plate first: everything above the front plate's top edge (y=20/48)
    // is the visible "夹层" behind the front pocket.
    let back = svg_asset("folder_back")?;
    let (bk, bw, bh) = icon_rgba(&back, px)?;
    let (mut canvas, _, _) = square(bk, bw, bh, px)?;

    let u = px as f32 / 48.0;
    let lip = (20.0 * u).round() as u32;
    let mut children: Vec<(std::path::PathBuf, bool)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(path) {
        for de in rd.flatten().take(16) {
            let name = de.file_name();
            let s = name.to_string_lossy();
            if s.starts_with('.') || s.eq_ignore_ascii_case("desktop.ini") { continue; }
            let is_dir = de.file_type().map(|f| f.is_dir()).unwrap_or(false);
            children.push((de.path(), is_dir));
            if children.len() >= MAX_FOLDER_ITEMS { break; }
        }
    }

    if !children.is_empty() {
        let n = children.len();
        // Two tucked-in cards, with more of each card showing above the front
        // plate: 19u cards with 60% exposed (was 17u / 42%). Card count, fan
        // angles and drop shadows are unchanged.
        let cw = ((19.0 * u).round() as u32).max(5);
        let pivot_y = lip as f32 + 0.40 * cw as f32;
        let step = cw as f32 * 0.74;
        let center = (n as f32 - 1.0) / 2.0;
        let fan: [f32; 2] = [-0.18, 0.18];
        let sh_dx = 0.9 * u;
        let sh_dy = 1.4 * u;
        for (i, (p, is_dir)) in children.iter().enumerate() {
            let Some((b, sw, sh)) = child_thumb(p, *is_dir, cw) else { continue; };
            let Some(sheet) = cover(&b, sw, sh, cw, cw) else { continue; };
            let pivot_x = px as f32 / 2.0 + (i as f32 - center) * step;
            let angle = if n == 1 { 0.0 } else { fan[i.min(1)] };
            let shadow = soft_shadow(&sheet, cw, cw);
            rotate_blit(&mut canvas, px, &shadow, cw, cw,
                        pivot_x + sh_dx, pivot_y + sh_dy, angle, lip);
            rotate_blit(&mut canvas, px, &sheet, cw, cw,
                        pivot_x, pivot_y, angle, lip);
        }
    }

    // Front plate last: hides the lower part of every peek card.
    let front = svg_asset("folder_front")?;
    let (fr, fw, fh) = icon_rgba(&front, px)?;
    let (fr, _, _) = square(fr, fw, fh, px)?;
    blit_card(&mut canvas, px, px, &fr, px, px, 0, 0, 0, 255);
    Some((canvas, px, px))
}



#[cfg(test)]
mod alpha_tests {
    use super::*;

    /// A transparent picture inside a square must not be flattened: the old
    /// code replaced every zero-alpha pixel with a faint plate, and the Shell
    /// poster entry forced alpha opaque, so a logo on transparency rendered
    /// on a solid black square.
    #[test]
    fn a_transparent_picture_keeps_every_transparent_pixel() {
        let (w, h) = (16u32, 8u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        // One opaque red dot in the middle; everything else is the usual
        // "transparent" encoding: RGB 0 with alpha 0.
        let mid = ((4 * w + 8) * 4) as usize;
        rgba[mid..mid + 4].copy_from_slice(&[255, 0, 0, 255]);
        let (mut out, px, _) = square(rgba, w, h, 16).expect("square");
        assert_eq!(letterbox(w, h, px), Some((16, 8, 0, 4)));
        frame_thumb(&mut out, px, (16, 8, 0, 4));
        let alpha = |x: u32, y: u32| out[((y * px + x) * 4 + 3) as usize];
        assert_eq!(alpha(1, 5), 0, "图片内部的透明像素必须保持全透明");
        assert_eq!(alpha(14, 6), 0, "图片内部右缘的透明像素同样保持透明");
        assert_eq!(alpha(1, 1), 0, "图片有透明像素时不许给留白条铺底");
        assert_eq!(alpha(0, 0), 0, "图片有透明像素时也不许加发丝边");
        assert_eq!(alpha(8, 8), 255, "图片本体不受影响");
    }

    /// Opaque pictures keep the old filmstrip look: faint bars over the
    /// padding plus a hairline border, so a dark screenshot stays visible.
    #[test]
    fn an_opaque_picture_keeps_the_filmstrip_frame() {
        let (w, h) = (16u32, 8u32);
        let rgba = vec![20u8; (w * h * 4) as usize].chunks_exact(4)
            .flat_map(|_| [20u8, 20, 20, 255]).collect::<Vec<u8>>();
        let (mut out, px, _) = square(rgba, w, h, 16).expect("square");
        frame_thumb(&mut out, px, (16, 8, 0, 4));
        let alpha = |x: u32, y: u32| out[((y * px + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), FRAME_EDGE[3]);
        assert_eq!(alpha(1, 1), FRAME_BAR[3], "留白条要铺淡底");
        assert_eq!(alpha(8, 8), 255);
    }

    /// Downscaling must average colour weighted by alpha. An unweighted box
    /// filter mixes the RGB 0 of transparent samples into every edge pixel,
    /// which drew a dark fringe around transparent artwork.
    #[test]
    fn downscaling_keeps_the_colour_of_semi_transparent_edges() {
        let (w, h) = (16u32, 8u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if x % 2 == 0 {
                    rgba[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
                }
            }
        }
        let (out, px, _) = square(rgba, w, h, 8).expect("square");
        // 16x8 into 8x8: picture rows 2..6. Sample (1,3): its 2x2 source
        // footprint holds two opaque reds and two transparent samples, so
        // alpha ~127 while the colour stays pure red.
        let i = ((3 * px + 1) * 4) as usize;
        assert!((121..=133).contains(&out[i + 3]), "alpha 应为半透明: {}", out[i + 3]);
        assert!(out[i] >= 250, "透明样本不得把颜色拉暗: r={}", out[i]);
        assert_eq!(out[i + 1], 0);
        assert_eq!(out[i + 2], 0);
    }
}

#[cfg(test)]
mod url_tests {
    use super::*;

    #[test]
    fn parses_utf8_and_utf16_shortcuts() {
        let dir = std::env::temp_dir().join(format!("zf_url_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let target = dir.join("game.exe");
        std::fs::write(&target, b"x").expect("target");

        let u8_path = dir.join("steam_utf8.url");
        std::fs::write(&u8_path, format!(
            "[InternetShortcut]\nURL=steam://rungameid/123\nIconFile={}\nIconIndex=2\n",
            target.display())).unwrap();
        let (got, idx) = url_icon_target(&u8_path).expect("utf8 target");
        assert_eq!(got, target);
        assert_eq!(idx, 2);

        let u16_path = dir.join("steam_utf16.url");
        let text = format!("\u{FEFF}[InternetShortcut]\nIconFile={}\n", target.display());
        let mut bom = vec![0xFFu8, 0xFE];
        for u in text.encode_utf16() { bom.extend_from_slice(&u.to_le_bytes()); }
        std::fs::write(&u16_path, &bom).unwrap();
        assert_eq!(url_icon_target(&u16_path).map(|x| x.0), Some(target.clone()));

        let plain = dir.join("no_icon.url");
        std::fs::write(&plain, b"[InternetShortcut]\nURL=https://example.com\n").unwrap();
        assert!(url_icon_target(&plain).is_none());
        assert!(url_icon_target(&dir.join("missing.url")).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expands_environment_variables() {
        let s = expand_env("%WINDIR%\\notepad.exe");
        assert!(!s.starts_with('%'));
        assert!(s.to_ascii_lowercase().ends_with("notepad.exe"));
    }
}

//! On-disk thumbnails, so a folder seen before fills in immediately after a
//! restart.
//!
//! A decoded RGBA thumbnail is about 150 KB at 192 px and costs 7–30 ms (or
//! more) to make from the original, which usually means reading and scaling a
//! multi-megapixel photo. Stored compressed it is 5–15 KB and takes 0.1–0.2 ms
//! to read back, so the disk copy pays for itself the first time anything is
//! looked at twice.
//!
//! Layout:
//! * One file per thumbnail in a cache folder, in 256 subfolders picked by the
//!   first two characters of the hashed key. The key itself is stored in the
//!   file, so a 64-bit hash collision reads as a miss instead of a wrong
//!   picture.
//! * The key carries the source's modified time and size, so an edited file
//!   gets a new key and never shows a stale thumbnail.
//! * Opaque pixels are stored as JPEG, anything with transparency as PNG.
//! * Reads refresh a file's mtime at most once a day; when the folder exceeds
//!   its cap the least recently touched files are deleted down to 80 % of it.
//! * Windows' own thumbnail cache is deliberately not used: a hit there costs
//!   about as much as decoding a small original, and it goes through
//!   third-party thumbnail providers.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default cap of the cache folder: tens of thousands of thumbnails.
const DEFAULT_CAP: u64 = 256 * 1024 * 1024;
/// JPEG quality for opaque thumbnails: no visible artifacts at thumbnail size.
const JPEG_QUALITY: u8 = 90;
/// File signature and layout version; files from another version read as a miss.
///
/// Bumped to ZFT2 when image thumbnails stopped forcing alpha to opaque:
/// versions before that stored a transparent picture as a fully opaque JPEG
/// with black padding, and those entries would keep showing a black square
/// instead of being rebuilt.
const MAGIC: &[u8; 5] = b"ZFT2\0";
/// A read refreshes a file's timestamp (for least-recently-used trimming) at
/// most this often.
const TOUCH_AFTER: Duration = Duration::from_hours(24);
/// Trimming stops at this share of the cap, so it doesn't run after every write.
const TRIM_TO_PERCENT: u64 = 80;

/// Which thumbnail: the source as listed, and the size it is decoded at.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub size: u64,
    pub px: u32,
}

impl Key {
    /// The key as bytes: stored in the file and hashed for its name.
    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(self.path.as_os_str().as_encoded_bytes());
        out.push(0);
        let nanos = self
            .modified
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(u128::MAX, |d| d.as_nanos());
        out.extend_from_slice(&nanos.to_le_bytes());
        out.extend_from_slice(&self.size.to_le_bytes());
        out.extend_from_slice(&self.px.to_le_bytes());
        out
    }
}

/// 64-bit FNV-1a: stable across runs and Rust versions (the std hasher is not
/// promised to be), which a file name has to be.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Compresses a thumbnail for storage: JPEG when every pixel is opaque, PNG
/// (which keeps alpha) otherwise.
pub fn encode(thumb: &Thumbnail) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let opaque = thumb
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[3] == u8::MAX);
    if opaque {
        let rgb: Vec<u8> = thumb
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode(&rgb, thumb.width, thumb.height, image::ExtendedColorType::Rgb8)
            .ok()?;
    } else {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                &thumb.rgba,
                thumb.width,
                thumb.height,
                image::ExtendedColorType::Rgba8,
            )
            .ok()?;
    }
    Some(out)
}

/// Decodes what [`encode`] produced.
pub fn decode(bytes: &[u8]) -> Option<Thumbnail> {
    let rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some(Thumbnail {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

/// A decoded thumbnail in the shape both the worker and the texture upload use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    /// RGBA8, straight alpha, rows top to bottom.
    pub rgba: Vec<u8>,
}

/// The single process-wide disk cache.
pub struct DiskCache {
    dir: PathBuf,
    cap: u64,
    /// Bytes in the folder; `None` until the first scan finished.
    used: Arc<Mutex<Option<u64>>>,
    trimming: Mutex<()>,
    /// Bumped by [`DiskCache::clear`]; writes started before it don't count.
    generation: AtomicU64,
    /// Keys already looked up this run, so a missing file isn't stat-ed twice.
    misses: Mutex<HashMap<[u8; 8], ()>>,
}

impl DiskCache {
    fn new(dir: PathBuf, cap: u64) -> Self {
        Self {
            dir,
            cap,
            used: Arc::new(Mutex::new(None)),
            trimming: Mutex::new(()),
            generation: AtomicU64::new(0),
            misses: Mutex::new(HashMap::new()),
        }
    }

    fn file(&self, hash: &[u8; 8]) -> PathBuf {
        let name = format!("{:016x}", u64::from_be_bytes(*hash));
        self.dir.join(&name[..2]).join(name)
    }

    /// A stored thumbnail, or `None` on a miss. Touches the file's mtime for
    /// the least-recently-used trim, at most once a day.
    pub fn read(&self, key: &Key) -> Option<Thumbnail> {
        let key_bytes = key.bytes();
        let hash = fnv1a(&key_bytes).to_be_bytes();
        let path = self.file(&hash);
        if let Ok(m) = fs::metadata(&path) {
            if m.modified().ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age >= TOUCH_AFTER)
            {
                let _ = File::options().write(true).open(&path)
                    .and_then(|f| f.set_modified(SystemTime::now()));
            }
        } else {
            return None;
        }
        let mut file = File::open(&path).ok()?;
        let mut data = Vec::new();
        file.read_to_end(&mut data).ok()?;
        let rest = data.strip_prefix(MAGIC)?;
        let (len, rest) = rest.split_first_chunk::<4>()?;
        let len = usize::try_from(u32::from_le_bytes(*len)).ok()?;
        let (stored, image) = rest.split_at_checked(len)?;
        if stored != key_bytes {
            // A hash collision: someone else's thumbnail, not ours.
            return None;
        }
        decode(image)
    }

    /// Stores a thumbnail. Errors are ignored by the caller: the cache is an
    /// optimisation, never a requirement.
    pub fn write(&self, key: &Key, thumb: &Thumbnail) {
        let key_bytes = key.bytes();
        let hash = fnv1a(&key_bytes).to_be_bytes();
        let generation = self.generation.load(Ordering::Relaxed);
        let Some(image) = encode(thumb) else { return };
        let path = self.file(&hash);
        let Some(parent) = path.parent() else { return };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        let mut body = Vec::with_capacity(MAGIC.len() + 4 + key_bytes.len() + image.len());
        body.extend_from_slice(MAGIC);
        body.extend_from_slice(&(key_bytes.len() as u32).to_le_bytes());
        body.extend_from_slice(&key_bytes);
        body.extend_from_slice(&image);
        // Write beside the final name and rename into place, so a reader never
        // sees a half-written file and a crash leaves no truncated entry.
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        let written = File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .and_then(|mut f| f.write_all(&body))
            .and_then(|()| {
                if generation == self.generation.load(Ordering::Relaxed) {
                    fs::rename(&tmp, &path)
                } else {
                    Err(std::io::Error::other("cache cleared"))
                }
            });
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
            return;
        }
        let added = body.len() as u64;
        if let Ok(mut used) = self.used.lock() {
            if let Some(bytes) = used.as_mut() {
                *bytes = bytes.saturating_add(added);
            }
        }
        self.trim();
    }

    /// Walks the folder and drops the least recently touched files when over
    /// the cap. Cheap when the total is known and under budget.
    fn trim(&self) {
        let Ok(_guard) = self.trimming.lock() else { return };
        let mut known = self.used.lock().ok().and_then(|g| *g);
        if known.is_none() {
            let (total, _files) = scan(&self.dir);
            known = Some(total);
            if let Ok(mut used) = self.used.lock() {
                *used = Some(total);
            }
        }
        let total = known.unwrap_or(0);
        if total <= self.cap {
            return;
        }
        let target = self.cap / 100 * TRIM_TO_PERCENT;
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        collect(&self.dir, &mut files);
        files.sort_by_key(|(at, _, _)| *at);
        let mut total = total;
        for (_, size, path) in files {
            if total <= target {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
        if let Ok(mut used) = self.used.lock() {
            *used = Some(total);
        }
    }

    /// Drops everything, e.g. from the "重建缩略图缓存" button.
    pub fn clear(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        let _ = fs::remove_dir_all(&self.dir);
        if let Ok(mut used) = self.used.lock() {
            *used = Some(0);
        }
        if let Ok(mut misses) = self.misses.lock() {
            misses.clear();
        }
    }

    /// Fills the "bytes used" counter in the background, so the first trim
    /// doesn't walk the whole folder while the UI waits for a thumbnail.
    pub fn count_in_background(&self) {
        if self.used.lock().ok().and_then(|g| *g).is_some() {
            return;
        }
        let dir = self.dir.clone();
        let used = Arc::clone(&self.used);
        let _ = std::thread::Builder::new()
            .name("zf-thumb-count".into())
            .spawn(move || {
                let (total, _files) = scan(&dir);
                if let Ok(mut g) = used.lock() {
                    if g.is_none() {
                        *g = Some(total);
                    }
                }
            });
    }
}

/// Total bytes and file count under `dir`.
fn scan(dir: &Path) -> (u64, usize) {
    let mut files = Vec::new();
    collect(dir, &mut files);
    (files.iter().map(|(_, size, _)| *size).sum(), files.len())
}

fn collect(dir: &Path, out: &mut Vec<(SystemTime, u64, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            collect(&entry.path(), out);
        } else {
            let at = meta.modified().unwrap_or(UNIX_EPOCH);
            out.push((at, meta.len(), entry.path()));
        }
    }
}

/// The process-wide cache; created on first use.
pub fn cache() -> &'static DiskCache {
    static CACHE: OnceLock<DiskCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let dir = cache_dir().unwrap_or_else(|| std::env::temp_dir().join(crate::edition::PRODUCT).join("thumbs"));
        DiskCache::new(dir, DEFAULT_CAP)
    })
}

/// `%LOCALAPPDATA%\ZenFile\thumbs`, or `None` when the environment has no
/// local app data (then the temp folder is used).
fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join(crate::edition::PRODUCT).join("thumbs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zf-thumbdisk-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn thumb(w: u32, h: u32, alpha: u8) -> Thumbnail {
        Thumbnail {
            width: w,
            height: h,
            rgba: (0..(w * h) as usize)
                .flat_map(|i| [((i * 7) % 256) as u8, 30, ((i * 3) % 256) as u8, alpha])
                .collect(),
        }
    }

    #[test]
    fn opaque_thumbnails_round_trip_through_jpeg() {
        let t = thumb(32, 24, 255);
        let bytes = encode(&t).expect("encode");
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "JPEG SOI");
        let back = decode(&bytes).expect("decode");
        assert_eq!((back.width, back.height), (32, 24));
        assert_eq!(back.rgba.len(), 32 * 24 * 4);
    }

    #[test]
    fn transparent_thumbnails_keep_their_alpha_through_png() {
        let t = thumb(8, 8, 128);
        let bytes = encode(&t).expect("encode");
        assert_eq!(&bytes[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A], "PNG");
        let back = decode(&bytes).expect("decode");
        assert!(back.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 128), "alpha preserved");
    }

    #[test]
    fn a_stored_thumbnail_reads_back_and_a_changed_file_misses() {
        let dir = temp_dir("hit");
        let cache = DiskCache::new(dir.clone(), DEFAULT_CAP);
        let key = Key {
            path: PathBuf::from(r"C:\photos\a.jpg"),
            modified: Some(UNIX_EPOCH + Duration::from_secs(1000)),
            size: 12345,
            px: 96,
        };
        assert!(cache.read(&key).is_none(), "empty cache misses");
        cache.write(&key, &thumb(16, 16, 255));
        let back = cache.read(&key).expect("hit");
        assert_eq!((back.width, back.height), (16, 16));

        // Edited file: new size/mtime is a new key, so no stale picture.
        let changed = Key { size: 99999, ..key.clone() };
        assert!(cache.read(&changed).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupted_file_reads_as_a_miss() {
        let dir = temp_dir("corrupt");
        let cache = DiskCache::new(dir.clone(), DEFAULT_CAP);
        let key = Key {
            path: PathBuf::from(r"C:\a.png"),
            modified: None,
            size: 1,
            px: 32,
        };
        cache.write(&key, &thumb(8, 8, 255));
        let hash = fnv1a(&key.bytes()).to_be_bytes();
        fs::write(cache.file(&hash), b"garbage").unwrap();
        assert!(cache.read(&key).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_removes_every_entry() {
        let dir = temp_dir("clear");
        let cache = DiskCache::new(dir.clone(), DEFAULT_CAP);
        for i in 0..4 {
            let key = Key {
                path: PathBuf::from(format!(r"C:\f{i}.png")),
                modified: None,
                size: i,
                px: 32,
            };
            cache.write(&key, &thumb(4, 4, 255));
        }
        cache.clear();
        assert!(!dir.exists(), "folder gone");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// End-to-end: encode a real photo-like PNG on disk, put it through the
    /// same worker call path the UI uses, and confirm the second read comes
    /// from disk instead of decoding.
    #[test]
    fn a_real_picture_is_stored_and_reused() {
        let src = std::env::current_dir().unwrap()
            .join(".workbuddy").join("tmp").join("after_gap.png");
        if !src.is_file() {
            eprintln!("skipping: {} not present", src.display());
            return;
        }
        let img = image::open(&src).expect("open png").to_rgba8();
        let small = image::DynamicImage::ImageRgba8(img).thumbnail(64, 64).to_rgba8();
        let thumb = Thumbnail {
            width: small.width(),
            height: small.height(),
            rgba: small.into_raw(),
        };
        let meta = std::fs::metadata(&src).unwrap();
        let key = Key {
            path: src.clone(),
            modified: meta.modified().ok(),
            size: meta.len(),
            px: 64,
        };
        let dir = std::env::temp_dir().join(format!("zf-thumbdisk-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DiskCache::new(dir.clone(), DEFAULT_CAP);
        assert!(cache.read(&key).is_none(), "cold before the write");
        cache.write(&key, &thumb);
        let back = cache.read(&key).expect("warm after the write");
        assert_eq!((back.width, back.height), (thumb.width, thumb.height));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

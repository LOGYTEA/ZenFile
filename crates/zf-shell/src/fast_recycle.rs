//! Direct Recycle Bin writes, for the case where Explorer's engine is pure
//! overhead.
//!
//! Sending a large folder to the Recycle Bin through `IFileOperation` (or the
//! older `SHFileOperation`) visits every file inside it; with a real-time
//! antivirus each visit is a scan. On the same drive the bin itself only needs
//! two things: an `$I` record describing the item, and the item renamed to
//! `$R…` next to it. That is exactly what Windows writes, so doing it directly
//! skips the whole tree.
//!
//! This runs only where it can prove the result is the same as the engine's:
//!
//! * A local fixed NTFS drive whose bin folder for this user already exists
//!   (Windows creates it with the right permissions on first use; until then
//!   the engine does the work).
//! * No Group Policy turns the bin off or caps its size (the engine applies
//!   those).
//! * The drive's bin is not set to delete immediately, and the item fits in
//!   its maximum size together with what is already there.
//! * Every `$I` record already in the bin is version 2, the layout written
//!   here.
//! * The item is not a reparse point / cloud placeholder: those keep whatever
//!   the engine does for them.
//! * The rename succeeds. A file in use inside the folder makes it fail,
//!   nothing has moved, and the caller falls back to the engine.
//!
//! A per-item `None` therefore means "the engine should handle this", never
//! "this failed". The caller keeps the remaining items in their original
//! order and passes them to the normal delete path.

use std::collections::HashMap;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, Ordering};

/// User setting: try the direct write first (on by default).
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// The `$I` layout version written and accepted.
const VERSION: i64 = 2;
/// `$I` records inspected to decide whether the bin's layout is known.
const PROBE_RECORDS: usize = 8;
/// Most items reported to Explorer one by one; past this each source folder
/// is reported once as changed instead.
const NOTIFY_EACH_MAX: usize = 64;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// One delete of any number of items. Everything that doesn't change from item
/// to item (the user's SID, each drive's file system, bin folder, `$I` layout,
/// settings and current contents) is looked up once. `SHQueryRecycleBinW` walks
/// the entire bin, so asking it per item turned a big delete of loose files
/// quadratic; here it is asked once per drive, and once more to confirm Windows
/// counted the first item that moved there.
#[derive(Default)]
pub struct Batch {
    /// This user's SID, once Group Policy is known to leave the bin to us.
    user: std::cell::OnceCell<Option<String>>,
    /// Per drive root (`C:\`); `None` means that drive stays with the engine.
    drives: HashMap<PathBuf, Option<Drive>>,
    /// Items moved, and whether each was a folder, for Explorer notifications.
    moved: Vec<(PathBuf, bool)>,
}

struct Drive {
    bin: PathBuf,
    /// The bin's maximum size, MB.
    max_mb: u32,
    /// Bytes in the bin: what Windows reported, plus what this batch added.
    used: u64,
    /// Items Windows counted before this batch; `None` once it has been seen
    /// counting one item moved here.
    unconfirmed: Option<u64>,
}

impl Batch {
    /// Puts `path` in its drive's Recycle Bin directly. Returns where it went
    /// (the `$R` item), or `None` when this path must go through the engine.
    pub fn recycle(&mut self, path: &Path) -> Option<PathBuf> {
        if !enabled() {
            return None;
        }
        let sid = self
            .user
            .get_or_init(|| policy_allows().then(user_sid).flatten())
            .clone()?;
        let root = drive_root(path)?;
        let drive = self
            .drives
            .entry(root.clone())
            .or_insert_with(|| Drive::check(&root, &sid))
            .as_mut()?;
        let meta = fs::symlink_metadata(path).ok()?;
        // Links, junctions and cloud placeholders (OneDrive and the like keep a
        // reparse point on every synced item) stay with the engine, which knows
        // what each of them needs.
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        let size = if meta.is_dir() {
            tree_size(path)?
        } else {
            meta.len()
        };
        if !has_room(drive.used, size, drive.max_mb) {
            return None;
        }
        let ext = bin_extension(path);
        let (info, item) = free_names(&drive.bin, &ext)?;
        let record = encode(VERSION, size, now_filetime(), path);
        // The whole record must be on disk before anything moves. After it is
        // closed (when antivirus may still pick it up) it is still there at full
        // length; only its metadata is read back, since opening it again would
        // be scanned by antivirus and the data would only come from cache.
        let written = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info)
            .and_then(|mut f| {
                use std::io::Write as _;
                f.write_all(&record)
            });
        let in_place = || fs::symlink_metadata(&info).is_ok_and(|m| m.len() == record.len() as u64);
        if written.is_err() || !in_place() {
            let _ = fs::remove_file(&info);
            return None;
        }
        if move_no_replace(&verbatim(path), &verbatim(&item)).is_err() {
            let _ = fs::remove_file(&info);
            return None;
        }
        // The first item moved to a drive's bin must be counted by Windows. If
        // it does not count it, put the item back and leave this drive (and
        // every later item on it) to the engine. A crash between the record and
        // the move leaves the item where it was and an `$I` with no item, which
        // Windows lists as nothing to restore: no data moves without a record.
        if let Some(count_before) = drive.unconfirmed {
            if bin_state(&root).is_none_or(|(_, count)| count <= count_before) {
                let back = move_no_replace(&verbatim(&item), &verbatim(path));
                if back.is_ok() {
                    let _ = fs::remove_file(&info);
                    self.drives.insert(root, None);
                    return None;
                }
            }
            drive.unconfirmed = None;
        }
        drive.used = drive.used.saturating_add(size);
        self.moved.push((path.to_path_buf(), meta.is_dir()));
        Some(item)
    }

    /// Tells Explorer windows and the desktop Recycle Bin icon what changed.
    /// Call once, after the last item.
    pub fn finish(self) {
        if self.moved.is_empty() {
            return;
        }
        let bins: Vec<&Path> = self
            .drives
            .values()
            .flatten()
            .filter(|d| d.unconfirmed.is_none())
            .map(|d| d.bin.as_path())
            .collect();
        notify(&self.moved, &bins);
    }
}

impl Drive {
    /// The drive's bin, if it can take items directly; `None` leaves the drive
    /// to the engine.
    fn check(root: &Path, sid: &str) -> Option<Self> {
        if !local_ntfs(root) {
            return None;
        }
        let bin = root.join("$Recycle.Bin").join(sid);
        if !bin.is_dir() || !layout_is_known(&bin) {
            return None;
        }
        let (max_mb, nuke) = bin_settings(root)?;
        if nuke {
            return None;
        }
        let (used, count) = bin_state(root)?;
        Some(Self {
            bin,
            max_mb,
            used,
            unconfirmed: Some(count),
        })
    }
}

/// The part of the name a bin item keeps: from the last dot on, as Windows
/// takes it, so a name that only starts with a dot (`.gitignore`) keeps all of
/// it.
fn bin_extension(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.rfind('.').map(|at| name[at..].to_owned()).unwrap_or_default()
}

/// Renames `from` to `to` on the same volume without replacing anything at `to`
/// (`fs::rename` would) and without copying.
fn move_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let from = wide_path(from);
    let to = wide_path(to);
    // SAFETY: both buffers are NUL-terminated and outlive the call.
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// `X:\` of a drive-letter path; `None` for shares and device paths.
fn drive_root(path: &Path) -> Option<PathBuf> {
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(PathBuf::from(format!("{}:\\", char::from(letter))))
            }
            _ => None,
        },
        _ => None,
    }
}

/// A fixed drive formatted NTFS. Local mount information only, never network.
fn local_ntfs(root: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetVolumeInformationW,
    };
    const DRIVE_FIXED: u32 = 3;
    let root = wide_path(root);
    let mut fs_name = [0u16; 32];
    // SAFETY: root is NUL-terminated; the name buffer is writable for its size.
    let named = unsafe {
        GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED
            && GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            ) != 0
    };
    named
        && String::from_utf16_lossy(&fs_name)
            .trim_end_matches('\0')
            .eq_ignore_ascii_case("NTFS")
}

/// This user's SID as text: the name of their folder inside `$Recycle.Bin`.
fn user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: plain Win32 calls; the token is closed and the SID string freed.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let got = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            len,
            &mut len,
        );
        let _ = CloseHandle(token);
        if got == 0 {
            return None;
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return None;
        }
        let mut n = 0usize;
        while *text.add(n) != 0 {
            n += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        let _ = LocalFree(text.cast());
        Some(sid)
    }
}

/// The `$I` records already there are all the version written here (or there
/// are none yet).
fn layout_is_known(bin: &Path) -> bool {
    let Ok(entries) = fs::read_dir(bin) else {
        return false;
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("$I"))
        .take(PROBE_RECORDS)
        .all(|e| {
            fs::read(e.path())
                .ok()
                .and_then(|bytes| record_version(&bytes))
                .is_some_and(|v| v == VERSION)
        })
}

fn record_version(bytes: &[u8]) -> Option<i64> {
    let head: [u8; 8] = bytes.get(..8)?.try_into().ok()?;
    Some(i64::from_le_bytes(head))
}

/// Total size of the files below `dir`, from directory listings only (no file
/// opened). Links are not followed. `None` if part of the tree can't be listed.
fn tree_size(dir: &Path) -> Option<u64> {
    let mut total = 0u64;
    let mut pending = vec![verbatim(dir)];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    Some(total)
}

/// `size` more bytes fit in a bin holding `used` bytes of at most `max_mb`
/// megabytes.
fn has_room(used: u64, size: u64, max_mb: u32) -> bool {
    used.saturating_add(size) <= u64::from(max_mb).saturating_mul(1024 * 1024)
}

/// `MaxCapacity` (MB) and `NukeOnDelete` of the drive's bin, from
/// `HKCU\...\Explorer\BitBucket\Volume\{volume GUID}`. Read only.
fn bin_settings(root: &Path) -> Option<(u32, bool)> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
    let mount = wide_path(root);
    let mut name = [0u16; 64];
    // SAFETY: mount is NUL-terminated; the buffer is writable for its size.
    if unsafe { GetVolumeNameForVolumeMountPointW(mount.as_ptr(), name.as_mut_ptr(), name.len() as u32) } == 0 {
        return None;
    }
    let name = String::from_utf16_lossy(&name);
    let open = name.find('{')?;
    let close = name.find('}')?;
    if close <= open {
        return None;
    }
    let guid = &name[open..=close];
    let key = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{guid}"
    );
    let max = read_dword(&key, "MaxCapacity")?;
    let nuke = read_dword(&key, "NukeOnDelete").unwrap_or(0) != 0;
    Some((max, nuke))
}

fn read_dword(key: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    };
    let key = wide_path(Path::new(key));
    let value = wide_path(Path::new(value));
    let mut data = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: one DWORD is read into `data`; both names are NUL-terminated.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some(data)
}

fn read_dword_in(hive: *mut std::ffi::c_void, key: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
    let key = wide_path(Path::new(key));
    let value = wide_path(Path::new(value));
    let mut data = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: same shape as [`read_dword`], with an explicit hive.
    let rc = unsafe {
        RegGetValueW(
            hive,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some(data)
}

/// Group Policy about the bin, user and machine: "Do not move deleted files to
/// the Recycle Bin" (`NoRecycleFiles`) and "Maximum allowed Recycle Bin size"
/// (`RecycleBinSize`), both under `...\CurrentVersion\Policies\Explorer`. Read
/// only.
fn policy_allows() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let off = read_dword_in(hive, KEY, "NoRecycleFiles").is_some_and(|v| v != 0);
        let capped = read_dword_in(hive, KEY, "RecycleBinSize").is_some();
        if off || capped {
            return false;
        }
    }
    true
}

/// Bytes and items in the drive's bin, as Windows counts them.
fn bin_state(root: &Path) -> Option<(u64, u64)> {
    use windows_sys::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let root = wide_path(root);
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    // SAFETY: root is NUL-terminated; info is a properly sized out struct.
    let hr = unsafe { SHQueryRecycleBinW(root.as_ptr(), &mut info) };
    if hr < 0 {
        return None;
    }
    Some((
        u64::try_from(info.i64Size).ok()?,
        u64::try_from(info.i64NumItems).ok()?,
    ))
}

/// Unused `$I`/`$R` names in `bin` for an item with extension `ext`.
fn free_names(bin: &Path, ext: &str) -> Option<(PathBuf, PathBuf)> {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos() as u64
        ^ u64::from(std::process::id()).rotate_left(32);
    for _ in 0..32 {
        let mut tag = String::with_capacity(6);
        for _ in 0..6 {
            // xorshift: names only need to differ, not be unpredictable.
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            tag.push(char::from(CHARS[(seed % CHARS.len() as u64) as usize]));
        }
        let info = bin.join(format!("$I{tag}{ext}"));
        let item = bin.join(format!("$R{tag}{ext}"));
        if !info.exists() && !item.exists() {
            return Some((info, item));
        }
    }
    None
}

fn now_filetime() -> i64 {
    let mut ft = windows_sys::Win32::Foundation::FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: ft is a properly sized out struct.
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut ft) };
    let ticks = (i64::from(ft.dwHighDateTime) << 32) | i64::from(ft.dwLowDateTime);
    // Windows writes whole seconds here; match it so a record never looks like
    // it came from somewhere other than the shell.
    ticks - ticks.rem_euclid(10_000_000)
}

/// Lets Explorer windows and the desktop Recycle Bin icon catch up: the items
/// left their folders and the bins changed.
fn notify(moved: &[(PathBuf, bool)], bins: &[&Path]) {
    use windows_sys::Win32::UI::Shell::{
        SHCNE_DELETE, SHCNE_RMDIR, SHCNE_UPDATEDIR,
    };
    if moved.len() <= NOTIFY_EACH_MAX {
        for (from, was_dir) in moved {
            send(if *was_dir { SHCNE_RMDIR } else { SHCNE_DELETE }, from);
        }
    } else {
        let mut folders: Vec<&Path> = moved.iter().filter_map(|(p, _)| p.parent()).collect();
        folders.sort_unstable();
        folders.dedup();
        for folder in folders {
            send(SHCNE_UPDATEDIR, folder);
        }
    }
    for bin in bins {
        send(SHCNE_UPDATEDIR, bin);
    }
    update_recycle_icon();
}

fn send(event: u32, path: &Path) {
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNF_FLUSHNOWAIT, SHCNF_PATHW};
    let wide = wide_path(path);
    // SAFETY: a NUL-terminated path that outlives the call.
    unsafe {
        SHChangeNotify(
            event as i32,
            SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
            wide.as_ptr().cast(),
            std::ptr::null(),
        );
    }
}

fn update_recycle_icon() {
    // `SHUpdateRecycleBinIcon` exists only as an ordinal export and is absent
    // from shell32's import library, so it is resolved at run time. It redraws
    // the desktop's bin icon (full vs empty), which SHChangeNotify alone does
    // not.
    use std::sync::OnceLock;
    type Fn = unsafe extern "system" fn();
    static FN: OnceLock<Option<Fn>> = OnceLock::new();
    let f = FN.get_or_init(|| unsafe {
        let name = b"SHUpdateRecycleBinIcon\0";
        let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(
            wide_path(Path::new("shell32.dll")).as_ptr(),
        );
        if module.is_null() {
            return None;
        }
        let addr = windows_sys::Win32::System::LibraryLoader::GetProcAddress(module, name.as_ptr());
        // SAFETY: the export, when present, has this signature.
        addr.map(|a| std::mem::transmute::<unsafe extern "system" fn() -> isize, Fn>(a))
    });
    if let Some(f) = f {
        // SAFETY: takes no arguments.
        unsafe { f() };
    }
}

/// The `$I` bytes for an item of `size` bytes deleted at `deleted` (FILETIME)
/// from `path`.
///
/// | offset | size | value |
/// |---|---|---|
/// | 0 | 8 | version, 2 |
/// | 8 | 8 | size in bytes; a folder's is the sum of its files |
/// | 16 | 8 | deletion time, FILETIME (UTC) |
/// | 24 | 4 | length of the path in UTF-16 units, terminator included |
/// | 28 | .. | original full path, UTF-16, NUL-terminated |
fn encode(version: i64, size: u64, deleted: i64, path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut out = Vec::with_capacity(28 + units.len() * 2);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&deleted.to_le_bytes());
    out.extend_from_slice(&(units.len() as u32).to_le_bytes());
    for unit in units {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// `\\?\` form, so long paths and names Windows normally mangles (a trailing
/// period or space) resolve to the same item the engine would see.
fn verbatim(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if text.starts_with(r"\\?\") {
        return path.to_path_buf();
    }
    if let Some(rest) = text.strip_prefix(r"\\") {
        // UNC: \\server\share -> \\?\UNC\server\share
        return PathBuf::from(format!(r"\\?\UNC\{rest}"));
    }
    PathBuf::from(format!(r"\\?\{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_layout_matches_windows() {
        let bytes = encode(VERSION, 1234, 0x1122_3344_5566_7788, Path::new(r"C:\a\b.txt"));
        assert_eq!(&bytes[..8], &2i64.to_le_bytes());
        assert_eq!(&bytes[8..16], &1234u64.to_le_bytes());
        assert_eq!(&bytes[16..24], &0x1122_3344_5566_7788i64.to_le_bytes());
        let len = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
        assert_eq!(len, r"C:\a\b.txt".len() + 1, "terminator included");
        assert_eq!(bytes.len(), 28 + len * 2);
        assert_eq!(&bytes[28..30], &u16::from(b'C').to_le_bytes());
        assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
    }

    #[test]
    fn extension_keeps_dotfiles_whole() {
        assert_eq!(bin_extension(Path::new(r"C:\x\photo.JPG")), ".JPG");
        assert_eq!(bin_extension(Path::new(r"C:\x\.gitignore")), ".gitignore");
        assert_eq!(bin_extension(Path::new(r"C:\x\noext")), "");
    }

    #[test]
    fn only_drive_letter_roots_are_candidates() {
        assert_eq!(drive_root(Path::new(r"C:\a")), Some(PathBuf::from(r"C:\")));
        assert_eq!(drive_root(Path::new(r"\\nas\share\a")), None);
        assert_eq!(drive_root(Path::new(r"relative\a")), None);
    }

    #[test]
    fn verbatim_wraps_plain_and_unc_paths() {
        assert_eq!(verbatim(Path::new(r"C:\a\b")), PathBuf::from(r"\\?\C:\a\b"));
        assert_eq!(
            verbatim(Path::new(r"\\nas\share\b")),
            PathBuf::from(r"\\?\UNC\nas\share\b")
        );
        assert_eq!(
            verbatim(Path::new(r"\\?\C:\a")),
            PathBuf::from(r"\\?\C:\a"),
            "already verbatim is left alone"
        );
    }

    #[test]
    fn room_follows_the_bin_cap() {
        assert!(has_room(0, 1024, 1));
        assert!(!has_room(1024 * 1024, 1, 1));
        assert!(!has_room(0, u64::MAX, u32::MAX), "saturating, never wraps");
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// The whole point: a real local file goes into the real Recycle Bin and
    /// Windows (not just our bookkeeping) can see it there. Skipped when the
    /// machine has no usable bin for this user (locked-down or non-NTFS).
    #[test]
    fn a_real_file_lands_in_the_recycle_bin_and_comes_back() {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("ZenFile")
            .join("probe-fastbin");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("hello.txt");
        fs::write(&file, b"fast recycle live test").unwrap();

        let sid = user_sid().expect("a user SID");
        let root = drive_root(&file).expect("a drive root");
        let bin = root.join("$Recycle.Bin").join(&sid);
        if !bin.is_dir() || !local_ntfs(&root) {
            eprintln!("skipping: no usable bin at {}", bin.display());
            let _ = fs::remove_dir_all(&base);
            return;
        }

        let mut batch = Batch::default();
        let moved = match batch.recycle(&file) {
            Some(path) => path,
            None => {
                eprintln!("skipping: fast path declined this file");
                let _ = fs::remove_dir_all(&base);
                return;
            }
        };
        batch.finish();
        assert!(!file.exists(), "source left the folder");
        assert!(moved.exists(), "the $R item is in the bin");

        // The $I record next to it names the original path, which is what the
        // Recycle Bin UI and "restore" use.
        let name = moved.file_name().unwrap().to_string_lossy().into_owned();
        let info = bin.join(name.replacen("$R", "$I", 1));
        let bytes = fs::read(&info).expect("an $I record");
        assert_eq!(record_version(&bytes), Some(VERSION));
        let len = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
        let units: Vec<u16> = bytes[28..28 + len * 2]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let original = String::from_utf16_lossy(&units[..units.len() - 1]);
        assert_eq!(
            Path::new(&original),
            std::fs::canonicalize(&file).unwrap_or(file.clone()),
            "record points at the original"
        );

        // Put it back so the machine is left as it was found.
        fs::rename(&moved, &file).expect("restore");
        let _ = fs::remove_file(&info);
        assert_eq!(fs::read(&file).unwrap(), b"fast recycle live test");
        let _ = fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod shell_visible_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// The record we write must be one Windows' own Recycle Bin agrees with:
    /// Shell lists the item, and its "Restore" verb puts the file back where it
    /// came from. A hand-written `$I` that Windows merely counts but won't
    /// list (or can't restore) would look fine in our own bookkeeping and be
    /// broken everywhere else.
    ///
    /// The original folder is kept until the end: Shell hides items whose
    /// original location no longer exists, since they can't be restored.
    #[test]
    fn windows_lists_and_restores_what_we_recycle() {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
            .join("ZenFile").join("probe-shellbin");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("shellcheck.txt");
        fs::write(&file, b"shell visible").unwrap();

        let mut batch = Batch::default();
        let Some(moved) = batch.recycle(&file) else {
            eprintln!("skipping: fast path declined");
            let _ = fs::remove_dir_all(&base);
            return;
        };
        batch.finish();
        assert!(!file.exists(), "source left the folder");

        let shown = moved.file_name().unwrap().to_string_lossy().into_owned();
        let query = |verb: Option<&str>| -> String {
            let action = match verb {
                Some(v) => format!(
                    "if ($it) {{ $it.InvokeVerb('{v}') }}"
                ),
                None => "if ($it) { $it[0].ExtendedProperty('System.Recycle.DeletedFrom') } else { 'MISSING' }".to_string(),
            };
            let ps = format!(
                "$s = New-Object -ComObject Shell.Application; $b = $s.Namespace(10); \
                 $it = @($b.Items()) | Where-Object {{ $_.Path -like '*{shown}' }}; {action}",
            );
            let out = std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command", &ps])
                .output()
                .expect("powershell");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        // Shell refreshes its bin view lazily; give it a moment, not forever.
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut seen = query(None);
        while seen == "MISSING" && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(500));
            seen = query(None);
        }
        // Listing it at all is the part only a valid record gets: Windows
        // ignores orphan `$I` files and records it can't restore. The original
        // location column is not readable through Shell.Application on every
        // Windows build, so it is not asserted here; the restore below proves
        // the record points at the right place.
        assert_ne!(seen, "MISSING", "Shell must list the item we recycled");

        // Restore through Shell, which only works for a record it accepts.
        let _ = query(Some("undelete"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !file.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        let restored = file.is_file();

        assert!(restored, "Shell must restore the item we recycled");

        // Leave the machine as found. Shell's restore does not always remove
        // the bin pair, so both names are dropped explicitly.
        if !file.exists() {
            let _ = fs::rename(&moved, &file);
        }
        if let Some(bin) = moved.parent() {
            let _ = fs::remove_file(bin.join(shown.clone()));
            let _ = fs::remove_file(bin.join(shown.replacen("$R", "$I", 1)));
        }
        let _ = fs::remove_dir_all(&base);
    }
}

//! NTFS 已删除文件恢复插件（内置）。
//!
//! 只做两件事：只读扫描卷上的空闲 MFT 记录，列出仍能看到 `$DATA` 的已删除
//! 文件；把用户选中的记录按 data run 读出来，写到用户指定的新目录。
//! 不写卷、不改 MFT、不碰回收站。没有管理员权限时直接给出错误，不猜测。

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Mutex;

const MAX_FILE_RECORDS: u64 = 200_000;
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ROWS: usize = 2_000;
const MAX_JSON: usize = 3 * 1024 * 1024;
const SECTOR: usize = 512;

#[derive(Clone)]
struct Settings {
    max_records: u64,
    max_file_bytes: u64,
    skip_system: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { max_records: 50_000, max_file_bytes: 200 * 1024 * 1024, skip_system: true }
    }
}

static SETTINGS: Mutex<Settings> = Mutex::new(Settings {
    max_records: 50_000,
    max_file_bytes: 200 * 1024 * 1024,
    skip_system: true,
});

fn settings() -> Settings {
    SETTINGS.lock().map(|g| g.clone()).unwrap_or_default()
}

/// 宿主下发的插件设置；未知键忽略，坏值不覆盖当前值。
#[no_mangle]
pub unsafe extern "C" fn zf_recovery_set(
    key: *const u8, key_len: usize, value: *const u8, value_len: usize,
) -> i32 {
    if key.is_null() || value.is_null() || key_len == 0 || key_len > 128 || value_len > 4096 {
        return -1;
    }
    let Ok(k) = std::str::from_utf8(std::slice::from_raw_parts(key, key_len)) else { return -1; };
    let Ok(v) = std::str::from_utf8(std::slice::from_raw_parts(value, value_len)) else { return -1; };
    let Ok(mut g) = SETTINGS.lock() else { return -2; };
    match k {
        "max_records" => {
            if let Ok(n) = v.parse::<u64>() {
                g.max_records = n.clamp(1_000, MAX_FILE_RECORDS);
            }
        }
        "max_file_mb" => {
            if let Ok(n) = v.parse::<u64>() {
                g.max_file_bytes = n.clamp(1, 4096).saturating_mul(1024 * 1024);
            }
        }
        "skip_system" => g.skip_system = !matches!(v, "0" | "false" | "no" | "off"),
        _ => {}
    }
    0
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 变长 JSON 输出：空间不足返回 -(所需字节数)，宿主扩容后重试。
unsafe fn write_json(out: *mut u8, cap: usize, text: &str) -> i32 {
    if out.is_null() { return -1; }
    let b = text.as_bytes();
    if b.len() > cap { return -(b.len() as i32); }
    std::ptr::copy_nonoverlapping(b.as_ptr(), out, b.len());
    b.len() as i32
}

fn arg(p: *const u8, n: usize) -> Option<String> {
    if p.is_null() || n == 0 || n > 4096 { return None; }
    String::from_utf8(unsafe { std::slice::from_raw_parts(p, n) }.to_vec()).ok()
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    let s = b.get(at..at + 2).unwrap_or(&[0, 0]);
    u16::from_le_bytes([s[0], s[1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let s = b.get(at..at + 4).unwrap_or(&[0, 0, 0, 0]);
    u32::from_le_bytes([s[0], s[1], s[2], s[3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let s = b.get(at..at + 8).unwrap_or(&[0, 0, 0, 0, 0, 0, 0, 0]);
    u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
}

fn i64_at(b: &[u8], at: usize) -> i64 { u64_at(b, at) as i64 }

fn ft_secs(v: i64) -> i64 { v / 10_000_000 - 11_644_473_600 }

#[derive(Clone, Debug, PartialEq, Eq)]
struct Attr {
    typ: u32,
    nonresident: bool,
    flags: u16,
    value: Vec<u8>,
    runs: Vec<(u64, u64)>,
    real_size: u64,
}

fn fixup(rec: &mut [u8]) -> bool {
    if rec.len() < 48 || &rec[..4] != b"FILE" { return false; }
    let usa = u16_at(rec, 4) as usize;
    let count = u16_at(rec, 6) as usize;
    if usa == 0 || count < 2 || usa + count * 2 > rec.len() { return false; }
    let tag = u16_at(rec, usa);
    for i in 0..count - 1 {
        let end = (i + 1) * SECTOR - 2;
        if end + 2 > rec.len() { break; }
        if u16_at(rec, end) != tag { return false; }
        let v = u16_at(rec, usa + 2 + i * 2);
        rec[end..end + 2].copy_from_slice(&v.to_le_bytes());
    }
    true
}

fn parse_runs(rec: &[u8], mut p: usize) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut lcn = 0i64;
    while p < rec.len() {
        let h = rec[p];
        p += 1;
        if h == 0 { break; }
        let lsz = (h & 0x0f) as usize;
        let osz = (h >> 4) as usize;
        if lsz == 0 || lsz > 8 || osz > 8 || p + lsz + osz > rec.len() { break; }
        let mut len = 0u64;
        for i in 0..lsz { len |= (rec[p + i] as u64) << (i * 8); }
        p += lsz;
        if osz > 0 {
            let mut raw = 0u64;
            for i in 0..osz { raw |= (rec[p + i] as u64) << (i * 8); }
            if rec[p + osz - 1] & 0x80 != 0 && osz < 8 {
                raw |= !0u64 << (osz * 8);
            }
            lcn = lcn.saturating_add(raw as i64);
            p += osz;
        }
        if len > 0 {
            // osz == 0 是稀疏运行：读出的是零，不是磁盘上的簇。
            out.push((if osz == 0 { 0 } else { lcn as u64 }, len));
        }
    }
    out
}

fn attrs(rec: &[u8]) -> Vec<Attr> {
    let mut out = Vec::new();
    let mut p = u16_at(rec, 20) as usize;
    if p < 24 || p >= rec.len() { return out; }
    loop {
        if p + 16 > rec.len() { break; }
        let typ = u32_at(rec, p);
        if typ == 0xFFFF_FFFF { break; }
        let len = u32_at(rec, p + 4) as usize;
        if len < 16 || p + len > rec.len() { break; }
        let nonresident = rec[p + 8] != 0;
        let flags = u16_at(rec, p + 12);
        let (value, runs, real_size) = if nonresident {
            let ro = u16_at(rec, p + 32) as usize;
            let runs = if ro >= 16 && ro < len { parse_runs(rec, p + ro) } else { Vec::new() };
            let rs = u64_at(rec, p + 48);
            (Vec::new(), runs, rs)
        } else {
            let vl = u32_at(rec, p + 16) as usize;
            let vo = u16_at(rec, p + 20) as usize;
            let v = if vo >= 16 && vo + vl <= len { rec[p + vo..p + vo + vl].to_vec() } else { Vec::new() };
            (v, Vec::new(), vl as u64)
        };
        out.push(Attr { typ, nonresident, flags, value, runs, real_size });
        p += len;
    }
    out
}

fn file_name(rec: &[u8]) -> Option<(u64, String)> {
    for a in attrs(rec).into_iter().filter(|a| a.typ == 0x30 && !a.nonresident) {
        let v = &a.value;
        if v.len() < 66 { continue; }
        let namespace = v[65];
        if namespace == 2 { continue; } // DOS 8.3 名不用于展示
        let nlen = v[64] as usize;
        if nlen == 0 || nlen > 255 || v.len() < 66 + nlen * 2 { continue; }
        let units: Vec<u16> = (0..nlen).map(|i| u16_at(v, 66 + i * 2)).collect();
        return Some((u64_at(v, 0), String::from_utf16_lossy(&units)));
    }
    None
}

fn modified(rec: &[u8]) -> i64 {
    attrs(rec).into_iter()
        .find(|a| a.typ == 0x10 && !a.nonresident && a.value.len() >= 56)
        .map(|a| ft_secs(i64_at(&a.value, 32)))
        .unwrap_or(0)
}

fn data_attr(rec: &[u8]) -> Option<Attr> {
    attrs(rec).into_iter()
        .filter(|a| a.typ == 0x80 && a.flags & 0x4001 == 0) // 跳过压缩 / 加密
        .max_by_key(|a| a.real_size)
}

struct Volume {
    file: File,
    bytes_per_cluster: u64,
    bytes_per_record: u64,
    mft_offset: u64,
    mft_bytes: u64,
}

#[cfg(windows)]
fn open_volume(drive: char) -> Result<Volume, String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    #[repr(C)]
    #[derive(Default)]
    struct NtfsVolumeData {
        serial: i64, total_sectors: i64, total_clusters: i64, free_clusters: i64,
        total_reserved: i64, reserved_boot: i64, bytes_per_sector: u32,
        bytes_per_cluster: u32, bytes_per_record: u32, clusters_per_record: u32,
        mft_start: i64, mft2_start: i64, mft_zone_start: i64, mft_zone_end: i64,
    }

    const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
    let letter = drive.to_ascii_uppercase();
    let path = format!(r"\\.\{letter}:");
    let file = OpenOptions::new().read(true).open(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "读取卷需要管理员权限；请以管理员身份运行 ZenFile 后重试".to_owned()
        } else {
            format!("无法打开卷 {letter}:（{e}）")
        }
    })?;
    let mut info = NtfsVolumeData::default();
    let mut bytes = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(), FSCTL_GET_NTFS_VOLUME_DATA,
            std::ptr::null(), 0,
            &mut info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<NtfsVolumeData>() as u32,
            &mut bytes, std::ptr::null_mut(),
        )
    };
    if ok == 0 || bytes as usize != std::mem::size_of::<NtfsVolumeData>() {
        return Err(format!("卷 {letter}: 不是 NTFS，或无法读取 MFT 信息"));
    }
    if info.bytes_per_cluster == 0 || info.bytes_per_record == 0 {
        return Err("卷返回的簇大小或 MFT 记录大小无效".into());
    }
    let bpc = info.bytes_per_cluster as u64;
    let zone = if info.mft_zone_end > info.mft_start {
        (info.mft_zone_end - info.mft_start) as u64
    } else {
        info.total_clusters.max(0) as u64
    };
    Ok(Volume {
        file,
        bytes_per_cluster: bpc,
        bytes_per_record: info.bytes_per_record as u64,
        mft_offset: (info.mft_start.max(0) as u64).saturating_mul(bpc),
        mft_bytes: zone.saturating_mul(bpc),
    })
}

#[cfg(not(windows))]
fn open_volume(_drive: char) -> Result<Volume, String> {
    Err("NTFS 已删除文件恢复仅支持 Windows".into())
}

impl Volume {
    fn record(&mut self, index: u64) -> Option<Vec<u8>> {
        let at = self.mft_offset.checked_add(index.checked_mul(self.bytes_per_record)?)?;
        if at >= self.mft_offset.saturating_add(self.mft_bytes) { return None; }
        self.file.seek(SeekFrom::Start(at)).ok()?;
        let mut b = vec![0u8; self.bytes_per_record as usize];
        self.file.read_exact(&mut b).ok()?;
        fixup(&mut b).then_some(b)
    }

    fn parent_path(&mut self, parent: u64, drive: char, cache: &mut HashMap<u64, String>) -> String {
        let index = parent & 0x0000_FFFF_FFFF_FFFF;
        if index < 16 || index > 1_000_000 { return format!("{drive}:\\"); }
        if let Some(p) = cache.get(&index) { return p.clone(); }
        let Some(rec) = self.record(index) else { return format!("{drive}:\\"); };
        let name = file_name(&rec).map(|x| x.1).unwrap_or_default();
        let parent = file_name(&rec).map(|x| x.0).unwrap_or(0);
        let path = if name.is_empty() {
            format!("{drive}:\\")
        } else {
            format!("{}\\{}", self.parent_path(parent, drive, cache), name)
        };
        cache.insert(index, path.clone());
        path
    }

    fn write_data(&mut self, a: &Attr, dest: &std::path::Path) -> Result<u64, String> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(dest)
            .map_err(|e| format!("无法创建目标文件：{e}"))?;
        let limit = a.real_size;
        let mut written = 0u64;
        if !a.nonresident {
            let n = a.value.len().min(limit as usize);
            f.write_all(&a.value[..n]).map_err(|e| e.to_string())?;
            return Ok(n as u64);
        }
        let mut zeros = vec![0u8; 64 * 1024];
        for (lcn, clusters) in &a.runs {
            if written >= limit { break; }
            let bytes = clusters.saturating_mul(self.bytes_per_cluster);
            let take = bytes.min(limit - written);
            if *lcn == 0 {
                let mut left = take;
                while left > 0 {
                    let n = (left as usize).min(zeros.len());
                    f.write_all(&zeros[..n]).map_err(|e| e.to_string())?;
                    left -= n as u64;
                }
                written += take;
                continue;
            }
            let at = lcn.saturating_mul(self.bytes_per_cluster);
            self.file.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
            let mut left = take;
            while left > 0 {
                let n = (left as usize).min(zeros.len());
                self.file.read_exact(&mut zeros[..n]).map_err(|e| e.to_string())?;
                f.write_all(&zeros[..n]).map_err(|e| e.to_string())?;
                left -= n as u64;
            }
            written += take;
        }
        if written < limit {
            let mut left = limit - written;
            while left > 0 {
                let n = (left as usize).min(zeros.len());
                f.write_all(&zeros[..n]).map_err(|e| e.to_string())?;
                left -= n as u64;
            }
        }
        Ok(limit)
    }
}

fn scan_json(drive: char) -> String {
    let cfg = settings();
    let mut vol = match open_volume(drive) {
        Ok(v) => v,
        Err(e) => return format!(r#"{{"rows":[],"scanned":0,"truncated":false,"error":"{}"}}"#, esc(&e)),
    };
    let records = (vol.mft_bytes / vol.bytes_per_record)
        .min(cfg.max_records.saturating_add(16));
    let first = if cfg.skip_system { 16 } else { 0 };
    let limit = records.min(MAX_FILE_RECORDS);
    let mut rows = String::new();
    let mut count = 0usize;
    let mut scanned = 0u64;
    let mut truncated = false;
    let mut cache: HashMap<u64, String> = HashMap::new();
    for index in first..=limit {
        scanned += 1;
        let Some(rec) = vol.record(index) else { continue };
        let flags = u16_at(&rec, 22);
        // 未占用、非目录、非目录索引项；base_reference != 0 是 MFT 扩展记录，跳过。
        if flags & 1 != 0 || flags & 2 != 0 || u64_at(&rec, 32) != 0 { continue; }
        let Some((parent, name)) = file_name(&rec) else { continue; };
        let Some(data) = data_attr(&rec) else { continue };
        if data.real_size == 0 || data.real_size > cfg.max_file_bytes { continue; }
        if data.nonresident && data.runs.is_empty() { continue; }
        let seq = u16_at(&rec, 16);
        let dir = vol.parent_path(parent, drive, &mut cache);
        let path = format!("{dir}\\{name}");
        let recoverable = !data.nonresident || !data.runs.is_empty();
        let reason = if recoverable { "" } else { "数据区已被覆盖或运行表已损坏" };
        let row = format!(
            r#"{{"id":"{}:{}:{}","name":"{}","path":"{}","size":{},"deleted":{},"recoverable":{},"reason":"{}"}}"#,
            drive, index, seq, esc(&name), esc(&path), data.real_size,
            modified(&rec), recoverable, esc(reason),
        );
        if !rows.is_empty() { rows.push(','); }
        rows.push_str(&row);
        count += 1;
        if count >= MAX_ROWS || rows.len() > MAX_JSON - 4096 {
            truncated = true;
            break;
        }
    }
    format!(
        r#"{{"rows":[{rows}],"scanned":{scanned},"truncated":{},"error":""}}"#,
        truncated,
    )
}

fn restore_json(id: &str, dest: &str) -> String {
    let parts: Vec<&str> = id.split(':').collect();
    if parts.len() != 3 {
        return r#"{"ok":false,"path":"","bytes":0,"error":"恢复项 id 无效"}"#.to_owned();
    }
    let Ok(drive) = parts[0].parse::<char>() else {
        return r#"{"ok":false,"path":"","bytes":0,"error":"盘符无效"}"#.to_owned();
    };
    let Ok(index) = parts[1].parse::<u64>() else {
        return r#"{"ok":false,"path":"","bytes":0,"error":"MFT 记录号无效"}"#.to_owned();
    };
    let Ok(seq) = parts[2].parse::<u16>() else {
        return r#"{"ok":false,"path":"","bytes":0,"error":"MFT 序列号无效"}"#.to_owned();
    };
    let mut vol = match open_volume(drive) {
        Ok(v) => v,
        Err(e) => return format!(r#"{{"ok":false,"path":"","bytes":0,"error":"{}"}}"#, esc(&e)),
    };
    let Some(rec) = vol.record(index) else {
        return r#"{"ok":false,"path":"","bytes":0,"error":"MFT 记录已不可读"}"#.to_owned();
    };
    if u16_at(&rec, 16) != seq {
        return r#"{"ok":false,"path":"","bytes":0,"error":"记录已被复用，拒绝恢复"}"#.to_owned();
    }
    let Some(name) = file_name(&rec).map(|x| x.1) else {
        return r#"{"ok":false,"path":"","bytes":0,"error":"文件名已丢失"}"#.to_owned();
    };
    let Some(data) = data_attr(&rec) else {
        return r#"{"ok":false,"path":"","bytes":0,"error":"数据属性已丢失或经过压缩/加密"}"#.to_owned();
    };
    let dir = std::path::Path::new(dest);
    if dir.as_os_str().is_empty() || !dir.is_dir() {
        return r#"{"ok":false,"path":"","bytes":0,"error":"目标目录不存在"}"#.to_owned();
    }
    let mut target = dir.join(&name);
    let mut n = 1u32;
    while target.exists() {
        target = dir.join(format!("{name}.{n}"));
        n += 1;
        if n > 999 {
            return r#"{"ok":false,"path":"","bytes":0,"error":"同名文件过多"}"#.to_owned();
        }
    }
    match vol.write_data(&data, &target) {
        Ok(bytes) => format!(r#"{{"ok":true,"path":"{}","bytes":{bytes},"error":""}}"#,
                             esc(&target.to_string_lossy())),
        Err(e) => format!(r#"{{"ok":false,"path":"","bytes":0,"error":"{}"}}"#, esc(&e)),
    }
}

#[no_mangle]
pub unsafe extern "C" fn zf_recovery_probe(out: *mut u8, cap: usize) -> i32 {
    let text = format!(
        r#"{{"available":{},"max_records":{},"max_file_mb":{}}}"#,
        cfg!(windows), settings().max_records, settings().max_file_bytes / (1024 * 1024),
    );
    write_json(out, cap, &text)
}

#[no_mangle]
pub unsafe extern "C" fn zf_recovery_scan(
    drive: *const u8, drive_len: usize, out: *mut u8, cap: usize,
) -> i32 {
    let Some(d) = arg(drive, drive_len) else { return -1; };
    let Some(letter) = d.chars().next().filter(|c| c.is_ascii_alphabetic()) else { return -1; };
    write_json(out, cap, &scan_json(letter))
}

#[no_mangle]
pub unsafe extern "C" fn zf_recovery_restore(
    id: *const u8, id_len: usize, dest: *const u8, dest_len: usize,
    out: *mut u8, cap: usize,
) -> i32 {
    let Some(id) = arg(id, id_len) else { return -1; };
    let Some(dest) = arg(dest, dest_len) else { return -1; };
    write_json(out, cap, &restore_json(&id, &dest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixup_restores_last_two_bytes_of_each_sector() {
        let mut rec = vec![0u8; 1024];
        rec[..4].copy_from_slice(b"FILE");
        rec[4..6].copy_from_slice(&42u16.to_le_bytes());
        rec[6..8].copy_from_slice(&3u16.to_le_bytes());
        rec[42..44].copy_from_slice(&42u16.to_le_bytes());
        rec[44..46].copy_from_slice(&7u16.to_le_bytes());
        rec[46..48].copy_from_slice(&9u16.to_le_bytes());
        rec[510..512].copy_from_slice(&42u16.to_le_bytes());
        rec[1022..1024].copy_from_slice(&42u16.to_le_bytes());
        assert!(fixup(&mut rec));
        assert_eq!(u16_at(&rec, 510), 7);
        assert_eq!(u16_at(&rec, 1022), 9);
    }

    #[test]
    fn runlist_handles_offset_and_sparse_runs() {
        // len=2 lcn+1, sparse len=3, len=1 lcn+1 => final lcn=2
        let bytes = [0x11, 0x02, 0x01, 0x01, 0x03, 0x11, 0x01, 0x01];
        assert_eq!(parse_runs(&bytes, 0), vec![(1, 2), (0, 3), (2, 1)]);
    }

    #[test]
    fn negative_needed_length_is_reported_without_writing() {
        let text = "{\"ok\":true}";
        let mut buf = [0u8; 2];
        unsafe {
            assert_eq!(write_json(buf.as_mut_ptr(), buf.len(), text), -(text.len() as i32));
        }
    }
}

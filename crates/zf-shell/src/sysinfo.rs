//! Real Windows share / ACL / attribute data for the Properties dialog.
//!
//! Everything here runs on the bounded background stat thread, never on the UI
//! thread: `NetShareEnum` walks the local share table and `icacls` prints the
//! object's DACL. No fake state is displayed - a failed query yields an error
//! line instead of a placeholder permission.

use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct ShareEntry {
    pub name: String,
    pub path: String,
    pub remark: String,
    pub net_path: String,
    pub max_uses: u32,
    pub current_uses: u32,
    pub perm: String,
    /// IPC$ / ADMIN$ / C$ style shares hidden from the browse list.
    pub special: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ShareInfo {
    pub host: String,
    pub shares: Vec<ShareEntry>,
    pub error: Option<String>,
}

impl ShareInfo {
    /// Shares whose local path is the item itself, or an ancestor of it.
    pub fn matching(&self, path: &Path) -> Vec<&ShareEntry> {
        let target = normalise(path);
        self.shares.iter().filter(|s| {
            let sp = normalise(Path::new(&s.path));
            !sp.is_empty() && (target == sp
                || target.starts_with(&format!("{sp}\\"))
                || sp.starts_with(&format!("{target}\\")))
        }).collect()
    }
}

fn normalise(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches(['\\', '/']).to_ascii_lowercase()
}

#[derive(Clone, Debug, Default)]
pub struct AclEntry {
    pub name: String,
    pub rights: String,
    pub allow: bool,
    pub inherited: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AclInfo {
    pub entries: Vec<AclEntry>,
    pub error: Option<String>,
}

#[cfg(windows)]
fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
unsafe fn pwstr(p: *mut u16) -> String {
    if p.is_null() { return String::new(); }
    let mut n = 0usize;
    while *p.add(n) != 0 {
        n += 1;
        if n > 32768 { break; }
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

#[cfg(windows)]
pub fn shares() -> ShareInfo {
    use windows_sys::Win32::Storage::FileSystem::{
        NetShareEnum, SHARE_INFO_2, ACCESS_ALL, ACCESS_READ, STYPE_SPECIAL,
    };
    use windows_sys::Win32::NetworkManagement::NetManagement::NetApiBufferFree;

    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into());
    let mut out = ShareInfo { host: host.clone(), ..Default::default() };
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let mut read = 0u32;
        let mut total = 0u32;
        let mut resume = 0u32;
        let rc = NetShareEnum(std::ptr::null(), 2, &mut buf, u32::MAX,
                              &mut read, &mut total, &mut resume);
        if rc != 0 || buf.is_null() {
            out.error = Some(format!("无法读取共享列表（NetShareEnum 代码 {rc}）"));
            return out;
        }
        let list = std::slice::from_raw_parts(buf as *const SHARE_INFO_2, read as usize);
        for s in list {
            let name = pwstr(s.shi2_netname);
            let perm = if s.shi2_permissions == 0 {
                "由文件权限控制".to_string()
            } else if s.shi2_permissions & ACCESS_ALL != 0 {
                "完全控制".to_string()
            } else if s.shi2_permissions & ACCESS_READ != 0 {
                "读取".to_string()
            } else {
                "自定义".to_string()
            };
            out.shares.push(ShareEntry {
                net_path: format!("\\\\{host}\\{name}"),
                name,
                path: pwstr(s.shi2_path),
                remark: pwstr(s.shi2_remark),
                max_uses: s.shi2_max_uses,
                current_uses: s.shi2_current_uses,
                perm,
                special: s.shi2_type & STYPE_SPECIAL != 0,
            });
        }
        NetApiBufferFree(buf as *const _);
    }
    out
}

#[cfg(not(windows))]
pub fn shares() -> ShareInfo {
    ShareInfo { host: "localhost".into(), error: Some("仅 Windows 支持共享信息".into()),
                ..Default::default() }
}

/// Rights summary for one `icacls` permission suffix, e.g. `(I)(OI)(CI)(F)`.
fn rights_of(perm: &str) -> &'static str {    if perm.contains("(F)") || perm.contains("(GA)") { "完全控制" }
    else if perm.contains("(M)") { "修改" }
    else if perm.contains("(RX)") { "读取和执行" }
    else if perm.contains("(GR,GE)") || perm.contains("(GR)") { "常规读取/执行" }
    else if perm.contains("(R)") { "读取" }
    else if perm.contains("(W)") || perm.contains("(GW)") { "写入" }
    else if perm.contains("(D)") && !perm.contains("DENY") { "删除" }
    else if perm.contains("(N)") { "无访问权限" }
    else { "特殊权限" }
}

/// Relative privilege of a `rights_of` summary, used to merge a trustee's
/// multiple ACE lines into a single most-permissive row.
fn rights_rank(r: &str) -> u8 {
    match r {
        "完全控制" => 6,
        "修改" => 5,
        "读取和执行" | "常规读取/执行" => 4,
        "写入" => 3,
        "读取" | "删除" => 2,
        "无访问权限" => 1,
        _ => 0, // 特殊权限
    }
}

#[cfg(windows)]
pub fn acl(path: &Path) -> AclInfo {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut info = AclInfo::default();
    let path_str = path.to_string_lossy().into_owned();
    let out = std::process::Command::new("icacls")
        .arg(path.as_os_str())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let out = match out {
        Ok(o) => o,
        Err(e) => { info.error = Some(format!("无法读取权限：{e}")); return info; }
    };
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        info.error = Some(if msg.is_empty() {
            "无法读取此对象的安全描述符".into()
        } else { msg });
        return info;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut first = true;
    // Keep every ACE as its own row. A principal can have both allow and deny
    // entries; collapsing them would hide an effective denial and is unsafe.
    let mut entries = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim_end();
        if line.is_empty() || !line.contains(':') { continue; }
        if first {
            if let Some(rest) = line.strip_prefix(&path_str) { line = rest.trim_start(); }
            first = false;
        }
        let Some(c) = line.rfind(':') else { continue };
        let name = line[..c].trim();
        let perm = line[c + 1..].trim();
        if name.is_empty() || !perm.contains('(') { continue; }
        entries.push(AclEntry {
            name: name.to_string(),
            rights: rights_of(perm).to_string(),
            allow: !(perm.contains("DENY") || perm.contains("(N)")),
            inherited: perm.contains("(I)"),
        });
    }
    // Deny entries first so they cannot be visually buried by permissive rows.
    entries.sort_by(|a, b| a.allow.cmp(&b.allow)
        .then_with(|| rights_rank(&b.rights).cmp(&rights_rank(&a.rights)))
        .then_with(|| a.name.cmp(&b.name)));
    info.entries = entries;
    if info.entries.is_empty() && info.error.is_none() {
        info.error = Some("此对象没有可显示的显式权限".into());
    }
    info
}

#[cfg(not(windows))]
pub fn acl(_path: &Path) -> AclInfo {
    AclInfo { error: Some("仅 Windows 支持 NTFS 权限".into()), ..Default::default() }
}

#[cfg(windows)]
pub fn attribute_flags(path: &Path) -> Vec<String> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED,
        FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE,
        FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_TEMPORARY,
    };
    let w = wide(path.as_os_str());
    let a = unsafe { GetFileAttributesW(w.as_ptr()) };
    if a == u32::MAX { return Vec::new(); }
    let mut v = Vec::new();
    for (bit, label) in [
        (FILE_ATTRIBUTE_READONLY, "只读"),
        (FILE_ATTRIBUTE_HIDDEN, "隐藏"),
        (FILE_ATTRIBUTE_SYSTEM, "系统"),
        (FILE_ATTRIBUTE_ARCHIVE, "存档"),
        (FILE_ATTRIBUTE_COMPRESSED, "压缩"),
        (FILE_ATTRIBUTE_ENCRYPTED, "加密"),
        (FILE_ATTRIBUTE_SPARSE_FILE, "稀疏文件"),
        (FILE_ATTRIBUTE_REPARSE_POINT, "重解析点"),
        (FILE_ATTRIBUTE_OFFLINE, "脱机"),
        (FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, "未索引内容"),
        (FILE_ATTRIBUTE_TEMPORARY, "临时文件"),
    ] {
        if a & bit != 0 { v.push(label.to_string()); }
    }
    if v.is_empty() && a & FILE_ATTRIBUTE_NORMAL != 0 { v.push("常规".into()); }
    v
}

#[cfg(not(windows))]
pub fn attribute_flags(_path: &Path) -> Vec<String> { Vec::new() }

// ---------------------------------------------------------------------------
// Mutating operations: create/delete a share, edit NTFS rights, query shares.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct OpResult {
    pub ok: bool,
    pub message: String,
}

#[cfg(windows)]
pub fn create_share(path: &Path, name: &str, remark: &str, all_access: bool, max_uses: u32) -> OpResult {
    use windows_sys::Win32::Storage::FileSystem::{
        NetShareAdd, SHARE_INFO_2, ACCESS_ALL, ACCESS_READ, STYPE_DISKTREE,
    };
    // Keep every wide buffer alive until NetShareAdd has returned.
    let w_path = wide(path.as_os_str());
    let w_name = wide(std::ffi::OsStr::new(name));
    let w_remark = wide(std::ffi::OsStr::new(remark));
    let info = SHARE_INFO_2 {
        shi2_netname: w_name.as_ptr() as *mut u16,
        shi2_type: STYPE_DISKTREE,
        shi2_remark: w_remark.as_ptr() as *mut u16,
        shi2_permissions: if all_access { ACCESS_ALL } else { ACCESS_READ },
        shi2_max_uses: max_uses,
        shi2_current_uses: 0,
        shi2_path: w_path.as_ptr() as *mut u16,
        shi2_passwd: std::ptr::null_mut(),
    };
    let rc = unsafe {
        NetShareAdd(std::ptr::null(), 2, &info as *const SHARE_INFO_2 as *const u8, std::ptr::null_mut())
    };
    if rc == 0 {
        OpResult { ok: true, message: format!("共享“{name}”已创建") }
    } else {
        OpResult { ok: false, message: format!("创建共享失败（NetShareAdd 代码 {rc}）") }
    }
}

#[cfg(windows)]
pub fn update_share(path: &Path, name: &str, remark: &str, all_access: bool, max_uses: u32) -> OpResult {
    use windows_sys::Win32::Storage::FileSystem::{
        NetShareSetInfo, SHARE_INFO_2, ACCESS_ALL, ACCESS_READ, STYPE_DISKTREE,
    };
    let Some(existing) = shares().shares.into_iter()
        .find(|s| normalise(Path::new(&s.path)) == normalise(path)) else {
        return OpResult { ok: false, message: "找不到当前文件夹的共享配置".into() };
    };
    if !existing.name.eq_ignore_ascii_case(name) {
        return OpResult { ok: false, message: "共享名创建后不可修改".into() };
    }
    let w_path = wide(path.as_os_str());
    let w_name = wide(std::ffi::OsStr::new(&existing.name));
    let w_remark = wide(std::ffi::OsStr::new(remark));
    let info = SHARE_INFO_2 {
        shi2_netname: w_name.as_ptr() as *mut u16,
        shi2_type: STYPE_DISKTREE,
        shi2_remark: w_remark.as_ptr() as *mut u16,
        shi2_permissions: if all_access { ACCESS_ALL } else { ACCESS_READ },
        shi2_max_uses: max_uses,
        shi2_current_uses: existing.current_uses,
        shi2_path: w_path.as_ptr() as *mut u16,
        shi2_passwd: std::ptr::null_mut(),
    };
    let rc = unsafe {
        // NetShareSetInfo(servername, netname, level, buf, parm_err): the share is
        // addressed by name, and `w_name` / `w_path` / `w_remark` stay alive here.
        NetShareSetInfo(
            std::ptr::null(),
            w_name.as_ptr(),
            2,
            &info as *const SHARE_INFO_2 as *const u8,
            std::ptr::null_mut(),
        )
    };
    if rc == 0 {
        OpResult { ok: true, message: format!("共享“{}”已更新", existing.name) }
    } else {
        OpResult { ok: false, message: format!("更新共享失败（NetShareSetInfo 代码 {rc}）") }
    }
}

#[cfg(not(windows))]
pub fn update_share(_path: &Path, _name: &str, _remark: &str, _all_access: bool, _max_uses: u32) -> OpResult {
    OpResult { ok: false, message: "仅 Windows 支持共享信息".into() }
}

/// Verify that a share name is bound to the current folder before deleting it.
pub fn share_owned_by(path: &Path, name: &str) -> bool {
    shares().shares.iter().any(|s| s.name.eq_ignore_ascii_case(name)
        && normalise(Path::new(&s.path)) == normalise(path))
}

#[cfg(not(windows))]
pub fn create_share(_path: &Path, _name: &str, _remark: &str, _all_access: bool, _max_uses: u32) -> OpResult {
    OpResult { ok: false, message: "仅 Windows 支持共享管理".into() }
}

#[cfg(windows)]
pub fn delete_share(name: &str) -> OpResult {
    use windows_sys::Win32::Storage::FileSystem::NetShareDel;
    let w_name = wide(std::ffi::OsStr::new(name));
    let rc = unsafe { NetShareDel(std::ptr::null(), w_name.as_ptr(), 0) };
    if rc == 0 {
        OpResult { ok: true, message: format!("共享“{name}”已删除") }
    } else {
        OpResult { ok: false, message: format!("删除共享失败（NetShareDel 代码 {rc}）") }
    }
}

#[cfg(not(windows))]
pub fn delete_share(_name: &str) -> OpResult {
    OpResult { ok: false, message: "仅 Windows 支持共享管理".into() }
}

/// Run `icacls` with CREATE_NO_WINDOW and fold stdout+stderr into an OpResult.
#[cfg(windows)]
fn icacls(args: &[&std::ffi::OsStr]) -> OpResult {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("icacls")
        .args(args.iter().copied())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => {
            let mut msg = String::from_utf8_lossy(&o.stdout).into_owned();
            msg.push_str(&String::from_utf8_lossy(&o.stderr));
            OpResult { ok: o.status.success(), message: msg.trim().to_string() }
        }
        Err(e) => OpResult { ok: false, message: format!("无法运行 icacls：{e}") },
    }
}

#[cfg(windows)]
pub fn grant_right(path: &Path, principal: &str, right: &str, allow: bool) -> OpResult {
    let verb = std::ffi::OsStr::new(if allow { "/grant" } else { "/deny" });
    let spec = if path.is_dir() {
        format!("{principal}:(OI)(CI)({right})")
    } else {
        format!("{principal}:({right})")
    };
    icacls(&[path.as_os_str(), verb, std::ffi::OsStr::new(spec.as_str())])
}

#[cfg(not(windows))]
pub fn grant_right(_path: &Path, _principal: &str, _right: &str, _allow: bool) -> OpResult {
    OpResult { ok: false, message: "仅 Windows 支持 NTFS 权限".into() }
}

#[cfg(windows)]
pub fn remove_principal(path: &Path, principal: &str) -> OpResult {
    icacls(&[
        path.as_os_str(),
        std::ffi::OsStr::new("/remove"),
        std::ffi::OsStr::new(principal),
    ])
}

#[cfg(not(windows))]
pub fn remove_principal(_path: &Path, _principal: &str) -> OpResult {
    OpResult { ok: false, message: "仅 Windows 支持 NTFS 权限".into() }
}

/// Share name whose local path is exactly this folder, if one exists.
#[cfg(windows)]
pub fn current_share_for(path: &Path) -> Option<String> {
    let target = normalise(path);
    shares()
        .shares
        .into_iter()
        .find(|s| !s.special && normalise(Path::new(&s.path)) == target)
        .map(|s| s.name)
}

#[cfg(not(windows))]
pub fn current_share_for(_path: &Path) -> Option<String> { None }

// ---------------------------------------------------------------------------
// Disk / volume helpers for the 格式化 + 磁盘清理 cards.
// ---------------------------------------------------------------------------

/// Human-readable drive-type label for a drive root like `D:\`.
/// Reuse the central classifier (GetDriveTypeW + storage bus) so the
/// Properties dialog, the This PC page and the index plugin agree on labels.
pub fn drive_type_label(path: &Path) -> String {
    let class = crate::devices::classify(path);
    // Show BOTH the physical class and the volume's own name, e.g.
    // "U 盘 · MyUSB", so a removable device never looks like a hard disk.
    match zenfile_core::model::volume_label(path) {
        Some(label) => format!("{} · {}", class.label(), label),
        None => class.label().to_owned(),
    }
}

/// File-system name of the volume at `path` (e.g. "NTFS", "FAT32", "exFAT").
#[cfg(windows)]
pub fn volume_fs(path: &Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    let w = wide(path.as_os_str());
    let mut buf = [0u16; 32];
    let mut len = 0u32;
    let ok = unsafe {
        GetVolumeInformationW(
            w.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(),
            std::ptr::null_mut(), &mut len,
            buf.as_mut_ptr(), buf.len() as u32,
        )
    };
    if ok == 0 { return None; }
    let nul = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..nul]).into()
}

#[cfg(not(windows))]
pub fn volume_fs(_path: &Path) -> Option<String> { None }

/// Quick-format `path` (a drive root) to `fs` (NTFS / FAT32 / exFAT / ReFS).
/// Destructive by nature; the caller must have shown a confirmation first.
#[cfg(windows)]
pub fn format_drive(path: &Path, fs: &str, unit: &str,
                     quick: bool, label: &str) -> OpResult {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let class = crate::devices::classify(path);
    if !crate::devices::can_format(class) {
        return OpResult { ok: false,
            message: crate::devices::unsupported_reason(class).to_owned() };
    }
    if !crate::devices::valid_format_fs(fs) {
        return OpResult { ok: false,
            message: format!("未知的文件系统 {fs}") };
    }
    if !crate::devices::valid_format_unit(class, fs, unit) {
        return OpResult { ok: false,
            message: format!("{} 上的 {fs} 不支持分配单位 {unit}",
                             class.label()) };
    }
    let letter = path.to_string_lossy().chars().next().unwrap_or('C').to_uppercase().to_string();
    let volume = format!("{letter}:");
    // Preserve the device's custom name unless the wizard supplied an
    // explicit label. `/V:` must stay a SINGLE argv entry.
    let effective = if label.trim().is_empty() {
        zenfile_core::model::volume_label(path)
            .unwrap_or_else(|| format!("{} {}", class.label(), letter))
    } else { label.trim().to_owned() };
    let label_arg = format!("/V:{}", effective.replace(['/', '\\', '"'], ""));
    // `/FS:NTFS` must be ONE argv entry. Splitting "/FS:" and the value used
    // to produce `format E: /FS: NTFS`, which format.com rejects.
    let fs_arg = format!("/FS:{fs}");
    let mut argv: Vec<std::ffi::OsString> = vec![
        volume.into(), fs_arg.into(),
        "/X".into(), "/Y".into(), label_arg.into(),
    ];
    if quick { argv.push("/Q".into()); }
    // `/A:4096` selects the allocation-unit (cluster) size. Omitted when the
    // user picked 默认值 so Windows chooses by volume capacity.
    if !unit.is_empty() { argv.push(format!("/A:{unit}").into()); }
    let out = std::process::Command::new("format")
        .args(&argv)
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => {
            let mut msg = String::from_utf8_lossy(&o.stdout).into_owned();
            msg.push_str(&String::from_utf8_lossy(&o.stderr));
            OpResult { ok: o.status.success(), message: msg.trim().to_string() }
        }
        Err(e) => OpResult { ok: false, message: format!("无法运行 format：{e}") },
    }
}

#[cfg(not(windows))]
pub fn format_drive(_path: &Path, _fs: &str, _unit: &str,
                    _quick: bool, _label: &str) -> OpResult {
    OpResult { ok: false, message: "仅 Windows 支持格式化".into() }
}

/// Launch Windows 磁盘清理 for the drive (non-destructive; opens the tool).
#[cfg(windows)]
pub fn disk_cleanup(path: &Path) -> OpResult {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let class = crate::devices::classify(path);
    if !crate::devices::can_cleanup(class) {
        return OpResult { ok: false,
            message: crate::devices::unsupported_reason(class).to_owned() };
    }
    let letter = path.to_string_lossy().chars().next().unwrap_or('C').to_uppercase().to_string();
    let out = std::process::Command::new("cleanmgr")
        .args([std::ffi::OsStr::new("/d"), std::ffi::OsStr::new(&letter)])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    match out {
        Ok(_) => OpResult { ok: true, message: format!("已为 {letter}: 启动磁盘清理") },
        Err(e) => OpResult { ok: false, message: format!("无法启动磁盘清理：{e}") },
    }
}

#[cfg(not(windows))]
pub fn disk_cleanup(_path: &Path) -> OpResult {
    OpResult { ok: false, message: "仅 Windows 支持磁盘清理".into() }
}

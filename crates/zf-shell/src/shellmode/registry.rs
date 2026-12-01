//! 登录 Shell 接管：`HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon`
//! 的 `Shell` 值。
//!
//! 三条硬约束：
//!
//! 1. **只写 HKCU。** `HKLM` 的同名值是全机器生效的，改错会锁死所有用户，
//!    而且需要管理员权限。按用户接管已经满足「我的桌面我做主」，收益与
//!    风险完全不对等。
//! 2. **必须先备份再写。** 原值缺失时记 `<ABSENT>` 而不是记空串，还原时
//!    才能区分「原本没有这个值」和「原本是空值」。
//! 3. **必须能一键还原。** `restore()` 是纯幂等的：没有备份时不动注册表，
//!    有备份时按备份内容写回或删除值。
//!
//! 备份写在 `HKCU\Software\ZenFile\ShellHost`，与 `shell_integration` 的
//! `Backup` 键并列但互不干扰（那边管文件关联，这边管登录外壳）。

use std::path::Path;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

/// 登录外壳所在的注册表键（按用户）。
pub const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
/// 值名。
pub const VALUE: &str = "Shell";
/// 备份键。
pub const BACKUP: &str = r"Software\ZenFile\ShellHost";
/// 原值缺失时的占位符：与「原值是空串」区分开。
pub const ABSENT: &str = "<ABSENT>";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn open(sub: &str, write: bool) -> Option<HKEY> {
    let mut h: HKEY = std::ptr::null_mut();
    let sw = wide(sub);
    let rc = if write {
        RegCreateKeyW(HKEY_CURRENT_USER, sw.as_ptr(), &mut h)
    } else {
        RegOpenKeyExW(HKEY_CURRENT_USER, sw.as_ptr(), 0, KEY_READ, &mut h)
    };
    (rc == ERROR_SUCCESS && !h.is_null()).then_some(h)
}

/// 读一个 `REG_SZ` 值。返回 `None` 表示值不存在或读取失败。
unsafe fn read_sz(key: HKEY, name: &str) -> Option<String> {
    let nw = wide(name);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let rc = RegQueryValueExW(key, nw.as_ptr(), std::ptr::null_mut(), &mut ty,
                              std::ptr::null_mut(), &mut len);
    if rc != ERROR_SUCCESS || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let rc = RegQueryValueExW(key, nw.as_ptr(), std::ptr::null_mut(), &mut ty,
                              buf.as_mut_ptr(), &mut len);
    if rc != ERROR_SUCCESS {
        return None;
    }
    buf.truncate(len as usize);
    let u: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Some(from_wide(&u))
}

unsafe fn write_sz(key: HKEY, name: &str, value: &str) -> Result<(), String> {
    let nw = wide(name);
    let vw = wide(value);
    let bytes = std::slice::from_raw_parts(vw.as_ptr() as *const u8, vw.len() * 2);
    let rc = RegSetValueExW(key, nw.as_ptr(), 0, REG_SZ, bytes.as_ptr(), bytes.len() as u32);
    (rc == ERROR_SUCCESS).then_some(()).ok_or_else(|| format!("RegSetValueExW({name}) = {rc}"))
}

unsafe fn delete_value(key: HKEY, name: &str) -> bool {
    let nw = wide(name);
    RegDeleteValueW(key, nw.as_ptr()) == ERROR_SUCCESS
}

/// 当前生效的登录外壳命令行（`None` = 未设置，系统用默认 `explorer.exe`）。
pub fn current() -> Option<String> {
    unsafe {
        let h = open(WINLOGON, false)?;
        let v = read_sz(h, VALUE);
        RegCloseKey(h);
        v
    }
}

/// 备份里的原始值。`Some(ABSENT)` 表示接管前本来没有 `Shell` 值。
pub fn backup() -> Option<String> {
    unsafe {
        let h = open(BACKUP, false)?;
        let v = read_sz(h, "Previous");
        RegCloseKey(h);
        v
    }
}

/// 接管状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// 未接管（可能残留着上一次还原留下的 `Previous`）。
    NotApplied,
    /// 已接管：`applied` 是当前值，`previous` 是接管前的原值（可能是 `<ABSENT>`）。
    Applied { applied: String, previous: String },
    /// 有接管记录但当前值已被别人改过——不自动还原，交给用户决定。
    Drifted { applied: Option<String>, previous: String },
}

pub fn status() -> Status {
    let cur = current();
    // 判据与 `apply()` 一致：必须同时有 `Applied` 且它与注册表当前值相同，
    // 才算「仍在接管」。只看 `Previous` 会把「已还原」误报成「已接管」。
    let (Some(applied), Some(prev)) = (backup_applied(), backup()) else {
        return Status::NotApplied;
    };
    match cur {
        Some(v) if v.trim() == applied.trim() && v.trim() == expected_command().trim() => {
            Status::Applied { applied: v, previous: prev }
        }
        other => Status::Drifted { applied: other, previous: prev },
    }
}

/// 本进程所属 exe 的接管命令行（带引号，路径含空格时必需）。
pub fn expected_command() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("ZenFile.exe"));
    command_for(&exe)
}

fn command_for(exe: &Path) -> String {
    format!("\"{}\" --shell", exe.display())
}

/// 判断「当前是否已经处于本程序的接管态」。
///
/// **不能只看备份键是否存在**：`restore()` 会保留 `Previous` 便于反复还原，
/// 于是「已还原」的备份键里仍然有 `Previous`。若用它判断首次接管，第二次
/// 接管会把上一次的 `Previous`（可能是 `<ABSENT>`）当成真正的原值，导致
/// 用户原本的 `explorer.exe` 被覆盖成 `<ABSENT>`，还原后值被删掉。
///
/// 正确判据是三个条件同时成立：
/// 1. 备份里有 `Applied`（还原时会清空它）；
/// 2. 备份里的 `Applied` 与注册表当前值一致（中途被别人改过就不算）；
/// 3. 当前值等于本程序期望的命令行。
pub fn is_applied_for(exe: &Path) -> bool {
    let want = command_for(exe);
    match (backup_applied(), current()) {
        (Some(applied), Some(cur)) => {
            applied.trim() == want.trim() && cur.trim() == want.trim()
        }
        _ => false,
    }
}

/// 备份里的 `Applied`（当前生效的接管命令行）。还原时被清空。
pub fn backup_applied() -> Option<String> {
    unsafe {
        let h = open(BACKUP, false)?;
        let v = read_sz(h, "Applied");
        RegCloseKey(h);
        v
    }
}

/// 写入接管。已接管且值未变时是空操作（不覆盖已有备份，避免二次接管把
/// 「原始值」记成上一次的接管值）。
pub fn apply(exe: &Path) -> Result<(), String> {
    let want = command_for(exe);
    // 已处于本程序的接管态：只保证注册表值正确，绝不动 `Previous`。
    if is_applied_for(exe) {
        return Ok(());
    }
    unsafe {
        let h = open(WINLOGON, true).ok_or("无法打开 Winlogon 键")?;
        let existing = read_sz(h, VALUE);
        // 上一步还原留下的 `Previous` 只有在 `Applied` 仍存在时才可信：
        // `Applied` 存在且等于当前值 = 仍在接管中（例如换了安装路径后重新
        // 接管），此时保留最原始的那份原值；否则说明上一次已经还原过，
        // 现在是一次全新的接管，必须重新记录当前的原值。
        let resume = match (backup_applied(), existing.as_deref()) {
            (Some(applied), Some(cur)) => applied.trim() == cur.trim(),
            _ => false,
        };
        if resume {
            write_sz(h, VALUE, &want)?;
            RegCloseKey(h);
            let bh = open(BACKUP, true).ok_or("无法打开备份键")?;
            write_sz(bh, "Applied", &want)?;
            RegCloseKey(bh);
            return Ok(());
        }
        // 首次接管（或上一次已还原）：先记当前原值（缺失记 ABSENT），再写。
        let prev = existing.unwrap_or_else(|| ABSENT.to_owned());
        let bh = open(BACKUP, true).ok_or("无法打开备份键")?;
        write_sz(bh, "Previous", &prev)?;
        write_sz(bh, "Applied", &want)?;
        RegCloseKey(bh);
        write_sz(h, VALUE, &want)?;
        RegCloseKey(h);
    }
    Ok(())
}

/// 还原。没有备份时不动注册表（幂等，重复调用安全）。
pub fn restore() -> Result<(), String> {
    let prev = match backup() {
        None => return Ok(()),
        Some(p) => p,
    };
    unsafe {
        let h = open(WINLOGON, true).ok_or("无法打开 Winlogon 键")?;
        if prev.trim() == ABSENT {
            delete_value(h, VALUE);
        } else {
            write_sz(h, VALUE, &prev)?;
        }
        RegCloseKey(h);
        // 备份键本身不删：留着 Previous 便于反复还原与排查；下次 apply 会
        // 复用它。但把 Applied 清空，status() 才不会误判为「仍在接管」。
        if let Some(bh) = open(BACKUP, true) {
            delete_value(bh, "Applied");
            RegCloseKey(bh);
        }
    }
    Ok(())
}

/// 清掉备份键（卸载时用：还原之后连备份一起删，不留痕迹）。
pub fn clear_backup() -> Result<(), String> {
    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        let sw = wide(BACKUP);
        // RegDeleteKeyW 需要 Win32_System_Registry 的写权限；这里用删除值 +
        // 让键保留的方式：卸载场景下空键无害，且避免误删用户其它设置。
        if RegOpenKeyExW(HKEY_CURRENT_USER, sw.as_ptr(), 0, KEY_WRITE, &mut h) == ERROR_SUCCESS
            && !h.is_null()
        {
            delete_value(h, "Previous");
            delete_value(h, "Applied");
            RegCloseKey(h);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_is_quoted_and_has_shell_switch() {
        let c = command_for(Path::new(r"C:\Program Files\ZenFile\ZenFile.exe"));
        assert!(c.starts_with('"'), "路径含空格时必须带引号");
        assert!(c.ends_with("\" --shell"), "必须带 --shell 开关：{c}");
        assert!(c.contains(r"C:\Program Files\ZenFile\ZenFile.exe"));
    }

    #[test]
    fn absent_marker_is_not_a_real_command() {
        // `<ABSENT>` 是内部占位符，永远不能当成命令行写进注册表。
        assert!(ABSENT.starts_with('<') && ABSENT.ends_with('>'));
        assert_ne!(ABSENT, "explorer.exe");
    }

    #[test]
    fn keys_are_hkcu_only() {
        // 硬约束：三条路径都不允许出现 HKLM / HKEY_LOCAL_MACHINE。
        for k in [WINLOGON, BACKUP] {
            assert!(!k.contains("HKLM"));
            assert!(!k.to_uppercase().contains("HKEY_LOCAL_MACHINE"));
            assert!(!k.starts_with("\\"));
        }
        assert!(WINLOGON.contains("Winlogon"));
    }

    #[test]
    fn value_name_is_shell() {
        assert_eq!(VALUE, "Shell");
    }

    /// 回归：还原后备份里仍留着 `Previous`，此时再接管**不能**把它当成
    /// 真正的原值。
    ///
    /// 旧实现的 bug：用「备份键存在」判断首次接管，于是
    /// `apply → restore → apply → restore` 的第二轮会把用户原本的
    /// `explorer.exe` 覆盖成上一轮的 `<ABSENT>`，还原时直接删掉值。
    #[test]
    fn stale_previous_is_not_reused_after_restore() {
        // 纯逻辑复现：接管判据必须要求 Applied 存在且等于当前值。
        fn resume_decision(backup_applied: Option<&str>, current: Option<&str>) -> bool {
            match (backup_applied, current) {
                (Some(a), Some(c)) => a.trim() == c.trim(),
                _ => false,
            }
        }
        // 已还原：Applied 被清空，Previous 仍在 → 不是接管中，必须重新记录原值。
        assert!(!resume_decision(None, Some("explorer.exe")));
        // 接管中：Applied 与当前值一致 → 保留最原始的原值。
        assert!(resume_decision(Some(r#""C:\Z\ZenFile.exe" --shell"#),
                                Some(r#""C:\Z\ZenFile.exe" --shell"#)));
        // 当前值被外部改过 → 不当作接管中，避免把外部改动误记成原值。
        assert!(!resume_decision(Some(r#""C:\Z\ZenFile.exe" --shell"#), Some("explorer.exe")));
        // 值被外部删除 → 同上。
        assert!(!resume_decision(Some(r#""C:\Z\ZenFile.exe" --shell"#), None));
    }
}

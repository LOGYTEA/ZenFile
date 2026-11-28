//! Windows Shell 接管（HKCU 作用域）。
//!
//! 全部写入 `HKEY_CURRENT_USER\Software\Classes`，不需要管理员权限，也不改
//! 系统级 HKLM。每次改动前把原值备份到
//! `HKCU\Software\ZenFile\ShellIntegration\Backup`，关闭开关或「全部还原」
//! 时逐项恢复；新建的 ZenFile 专属键记录在 `CreatedKeys`，还原时整棵删除。
//! 宿主只通过 `lib.rs` 的 C ABI 传位掩码与扩展名列表，主程序不链 Win32。

#![cfg(windows)]

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::{
    SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_FLUSHNOWAIT, SHCNF_IDLIST,
};

pub const BIT_FOLDER: u32 = 1 << 0;
pub const BIT_THISPC: u32 = 1 << 1;
pub const BIT_LIBRARY: u32 = 1 << 2;
pub const BIT_ARCHIVE: u32 = 1 << 3;
pub const BIT_PICKER: u32 = 1 << 4;
/// 接管桌面 / 资源管理器回收站的默认打开动作。
pub const BIT_RECYCLE: u32 = 1 << 5;
/// 接管 Win+E：由常驻代理的低级键盘钩子拦截，改为打开 / 唤醒 ZenFile。
pub const BIT_WIN_E: u32 = 1 << 6;
/// 接管「打开文件夹」：把「文件夹默认打开」动词指向 ZenFile，并（配合注入）
/// 让应用内「打开所在文件夹 / 在磁盘中显示」落到 ZenFile。
pub const BIT_OPEN_FOLDER: u32 = 1 << 7;

const BACKUP: &str = r"Software\ZenFile\ShellIntegration\Backup";
/// 常驻文件选择接管进程的开机自启位置（HKCU，无需管理员权限）。
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AGENT_VALUE: &str = "ZenFilePickAgent";
const STATE: &str = r"Software\ZenFile\ShellIntegration";
const CREATED: &str = "CreatedKeys";
const THIS_PC: &str =
    r"CLSID\{20D04FE0-3AEA-1069-A2D8-08002B30309D}\shell";
/// Windows 回收站的 Shell 命名空间 CLSID。
const RECYCLE: &str =
    r"CLSID\{645FF040-5081-101B-9F08-00AA002F954E}\shell";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn open(root: HKEY, sub: &str, write: bool) -> Option<HKEY> {
    let mut h: HKEY = std::ptr::null_mut();
    let sw = wide(sub);
    // RegCreateKeyW 不需要 Win32_Security feature；RegCreateKeyExW 需要。
    let rc = if write {
        RegCreateKeyW(root, sw.as_ptr(), &mut h)
    } else {
        RegOpenKeyExW(root, sw.as_ptr(), 0, KEY_READ, &mut h)
    };
    (rc == ERROR_SUCCESS && !h.is_null()).then_some(h)
}

/// 读一个键的默认值（UTF-16 字节）。
unsafe fn read_default(root: HKEY, sub: &str) -> Option<Vec<u8>> {
    let h = open(root, sub, false)?;
    let mut len: u32 = 0;
    let mut ty: u32 = 0;
    let q = RegQueryValueExW(h, std::ptr::null(), std::ptr::null(), &mut ty,
                             std::ptr::null_mut(), &mut len);
    if q != ERROR_SUCCESS || len == 0 || len > 256 * 1024 {
        RegCloseKey(h);
        return None;
    }
    let mut buf = vec![0u8; len as usize + 2];
    let r = RegQueryValueExW(h, std::ptr::null(), std::ptr::null(), &mut ty,
                             buf.as_mut_ptr(), &mut len);
    RegCloseKey(h);
    if r != ERROR_SUCCESS { return None; }
    buf.truncate(len as usize);
    Some(buf)
}

unsafe fn write_default(root: HKEY, sub: &str, value: &str) -> bool {
    let Some(h) = open(root, sub, true) else { return false };
    let v = wide(value);
    let bytes = v.len() * 2;
    let rc = RegSetValueExW(h, std::ptr::null(), 0, REG_SZ,
                            v.as_ptr() as *const u8, bytes as u32);
    RegCloseKey(h);
    rc == ERROR_SUCCESS
}

/// 写一个命名值（Run 自启用；默认值写入用 write_default）。
unsafe fn write_named_value(root: HKEY, sub: &str, name: &str, value: &str) -> bool {
    let Some(h) = open(root, sub, true) else { return false };
    let n = wide(name);
    let v = wide(value);
    let rc = RegSetValueExW(h, n.as_ptr(), 0, REG_SZ,
                            v.as_ptr() as *const u8, (v.len() * 2) as u32);
    RegCloseKey(h);
    rc == ERROR_SUCCESS
}

unsafe fn delete_value(root: HKEY, sub: &str, name: *const u16) {
    // 写打开会把原本不存在的键凭空建出来；但只读句柄又没有
    // RegDeleteValueW 所需的 KEY_SET_VALUE。先只读探测存在性，
    // 再用写权限打开删除，两者兼顾。
    if let Some(probe) = open(root, sub, false) {
        RegCloseKey(probe);
    } else {
        return;
    }
    if let Some(h) = open(root, sub, true) {
        RegDeleteValueW(h, name);
        RegCloseKey(h);
    }
}

/// 整棵删除（RegDeleteTreeW 会递归删子键）。
unsafe fn delete_tree(root: HKEY, sub: &str) {
    if sub.is_empty() { return; }
    let sw = wide(sub);
    RegDeleteTreeW(root, sw.as_ptr());
}

// ---------------------------------------------------------------------------
// 备份 / 还原
// ---------------------------------------------------------------------------

fn backup_name(sub: &str) -> String { sub.replace('\\', "|") }

/// 记录原值后再覆盖；`<ABSENT>` 表示原本没有默认值。
unsafe fn backup_exists(name: *const u16) -> bool {
    let Some(h) = open(HKEY_CURRENT_USER, BACKUP, false) else { return false };
    let mut len: u32 = 0;
    let rc = RegQueryValueExW(h, name, std::ptr::null(), std::ptr::null_mut(),
                              std::ptr::null_mut(), &mut len);
    RegCloseKey(h);
    rc == ERROR_SUCCESS
}

unsafe fn backup_and_set(root: HKEY, sub: &str, value: &str) -> bool {
    let bn = wide(&backup_name(sub));
    // 一次 apply 里同一个键可能被写两次（例如扩展名列表 + 「所有文件」
    // 图标批量写）。第二次若重新备份，会把第一次写入的新值当成原值，
    // 还原时把这些键错误地保留下来。已有备份就只覆盖值。
    if backup_exists(bn.as_ptr()) { return write_default(root, sub, value); }
    let original = match read_default(root, sub) {
        Some(bytes) => {
            let u: Vec<u16> = bytes.as_chunks::<2>().0.iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            from_wide(&u)
        }
        None => "<ABSENT>".to_owned(),
    };
    if let Some(h) = open(HKEY_CURRENT_USER, BACKUP, true) {
        let b = wide(&original);
        RegSetValueExW(h, bn.as_ptr(), 0, REG_SZ,
                       b.as_ptr() as *const u8, (b.len() * 2) as u32);
        RegCloseKey(h);
    }
    write_default(root, sub, value)
}

unsafe fn note_created(sub: &str) {
    let Some(h) = open(HKEY_CURRENT_USER, STATE, true) else { return };
    let mut existing = String::new();
    let mut len: u32 = 0;
    if RegQueryValueExW(h, wide(CREATED).as_ptr(), std::ptr::null(),
                        std::ptr::null_mut(), std::ptr::null_mut(), &mut len)
        == ERROR_SUCCESS && len > 0 {
        let mut buf = vec![0u16; (len as usize / 2) + 2];
        if RegQueryValueExW(h, wide(CREATED).as_ptr(), std::ptr::null(),
                            std::ptr::null_mut(), buf.as_mut_ptr() as *mut u8, &mut len)
            == ERROR_SUCCESS {
            existing = from_wide(&buf);
        }
    }
    if !existing.split('\n').any(|x| x == sub) {
        if !existing.is_empty() { existing.push('\n'); }
        existing.push_str(sub);
        let v = wide(&existing);
        RegSetValueExW(h, wide(CREATED).as_ptr(), 0, REG_SZ,
                       v.as_ptr() as *const u8, (v.len() * 2) as u32);
    }
    RegCloseKey(h);
}

/// 读一个键的命名值（UTF-16 字节）。`None` = 值不存在。
unsafe fn read_named(root: HKEY, sub: &str, name: &str) -> Option<Vec<u8>> {
    let h = open(root, sub, false)?;
    let nw = wide(name);
    let mut len: u32 = 0;
    let mut ty: u32 = 0;
    let q = RegQueryValueExW(h, nw.as_ptr(), std::ptr::null(), &mut ty,
                             std::ptr::null_mut(), &mut len);
    if q != ERROR_SUCCESS || len == 0 || len > 256 * 1024 {
        RegCloseKey(h);
        return None;
    }
    let mut buf = vec![0u8; len as usize + 2];
    let r = RegQueryValueExW(h, nw.as_ptr(), std::ptr::null(), &mut ty,
                             buf.as_mut_ptr(), &mut len);
    RegCloseKey(h);
    if r != ERROR_SUCCESS { return None; }
    buf.truncate(len as usize);
    Some(buf)
}

/// 命名值的备份键名：默认值用 `sub`，命名值用 `sub|~name`。
///
/// 前缀 `~` 把「命名值」与「子键」区分开——`backup_name` 用 `|` 表示路径
/// 分隔，没有它时 `sub|name` 会被 `restore_backups` 当成子键路径去写默认
/// 值，还原时把值写到错误的键上。
fn backup_name_for(sub: &str, name: Option<&str>) -> String {
    match name {
        Some(n) => format!("{}|~{}", backup_name(sub), n),
        None => backup_name(sub),
    }
}

/// 记录一个命名值的原值后再覆盖；`<ABSENT>` 表示原本没有这个值。
///
/// 与 `backup_and_set` 同一套语义：同一键只备份一次，避免把本次写入的值
/// 当成原值。模式二必须用它来动 `DelegateExecute`——那是 Explorer 的 COM
/// 委托标记，还原错了会把系统的「打开文件夹」弄坏。
unsafe fn backup_named_and_set(root: HKEY, sub: &str, name: &str, value: &str) -> bool {
    let bn = wide(&backup_name_for(sub, Some(name)));
    if !backup_exists(bn.as_ptr()) {
        let original = match read_named(root, sub, name) {
            Some(bytes) => {
                let u: Vec<u16> = bytes.as_chunks::<2>().0.iter()
                    .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                from_wide(&u)
            }
            None => "<ABSENT>".to_owned(),
        };
        if let Some(h) = open(HKEY_CURRENT_USER, BACKUP, true) {
            let b = wide(&original);
            RegSetValueExW(h, bn.as_ptr(), 0, REG_SZ,
                           b.as_ptr() as *const u8, (b.len() * 2) as u32);
            RegCloseKey(h);
        }
    }
    write_named_value(root, sub, name, value)
}

/// 删除一个我们在模式下改写过的命名值（还原 `DelegateExecute` 用）。
unsafe fn delete_named(root: HKEY, sub: &str, name: &str) {
    let nw = wide(name);
    delete_value(root, sub, nw.as_ptr());
}

const CREATED_VALS: &str = "CreatedValues";

/// 记录一个「我们新建的命名值」，还原时只删这一个值（不清整棵共享键）。
/// 用于 `.ext\OpenWithProgids` 这种被多个应用共用的键：往里加
/// `ZenFile.File.<ext>` 让 ZenFile 出现在右键「打开方式」子菜单，但绝不能
/// 整棵删除（会误删别家应用的登记）。
unsafe fn note_created_value(sub: &str, name: &str) {
    let Some(h) = open(HKEY_CURRENT_USER, STATE, true) else { return };
    let entry = format!("{sub}|{name}");
    let mut existing = String::new();
    let mut len: u32 = 0;
    let key = wide(CREATED_VALS);
    if RegQueryValueExW(h, key.as_ptr(), std::ptr::null(),
                        std::ptr::null_mut(), std::ptr::null_mut(), &mut len)
        == ERROR_SUCCESS && len > 0 {
        let mut buf = vec![0u16; (len as usize / 2) + 2];
        if RegQueryValueExW(h, key.as_ptr(), std::ptr::null(),
                            std::ptr::null_mut(), buf.as_mut_ptr() as *mut u8, &mut len)
            == ERROR_SUCCESS {
            existing = from_wide(&buf);
        }
    }
    if !existing.split('\n').any(|x| x == entry) {
        if !existing.is_empty() { existing.push('\n'); }
        existing.push_str(&entry);
        let v = wide(&existing);
        RegSetValueExW(h, key.as_ptr(), 0, REG_SZ,
                       v.as_ptr() as *const u8, (v.len() * 2) as u32);
    }
    RegCloseKey(h);
}

unsafe fn delete_created_values() {
    let Some(raw) = read_default_str(HKEY_CURRENT_USER, STATE, CREATED_VALS) else { return };
    for entry in raw.split('\n').filter(|s| !s.is_empty()) {
        let Some((sub, name)) = entry.split_once('|') else { continue };
        let nw = wide(name);
        delete_value(HKEY_CURRENT_USER, sub, nw.as_ptr());
        prune_empty(sub);
    }
    delete_value(HKEY_CURRENT_USER, STATE, wide(CREATED_VALS).as_ptr());
}

/// 删除空键后继续向上清理因递归创建而留下的空父键，直到
/// `Software\Classes` 这一层为止（绝不删根键）。
/// 键里是否还有任何值（含默认值）。RegDeleteKeyW 只要求无子键、不看值，
/// 所以直接删父键会把用户原有的文件关联默认值一起抹掉。
unsafe fn key_has_values(sub: &str) -> bool {
    let Some(h) = open(HKEY_CURRENT_USER, sub, false) else { return false };
    let mut name = [0u16; 256];
    let mut nlen: u32 = 256;
    let mut ty: u32 = 0;
    let mut data = [0u8; 256];
    let mut dlen: u32 = 256;
    let rc = RegEnumValueW(h, 0, name.as_mut_ptr(), &mut nlen,
                           std::ptr::null(), &mut ty,
                           data.as_mut_ptr(), &mut dlen);
    RegCloseKey(h);
    rc == ERROR_SUCCESS
}

unsafe fn prune_empty(sub: &str) {
    let mut cur = sub.to_owned();
    for _ in 0..6 {
        if key_has_values(&cur) { break; }
        let sw = wide(&cur);
        if RegDeleteKeyW(HKEY_CURRENT_USER, sw.as_ptr()) != ERROR_SUCCESS { break; }
        let Some(i) = cur.rfind('\\') else { break; };
        let parent = cur[..i].to_owned();
        if parent == "Software\\Classes" || parent == "Software" { break; }
        cur = parent;
    }
}

unsafe fn restore_backups() {
    let Some(h) = open(HKEY_CURRENT_USER, BACKUP, false) else { return };
    let mut saved: Vec<(String, String)> = Vec::new();
    for i in 0..4096u32 {
        let mut name = vec![0u16; 512];
        let mut nlen: u32 = name.len() as u32;
        let mut ty: u32 = 0;
        let mut buf = vec![0u16; 4096];
        let mut blen: u32 = (buf.len() * 2) as u32;
        let rc = RegEnumValueW(h, i, name.as_mut_ptr(), &mut nlen,
                               std::ptr::null(), &mut ty,
                               buf.as_mut_ptr() as *mut u8, &mut blen);
        if rc != ERROR_SUCCESS { break; }
        saved.push((from_wide(&name), from_wide(&buf)));
    }
    RegCloseKey(h);
    for (name, value) in saved {
        if name == CREATED { continue; }
        // 命名值备份形如 `sub|~name`：`|~` 之前是键路径（`|`↔`\`），之后是
        // 值名。默认值备份没有 `|~`，整串就是键路径。
        if let Some((sub_part, vname)) = name.rsplit_once("|~") {
            let sub = sub_part.replace('|', "\\");
            let nw = wide(vname);
            if value == "<ABSENT>" {
                delete_value(HKEY_CURRENT_USER, &sub, nw.as_ptr());
                // 命名值删掉后，键可能变空（模式二会把原本不存在的
                // `Folder\shell\open\command` 连同 DelegateExecute 一起清掉）。
                prune_empty(&sub);
            } else {
                write_named_value(HKEY_CURRENT_USER, &sub, vname, &value);
            }
            continue;
        }
        let sub = name.replace('|', "\\");
        if value == "<ABSENT>" {
            delete_value(HKEY_CURRENT_USER, &sub, std::ptr::null());
            // 「所有文件」图标接管会创建大量原本不存在的 DefaultIcon 键；
            // 删掉默认值后必须把空键也清掉，否则还原后留下上千个空键。
            // RegDeleteKeyW 只删空键，键里还有别的值时会安全失败。
            prune_empty(&sub);
        } else {
            write_default(HKEY_CURRENT_USER, &sub, &value);
        }
    }
}

unsafe fn restore_created() {
    if let Some(raw) = read_default_str(HKEY_CURRENT_USER, STATE, CREATED) {
        for sub in raw.split('\n').filter(|s| !s.is_empty()) {
            delete_tree(HKEY_CURRENT_USER, sub);
        }
    }
    delete_value(HKEY_CURRENT_USER, STATE, wide(CREATED).as_ptr());
}

unsafe fn read_default_str(root: HKEY, sub: &str, name: &str) -> Option<String> {
    let h = open(root, sub, false)?;
    let nw = wide(name);
    let mut len: u32 = 0;
    let mut ty: u32 = 0;
    let q = RegQueryValueExW(h, nw.as_ptr(), std::ptr::null(), &mut ty,
                             std::ptr::null_mut(), &mut len);
    if q != ERROR_SUCCESS || len == 0 || len > 1024 * 1024 {
        RegCloseKey(h);
        return None;
    }
    let mut buf = vec![0u16; (len as usize / 2) + 2];
    let r = RegQueryValueExW(h, nw.as_ptr(), std::ptr::null(), &mut ty,
                             buf.as_mut_ptr() as *mut u8, &mut len);
    RegCloseKey(h);
    (r == ERROR_SUCCESS).then(|| from_wide(&buf))
}

fn notify_shell() {
    unsafe {
        // FLUSHNOWAIT 才会立刻重建图标缓存；部分 Windows 11 版本还要
        // 第二次普通通知，单发一次经常看不到图标变化。
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32,
                       SHCNF_IDLIST | SHCNF_FLUSHNOWAIT,
                       std::ptr::null(), std::ptr::null());
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST,
                       std::ptr::null(), std::ptr::null());
    }
}

// ---------------------------------------------------------------------------
// 具体接管项
// ---------------------------------------------------------------------------

fn command(exe: &str) -> String { format!("\"{exe}\" --detached \"%1\"") }

/// 注册 ZenFile 这个「应用」的身份：`Applications\ZenFile.exe`。
///
/// 这一步是「打开方式」里能不能看到 ZenFile、以及看到的是友好名还是
/// `zenfile.exe` 的关键：
///   * `FriendlyAppName = "ZenFile"` —— 系统在「打开方式」列表里显示的名字
///     （否则回退到可执行文件名 zenfile.exe）；
///   * `shell\open\command` —— 从「打开方式」启动时的命令行；
///   * `SupportedTypes\<ext>` —— 让这些类型在「打开方式」候选里列出本应用
///     （写入我们自己的子树，可整棵还原，不碰共享的 .ext\OpenWithProgids）。
unsafe fn register_application(exe: &str, exts: &[String]) -> bool {
    let app = r"Software\Classes\Applications\ZenFile.exe";
    let cmd = format!(r"{app}\shell\open\command");
    let ok = write_default(HKEY_CURRENT_USER, app, "ZenFile")
        && write_named_value(HKEY_CURRENT_USER, app, "FriendlyAppName", "ZenFile")
        && write_default(HKEY_CURRENT_USER, &cmd, &command(exe));
    if !ok { return false; }
    for e in exts {
        let sub = format!(r"{app}\SupportedTypes\.{e}");
        // 值名是空的（REG_SZ ""），键的存在即代表支持该类型。
        let _ = write_named_value(HKEY_CURRENT_USER, &sub, "", "");
    }
    note_created(app);
    ok
}

/// 类型友好名：「ZenFile 内置 文档（.txt）」这类。用户明确要「ZenFile 内置xxx」
/// 而不是 zenfile.exe，所以 ProgID 的 FriendlyTypeName 与「打开方式」都走它。
fn friendly_type_name(ext: &str) -> String {
    format!("ZenFile 内置 {ext}", ext = ext.to_ascii_uppercase())
}


/// 把某类 Shell 对象的默认动词指向 ZenFile，同时注册专属动词。
unsafe fn take_shell_object(sub: &str, exe: &str) -> bool {
    let verb = format!("{sub}\\ZenFile\\command");
    let ok = write_default(HKEY_CURRENT_USER, &verb, &command(exe)) &&
             backup_and_set(HKEY_CURRENT_USER, sub, "ZenFile");
    if ok { note_created(&format!("{sub}\\ZenFile")); }
    ok
}

/// 「接管文件夹打开」的实现方式。与设置页下拉一一对应，也写进代理配置，
/// 供模式三（代理监视）读取。0 = 关闭。
pub const FOLDER_OPEN_OFF: u8 = 0;
/// 路径一：把 `Directory\shell` / `Folder\shell` 的**默认动词**指向 ZenFile。
/// 探针实测：Explorer 双击文件夹、`start`、`ShellExecuteEx` 默认动词都吃这一条。
pub const FOLDER_OPEN_DEFAULT_VERB: u8 = 1;
/// 路径二：覆盖 `Folder\shell\open` 的 command，并在 HKCU 把继承来的
/// `DelegateExecute` 遮蔽为空串。系统默认的 `open` 动词带 COM 委托 GUID，
/// 不清掉它，改 command 完全无效（探针实测）。
pub const FOLDER_OPEN_OPEN_VERB: u8 = 2;
/// 路径三：不碰注册表，由常驻代理轮询 Explorer 的 `CabinetWClass` 窗口，
/// 关掉新窗口并改用 ZenFile 打开。只在拿不到窗口路径时才放弃（宁可不动）。
pub const FOLDER_OPEN_AGENT_WATCH: u8 = 3;

/// 「打开文件夹」按选定方式接管。返回是否写入成功（模式三不写注册表，
/// 恒为 true——它的实现完全在代理里）。
unsafe fn take_open_folder(exe: &str, mode: u8) -> bool {
    match mode {
        FOLDER_OPEN_DEFAULT_VERB => {
            // 探针实测这条有效：默认动词被改后 start / 双击都会走它。
            // 两个键都要写（Directory = 文件系统目录，Folder = 所有文件夹，
            // 含此电脑里的），用非短路求值，避免一个失败另一个就不写。
            let a = take_shell_object(r"Software\Classes\Directory\shell", exe);
            let b = take_shell_object(r"Software\Classes\Folder\shell", exe);
            a && b
        }
        FOLDER_OPEN_OPEN_VERB => {
            let sub = r"Software\Classes\Folder\shell\open";
            let cmd = format!(r"{sub}\command");
            let value = command(exe);
            // 三个值都必须走「备份再写」，否则还原时会残留。顺序：
            // command 默认值 → 遮蔽 DelegateExecute → 多选模型。
            let ok = backup_and_set(HKEY_CURRENT_USER, &cmd, &value)
                && backup_named_and_set(HKEY_CURRENT_USER, &cmd,
                                        "DelegateExecute", "");
            if ok {
                // 带 `--detached "%1"` 的普通命令行动词需要声明多选模型，
                // 否则资源管理器会把多选当成「打开方式」处理。
                backup_named_and_set(HKEY_CURRENT_USER, sub,
                                     "MultiSelectModel", "Document");
            }
            ok
        }
        FOLDER_OPEN_AGENT_WATCH => {
            // 模式三完全由代理实现（见 pickagent 的 Explorer 窗口监视）。
            // 注册表这一侧只保证代理开机自启。
            let agent = format!("\"{exe}\" --agent");
            write_named_value(HKEY_CURRENT_USER, RUN, AGENT_VALUE, &agent)
        }
        _ => false,
    }
}

/// 把回收站 CLSID 的默认动词改成 ZenFile（--recycle 打开虚拟页）。
/// 与 take_shell_object 一样先备份，可一键还原。
unsafe fn take_recycle(exe: &str) -> bool {
    let sub = format!(r"Software\Classes\{RECYCLE}");
    let cmd = format!(r"{sub}\ZenFile\command");
    let value = format!("\"{exe}\" --recycle");
    let ok = write_default(HKEY_CURRENT_USER, &cmd, &value)
        && backup_and_set(HKEY_CURRENT_USER, &sub, "ZenFile");
    if ok { note_created(&format!(r"{sub}\ZenFile")); }
    ok
}

const ARCHIVE_EXTS: &[&str] = &[
    "zip", "7z", "rar", "tar", "gz", "bz2", "xz", "cab", "iso", "jar", "war",
    "apk", "xz", "zst", "lz4", "tgz", "tbz", "txz",
];

/// 为扩展名注册 ProgID + 打开命令；`icons` 时同时接管 DefaultIcon。
unsafe fn take_ext(ext: &str, exe: &str, icon: Option<&str>) -> bool {
    let e = ext.trim_start_matches('.').to_ascii_lowercase();
    if e.is_empty() || e.contains(|c: char| !c.is_ascii_alphanumeric()) { return false; }
    let prog = format!(r"Software\Classes\ZenFile.File.{e}");
    let dot = format!(r"Software\Classes\.{e}");
    let cmd = format!(r"{prog}\shell\open\command");
    let ok = write_default(HKEY_CURRENT_USER, &cmd, &command(exe))
        && backup_and_set(HKEY_CURRENT_USER, &dot, &format!("ZenFile.File.{e}"));
    if ok {
        // 友好类型名：资源管理器 / 「打开方式」里显示「ZenFile 内置 TXT」。
        write_default(HKEY_CURRENT_USER, &prog, &friendly_type_name(&e));
        write_named_value(HKEY_CURRENT_USER, &prog, "FriendlyTypeName",
                          &friendly_type_name(&e));
        // 归属到 ZenFile.exe 这个应用，让打开方式归到「ZenFile」名下。
        write_named_value(HKEY_CURRENT_USER, &prog, "Application", "ZenFile.exe");
        note_created(&prog);
        // 进入右键「打开方式」子菜单：往共享的 OpenWithProgids 加本类型 ProgID
        // （只加一个命名值，还原时只删这一个，不碰别家应用的登记）。
        let owp = format!(r"{dot}\OpenWithProgids");
        let progid = format!("ZenFile.File.{e}");
        if write_named_value(HKEY_CURRENT_USER, &owp, &progid, "") {
            note_created_value(&owp, &progid);
        }
    }
    if ok {
        if let Some(ico) = icon {
            // .ext 的默认值已被改成 ZenFile.File.<ext>，Windows 实际从
            // ProgID 的 DefaultIcon 取图标；只写 .ext\DefaultIcon 无效。
            let value = format!("\"{ico}\",0");
            backup_and_set(HKEY_CURRENT_USER,
                           &format!(r"{prog}\DefaultIcon"), &value);
            backup_and_set(HKEY_CURRENT_USER,
                           &format!(r"{dot}\DefaultIcon"), &value);
        }
    }
    ok
}

/// 图标来自 PE 资源、系统或快捷方式目标的类型：替换它们的图标等于把
/// 别人的程序伪装成 ZenFile，属于无差别劫持，永不接管。
/// 即便注册表里恰好查不到 DefaultIcon，也一律跳过。
const PROTECTED_EXTS: &[&str] = &[
    // 可执行 / 模块 / 安装包
    "exe", "dll", "sys", "ocx", "drv", "cpl", "scr", "efi", "bin", "com", "pif",
    "msi", "msp", "msu", "appx", "appxbundle", "msix", "msixbundle", "jar",
    // 脚本（图标由宿主提供，接管还有安全含义）
    "bat", "cmd", "ps1", "psm1", "psd1", "vbs", "vbe", "js", "jse",
    "wsf", "wsh", "hta", "reg",
    // 快捷方式 / 图标资源 / 主题
    "lnk", "url", "ico", "icns", "cur", "ani", "icl", "theme",
    "themepack", "deskthemepack",
    // 系统虚拟类型
    "scf", "library-ms", "search-ms", "msc", "grp", "job", "contact",
];

/// 大小写不敏感；注册表里的扩展名通常是小写，但不能假设。
fn is_protected_ext(e: &str) -> bool {
    let lower = e.to_ascii_lowercase();
    PROTECTED_EXTS.contains(&lower.as_str())
}

/// 系统或第三方已经为该扩展名提供图标时，一律不接管。
/// 例如 `exefile\DefaultIcon = "%1",0` 表示图标取自 exe 自身资源。
unsafe fn has_default_icon(e: &str) -> bool {
    let non_empty = |b: Option<Vec<u8>>| b.is_some_and(|v| v.len() > 2);
    if non_empty(read_default(HKEY_CLASSES_ROOT, &format!(r".{e}\DefaultIcon"))) {
        return true;
    }
    if let Some(prog) = read_default_str(HKEY_CLASSES_ROOT, &format!(".{e}"), "")
        .filter(|p| !p.is_empty() && !p.starts_with('{')) {
        if non_empty(read_default(HKEY_CLASSES_ROOT,
                                  &format!(r"{prog}\DefaultIcon"))) {
            return true;
        }
    }
    false
}

/// 枚举 HKCR 下所有扩展名键（上限保护），用于「补全无图标类型」。
unsafe fn all_registered_exts(limit: usize) -> Vec<String> {
    let mut h: HKEY = std::ptr::null_mut();
    if RegOpenKeyExW(HKEY_CLASSES_ROOT, std::ptr::null(), 0, KEY_READ, &mut h)
        != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut out = Vec::new();
    for i in 0..limit as u32 {
        let mut name = vec![0u16; 256];
        let mut nlen: u32 = name.len() as u32;
        let rc = RegEnumKeyExW(h, i, name.as_mut_ptr(), &mut nlen,
                               std::ptr::null(), std::ptr::null_mut(),
                               std::ptr::null_mut(), std::ptr::null_mut());
        if rc != ERROR_SUCCESS { break; }
        let s = from_wide(&name);
        let e = s.strip_prefix('.').unwrap_or("");
        if !s.starts_with('.') || e.is_empty() || e.len() > 16 { continue; }
        if e.bytes().all(|c| c.is_ascii_alphanumeric()) { out.push(e.to_owned()); }
    }
    RegCloseKey(h);
    out
}

/// Registry verbs installed by the file-dialog takeover. Pure so the exact
/// command lines can be regression-tested without touching the registry.
fn picker_verbs(exe: &str) -> Vec<(&'static str, String)> {
    let templates: &[(&str, &str)] = &[
        (r"Software\Classes\*\shell\ZenFilePick",
         "\"{exe}\" --pick --pick-start \"%1\""),
        (r"Software\Classes\Directory\shell\ZenFilePick",
         "\"{exe}\" --pick --pick-folder --pick-start \"%1\""),
        (r"Software\Classes\Directory\Background\shell\ZenFilePick",
         "\"{exe}\" --pick --pick-folder --pick-start \"%V\""),
    ];
    templates.iter().map(|(k, v)| (*k, v.replace("{exe}", exe))).collect()
}

unsafe fn take_picker(exe: &str) -> bool {
    let root = r"Software\Classes\zenfile-pick";
    let cmd = format!(r"{root}\shell\open\command");
    let picker_cmd = format!("\"{exe}\" --pick \"%1\"");
    let mut ok = write_default(HKEY_CURRENT_USER, &cmd, &picker_cmd)
        && write_default(HKEY_CURRENT_USER, root, "URL: ZenFile 文件选择器");
    if ok {
        if let Some(h) = open(HKEY_CURRENT_USER, root, true) {
            let v = wide("");
            let n = wide("URL Protocol");
            RegSetValueExW(h, n.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, 2);
            RegCloseKey(h);
        }
        note_created(root);
    }
    // Global shell verbs: any file / folder / folder background can launch the
    // ZenFile picker instead of hunting for a native "Browse" button.
    for (sub, command) in picker_verbs(exe) {
        let cmdkey = format!(r"{sub}\command");
        if write_default(HKEY_CURRENT_USER, sub, "用 ZenFile 选择文件")
            && write_default(HKEY_CURRENT_USER, &cmdkey, &command) {
            note_created(sub);
            ok = true;
        }
    }
    // A real takeover needs a resident process: the global hotkey and the
    // 32/64-bit compatibility hooks cannot live in a registry verb. This is
    // HKCU-only and is removed by restore_all() when the switch goes off.
    let agent = format!("\"{exe}\" --agent");
    let agent_ok = write_named_value(HKEY_CURRENT_USER, RUN, AGENT_VALUE, &agent);
    ok = ok && agent_ok;
    ok
}

// ---------------------------------------------------------------------------
// 对外入口
// ---------------------------------------------------------------------------

/// 「接管文件夹打开」用哪条路径。占 mask 的第 8-9 位（bit0-7 是接管位、
/// 8-12 是扩展名分组——但分组走的是独立的 `assoc` 参数，mask 的这几位空着）。
pub const FOLDER_MODE_SHIFT: u32 = 8;
pub const FOLDER_MODE_MASK: u32 = 0b11 << FOLDER_MODE_SHIFT;

/// 从 mask 解出模式。bit0 未开 = 关闭；开了但模式位为 0 = 沿用旧行为
/// （默认动词），保证老配置升级后仍能用。
pub fn folder_mode(mask: u32) -> u8 {
    if mask & BIT_FOLDER == 0 { return FOLDER_OPEN_OFF; }
    match (mask & FOLDER_MODE_MASK) >> FOLDER_MODE_SHIFT {
        2 => FOLDER_OPEN_OPEN_VERB,
        3 => FOLDER_OPEN_AGENT_WATCH,
        _ => FOLDER_OPEN_DEFAULT_VERB,
    }
}

/// 把模式编码进 mask（bit0 与模式位一起维护）。
pub fn with_folder_mode(mask: u32, mode: u8) -> u32 {
    let cleared = mask & !(BIT_FOLDER | FOLDER_MODE_MASK);
    if mode == FOLDER_OPEN_OFF { return cleared; }
    let m = match mode {
        FOLDER_OPEN_OPEN_VERB => 2,
        FOLDER_OPEN_AGENT_WATCH => 3,
        _ => 1,
    };
    cleared | BIT_FOLDER | (m << FOLDER_MODE_SHIFT)
}

/// 先完整还原，再按配置重新写入；`mask=0 && exts 为空` 等价于还原。
pub fn apply(mask: u32, icon_scope: u8, exts: &[&str], exe: &str, icon: &str)
             -> Result<u32, String> {
    unsafe {
        restore_all()?;
        if mask == 0 && exts.is_empty() && icon_scope == 0 {
            notify_shell();
            return Ok(0);
        }
        let mut applied = 0u32;
        // bit0「接管文件夹打开」：三条路径都由 take_open_folder 落地。
        if mask & BIT_FOLDER != 0
            && take_open_folder(exe, folder_mode(mask)) { applied += 1; }
        if mask & BIT_THISPC != 0 {
            let sub = format!(r"Software\Classes\{THIS_PC}");
            if take_shell_object(&sub, exe) { applied += 1; }
        }
        if mask & BIT_LIBRARY != 0
            && take_shell_object(r"Software\Classes\LibraryFolder\shell", exe) { applied += 1; }
        if mask & BIT_PICKER != 0
            && take_picker(exe) { applied += 1; }
        if mask & BIT_RECYCLE != 0
            && take_recycle(exe) { applied += 1; }
        // bit7「接管打开文件夹/在磁盘中显示」是**另一套**机制：应用内直调
        // ShellExecute / SHOpenFolderAndSelectItems，只能靠注入钩子拦。它和
        // bit0（双击文件夹）互不相干，两者可以同时开。
        if mask & BIT_OPEN_FOLDER != 0 {
            let agent = format!("\"{exe}\" --agent");
            if write_named_value(HKEY_CURRENT_USER, RUN, AGENT_VALUE, &agent) {
                applied += 1;
            }
        }
        // Win+E 没有可写的注册表键（系统热键），唯一实现是常驻代理里的
        // 低级键盘钩子。这里只负责确保代理随开机启动并写入开关配置。
        if mask & BIT_WIN_E != 0 {
            let agent = format!("\"{exe}\" --agent");
            if write_named_value(HKEY_CURRENT_USER, RUN, AGENT_VALUE, &agent) {
                applied += 1;
            }
        }
        let mut list: Vec<String> = exts.iter()
            .map(|s| s.trim_start_matches('.').to_ascii_lowercase()).collect();
        if mask & BIT_ARCHIVE != 0 {
            for e in ARCHIVE_EXTS { list.push((*e).to_owned()); }
        }
        list.sort();
        list.dedup();
        // 「仅接管类型」不该因为没勾扩展名分组就什么都不做。
        if icon_scope == 1 && list.is_empty() {
            for e in ["zip", "7z", "rar", "txt", "md", "png", "jpg",
                     "jpeg", "mp4", "mp3", "pdf"] {
                list.push(e.to_owned());
            }
            list.sort();
            list.dedup();
        }
        let icon_for_ext = if icon_scope == 0 { None } else { Some(icon) };
        for e in &list {
            take_ext(e, exe, icon_for_ext);
        }
        // 只有真的要注册打开方式（有扩展名列表）时才登记 ZenFile 这个应用，
        // 让「打开方式」里出现「ZenFile」并列出这些类型。
        if !list.is_empty() {
            register_application(exe, &list);
        }
        if icon_scope == 2 {
            // 「补全无图标类型」只给系统未提供图标的孤立扩展名补一个
            // ZenFile 图标。三重约束：
            //   1. exe / lnk / 系统类型永不触碰（图标来自 PE 资源或系统）；
            //   2. 已有 DefaultIcon 的类型一律跳过，尊重原图标；
            //   3. 只写 .ext\DefaultIcon，绝不改写第三方 ProgID 的
            //      DefaultIcon —— 旧版正是这一步把全系统图标连根替换。
            let value = format!("\"{icon}\",0");
            for e in all_registered_exts(4000) {
                if is_protected_ext(&e) || has_default_icon(&e) { continue; }
                backup_and_set(HKEY_CURRENT_USER,
                    &format!(r"Software\Classes\.{e}\DefaultIcon"), &value);
            }
        }
        // 保存当前配置供 status() 读取。
        let state = format!("mask={mask}|icons={icon_scope}|exts={}", list.join(","));
        write_default(HKEY_CURRENT_USER, STATE, &state);
        notify_shell();
        Ok(applied)
    }
}

pub fn restore_all() -> Result<u32, String> {
    unsafe {
        // 顺序关键：先删掉 ZenFile 创建的子键，否则父键非空，
        // restore_backups 里的 RegDeleteKeyW 会失败并留下空壳。
        restore_created();
        // 命名值（.ext\OpenWithProgids 里的 ZenFile.File.<ext>）要单独清，
        // 在 restore_created 之后、BACKUP/STATE 被删之前读它的清单。
        delete_created_values();
        restore_backups();
        // Run 是系统键，绝不能整棵删除，只删我们写的那一个值。
        let agent_name = wide(AGENT_VALUE);
        delete_value(HKEY_CURRENT_USER, RUN, agent_name.as_ptr());
        delete_tree(HKEY_CURRENT_USER, BACKUP);
        delete_value(HKEY_CURRENT_USER, STATE, std::ptr::null());
        let sw = wide(STATE);
        RegDeleteKeyW(HKEY_CURRENT_USER, sw.as_ptr());
        notify_shell();
        Ok(0)
    }
}

/// 返回当前生效配置：`低 16 位 = mask`，`高 8 位 = icon_scope`，
/// `bit 31` 表示备份键存在（即当前处于接管状态）。
pub fn status() -> u32 {
    unsafe {
        let bytes = read_default(HKEY_CURRENT_USER, STATE).unwrap_or_default();
        if bytes.is_empty() { return 0; }
        let u: Vec<u16> = bytes.as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let raw = from_wide(&u);
        if raw.is_empty() { return 0; }
        let mut mask = 0u32;
        let mut icons = 0u32;
        for part in raw.split('|') {
            if let Some(v) = part.strip_prefix("mask=") {
                mask = v.parse().unwrap_or(0);
            } else if let Some(v) = part.strip_prefix("icons=") {
                icons = v.parse().unwrap_or(0);
            }
        }
        mask | (icons << 16) | 0x8000_0000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_entry_is_hkcu_and_reversible() {
        assert!(RUN.starts_with(r"Software\Microsoft\Windows\CurrentVersion\Run"));
        assert_eq!(AGENT_VALUE, "ZenFilePickAgent");
        assert_ne!(RUN, STATE, "must never record Run as a created key");
    }

    #[test]
    fn picker_verbs_are_quoted_and_reversible() {
        let exe = r"C:\Program Files\ZenFile\ZenFile.exe";
        let v = picker_verbs(exe);
        assert_eq!(v.len(), 3);
        assert!(v[0].1.contains("--pick"));
        assert!(v[1].1.contains("--pick-folder"));
        assert!(v[2].1.contains("%V"));
        assert!(v.iter().all(|(k, c)| k.contains("ZenFilePick")
            && c.starts_with('"') && c.contains(exe)));
        assert_eq!(v.iter().map(|(k, _)| *k).collect::<std::collections::HashSet<_>>().len(), 3);
    }

    #[test]
    fn folder_mode_round_trips_through_the_mask() {
        // 关闭：bit0 与模式位都要清掉。
        assert_eq!(with_folder_mode(0b1000_0000, 0), 0b1000_0000);
        assert_eq!(folder_mode(0), FOLDER_OPEN_OFF);
        // 三种模式各自编码后解回来一致。
        for mode in [FOLDER_OPEN_DEFAULT_VERB, FOLDER_OPEN_OPEN_VERB,
                     FOLDER_OPEN_AGENT_WATCH] {
            let m = with_folder_mode(0, mode);
            assert_ne!(m & BIT_FOLDER, 0, "bit0 必须打开");
            assert_eq!(folder_mode(m), mode, "mode {mode}");
        }
        // 三种模式在 bit8-9 上互不相同。
        let a = with_folder_mode(0, FOLDER_OPEN_DEFAULT_VERB) & FOLDER_MODE_MASK;
        let b = with_folder_mode(0, FOLDER_OPEN_OPEN_VERB) & FOLDER_MODE_MASK;
        let c = with_folder_mode(0, FOLDER_OPEN_AGENT_WATCH) & FOLDER_MODE_MASK;
        assert!(a != b && b != c && a != c);
    }

    #[test]
    fn legacy_bit0_without_mode_bits_means_default_verb() {
        // 老配置只有 bit0（没有模式位）时必须回退到路径一，不能变成关闭。
        assert_eq!(folder_mode(BIT_FOLDER), FOLDER_OPEN_DEFAULT_VERB);
    }

    #[test]
    fn switching_modes_preserves_unrelated_bits() {
        let base = BIT_THISPC | BIT_PICKER | BIT_WIN_E;
        let m = with_folder_mode(base, FOLDER_OPEN_OPEN_VERB);
        assert_ne!(m & BIT_THISPC, 0);
        assert_ne!(m & BIT_PICKER, 0);
        assert_ne!(m & BIT_WIN_E, 0);
        // 关掉文件夹接管后，其他位原样保留、bit0 清零。
        let off = with_folder_mode(m, FOLDER_OPEN_OFF);
        assert_eq!(off & BIT_FOLDER, 0);
        assert_ne!(off & BIT_THISPC, 0);
    }

    #[test]
    fn bits_are_distinct() {
        let all = [BIT_FOLDER, BIT_THISPC, BIT_LIBRARY, BIT_ARCHIVE,
                   BIT_PICKER, BIT_RECYCLE, BIT_WIN_E, BIT_OPEN_FOLDER];
        for i in 0..all.len() {
            for j in i + 1..all.len() { assert_eq!(all[i] & all[j], 0); }
        }
    }

    #[test]
    fn command_quotes_the_exe_and_argument() {
        assert_eq!(command(r"C:\Program Files\ZenFile\ZenFile.exe"),
                   r#""C:\Program Files\ZenFile\ZenFile.exe" --detached "%1""#);
    }

    #[test]
    fn friendly_type_name_uses_uppercase_ext_not_exe() {
        // 用户要求：显示「ZenFile 内置 xxx」，而不是 zenfile.exe。
        assert_eq!(friendly_type_name("txt"), "ZenFile 内置 TXT");
        assert_eq!(friendly_type_name("pptx"), "ZenFile 内置 PPTX");
        assert!(!friendly_type_name("zip").to_ascii_lowercase().contains("zenfile.exe"));
    }

    #[test]
    fn backup_name_is_reversible() {
        let s = r"Software\Classes\.zip\DefaultIcon";
        assert_eq!(backup_name(s).replace('|', "\\"), s);
    }

    #[test]
    fn executable_and_system_types_are_never_taken_over() {
        // 用户明确点名 exe：自带 PE 图标的程序绝不能被替换成 ZenFile 图标。
        for e in ["exe", "EXE", "Exe", "dll", "lnk", "LNK", "url", "ico",
                  "msi", "scr", "cpl", "bat", "cmd", "ps1", "sys", "drv",
                  "appx", "msix", "jar", "reg", "hta", "library-ms"] {
            assert!(is_protected_ext(e), "{e} must be protected");
        }
        // 普通文档类型不在保护名单里（是否接管由 has_default_icon 决定）。
        for e in ["txt", "md", "png", "jpg", "pdf", "zip", "rs", "mp4",
                  "myextension", "7z"] {
            assert!(!is_protected_ext(e), "{e} must not be blacklisted");
        }
        // 名单不能有重复，且全部为小写（is_protected_ext 会转小写比较）。
        let mut sorted = PROTECTED_EXTS.to_vec();
        sorted.sort_unstable();
        let mut dedup = sorted.clone();
        dedup.dedup();
        assert_eq!(sorted, dedup, "PROTECTED_EXTS contains duplicates");
        assert!(PROTECTED_EXTS.iter().all(|e| *e == e.to_ascii_lowercase()));
    }
}

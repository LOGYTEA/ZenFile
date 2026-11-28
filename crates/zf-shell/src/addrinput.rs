//! 地址栏输入解析 —— 与资源管理器同一套规则。
//!
//! 支持的形式：
//!   * 普通绝对 / 相对路径，可带引号
//!   * `%VAR%` 环境变量（**大小写不敏感**，一条里可混排多个）
//!   * 盘符简写 `C:` → `C:\`
//!   * UNC 网络路径 `\\server\share`
//!   * `shell:Desktop` 等已知文件夹别名
//!   * `shell:::{GUID}` / `::{GUID}`（CLSID，如「此电脑」）
//!
//! 全部逻辑都是纯函数，便于单测；真正的 shell 解析放在 `resolve_known`，
//! 只在 Windows 下走注册表 / KnownFolder API。

use std::path::{Component, Path, PathBuf};

/// `shell:` 别名 → 目标。`Known` 表示交给系统 KnownFolder 解析。
#[derive(Debug, PartialEq)]
pub enum ShellAlias {
    Known(&'static str),
    /// 自家虚拟页（此电脑 / 网络 / 设置 / 回收站）。
    Virtual(PathBuf),
    /// 直通 CLSID（`::{GUID}`）。
    Clsid(String),
}

/// `shell:` 后的名字（大小写不敏感）映射到别名。
/// 名字带 `::` 前缀时按 CLSID 处理，例如 `shell:::{20D04FE0-…}`。
pub fn shell_alias(name: &str) -> Option<ShellAlias> {
    let t = name.trim();
    if t.is_empty() { return None; }
    if t.starts_with("::") {
        return Some(ShellAlias::Clsid(t.to_owned()));
    }
    let key = t.to_ascii_lowercase();
    let known = match key.as_str() {
        "desktop" => "Desktop",
        "downloads" => "Downloads",
        "documents" | "mydocuments" => "Documents",
        "pictures" | "mypictures" => "Pictures",
        "music" | "mymusic" => "Music",
        "videos" | "myvideos" => "Videos",
        "profile" | "userprofile" => "Profile",
        "startup" => "Startup",
        "commonstartup" => "CommonStartup",
        "programs" => "Programs",
        "fonts" => "Fonts",
        "appdata" | "roamingappdata" => "RoamingAppData",
        "localappdata" => "LocalAppData",
        "sendto" => "SendTo",
        "savedgames" => "SavedGames",
        "recyclebinfolder" | "recyclebin" => "RecycleBinFolder",
        "computerfolder" | "thispc" => "ComputerFolder",
        "networkfolder" | "network" => "NetworkFolder",
        "appsfolder" => "AppsFolder",
        _ => return None,
    };
    Some(ShellAlias::Known(known))
}

/// 展开 `%VAR%`，大小写不敏感。未知变量保持原样。
pub fn expand_env_ci(input: &str, vars: &[(String, String)]) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(close) = input[i + 1..].find('%') {
                let name = &input[i + 1..i + 1 + close];
                if !name.is_empty() {
                    if let Some((_, v)) = vars.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(name)) {
                        out.push_str(v);
                        i += close + 2;
                        continue;
                    }
                }
            }
        }
        // 按 UTF-8 边界推进，避免把多字节字符切坏。
        let ch = input[i..].chars().next().unwrap_or('%');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 路径规范化：消掉 `.` 与 `..`，不做文件系统访问。
pub fn normalize(p: &Path) -> PathBuf {
    let mut norm = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => { norm.pop(); }
            Component::CurDir => {}
            other => norm.push(other.as_os_str()),
        }
    }
    norm
}

/// 盘符简写：`C:` → `C:\`，`c:` → `c:\`。
pub fn drive_shorthand(input: &str) -> Option<PathBuf> {
    let b = input.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Some(PathBuf::from(format!("{}:\\", b[0] as char)));
    }
    None
}

/// 把地址栏输入解析成「要跳转的路径」。返回值 None 表示无法解析。
/// `resolve_known` 负责把 KnownFolder 名换成真实路径（Windows API）。
pub fn parse_input(
    raw: &str,
    cur: &Path,
    vars: &[(String, String)],
    resolve_known: &dyn Fn(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let t = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if t.is_empty() { return None; }

    // shell: 别名优先（大小写不敏感）
    if t.len() >= 6 && t[..6].eq_ignore_ascii_case("shell:") {
        let alias = &t[6..];
        if crate::cloud::path::cloud_namespace_candidate(Path::new(alias)) {
            let path = PathBuf::from(alias);
            return zenfile_core::model::is_cloud(&path).then_some(path);
        }
        match shell_alias(alias)? {
            ShellAlias::Known(name) => return resolve_known(name),
            ShellAlias::Virtual(p) => return Some(p),
            ShellAlias::Clsid(c) => return resolve_clsid(&c),
        }
    }
    // 云盘命名空间必须在通用 CLSID/Shell 解析前拦截；畸形云路径直接拒绝。
    if crate::cloud::path::cloud_namespace_candidate(Path::new(t)) {
        let path = PathBuf::from(t);
        return zenfile_core::model::is_cloud(&path).then_some(path);
    }
    // 裸 CLSID（`::{GUID}`）与 `shell:::{GUID}` 等价。
    if t.starts_with("::{") {
        return resolve_clsid(t);
    }

    // 盘符简写
    if let Some(p) = drive_shorthand(t) { return Some(p); }

    let expanded = expand_env_ci(t, vars);
    let expanded_path = PathBuf::from(&expanded);
    // Environment expansion can introduce the reserved namespace. Recheck
    // before joining/normalizing so malformed variants never become local IO.
    if crate::cloud::path::cloud_namespace_candidate(&expanded_path) {
        return zenfile_core::model::is_cloud(&expanded_path)
            .then_some(expanded_path);
    }
    let raw_path = expanded_path;
    let joined = if raw_path.is_absolute() || zenfile_core::model::is_virtual(cur) { raw_path }
                 else { cur.join(&raw_path) };
    let norm = normalize(&joined);
    if crate::cloud::path::cloud_namespace_candidate(&norm) {
        return zenfile_core::model::is_cloud(&norm).then_some(norm);
    }
    if norm.as_os_str().is_empty() { return None; }
    Some(norm)
}

/// 把 `::{GUID}` 交给 shell 解析。非 Windows 恒为 None。
/// 少数系统文件夹没有文件系统路径（此电脑 / 网络 / 回收站），
/// 映射到 ZenFile 自己的虚拟页，行为与资源管理器一致。
fn resolve_clsid(clsid: &str) -> Option<PathBuf> {
    let up = clsid.to_ascii_uppercase();
    let virtual_map: &[(&str, &str)] = &[
        ("20D04FE0-3AEA-1069-A2D8-08002B30309D", "::{ZENFILE-THIS-PC}"),
        ("F02C1A0D-BE21-4350-88B0-7367FC96EF3C", "::{ZENFILE-NETWORK}"),
        ("645FF040-5081-101B-9F08-00AA002F954E", "::{ZENFILE-RECYCLE}"),
    ];
    for (guid, virt) in virtual_map {
        if up.contains(guid) { return Some(PathBuf::from(virt)); }
    }
    #[cfg(windows)]
    { win::resolve_clsid(clsid) }
    #[cfg(not(windows))]
    { let _ = clsid; None }
}

/// KnownFolder 名 → 真实路径。Windows 用 SHGetKnownFolderPath。
pub fn resolve_known(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    { win::known_folder(name) }
    #[cfg(not(windows))]
    { let _ = name; None }
}

/// 读取进程环境变量，供大小写不敏感匹配。
pub fn env_vars() -> Vec<(String, String)> {
    std::env::vars().collect()
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::path::PathBuf;
    use windows_sys::Win32::UI::Shell::{
        SHGetKnownFolderPath, FOLDERID_AppsFolder, FOLDERID_CommonStartup,
        FOLDERID_ComputerFolder, FOLDERID_Desktop, FOLDERID_Documents,
        FOLDERID_Downloads, FOLDERID_Fonts, FOLDERID_LocalAppData, FOLDERID_Music,
        FOLDERID_NetworkFolder, FOLDERID_Pictures, FOLDERID_Profile,
        FOLDERID_Programs, FOLDERID_RecycleBinFolder, FOLDERID_RoamingAppData,
        FOLDERID_SavedGames, FOLDERID_SendTo, FOLDERID_Startup, FOLDERID_Videos,
    };

    fn folder(rfid: &windows_sys::core::GUID) -> Option<PathBuf> {
        let mut raw: *mut u16 = std::ptr::null_mut();
        let hr = unsafe {
            SHGetKnownFolderPath(rfid, 0, std::ptr::null_mut(), &mut raw)
        };
        if hr != 0 || raw.is_null() { return None; }
        let mut len = 0usize;
        unsafe {
            while *raw.add(len) != 0 { len += 1; }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(raw, len));
            windows_sys::Win32::System::Com::CoTaskMemFree(raw as *const c_void);
            if s.is_empty() { None } else { Some(PathBuf::from(s)) }
        }
    }

    pub fn known_folder(name: &str) -> Option<PathBuf> {
        let g = match name {
            "Desktop" => &FOLDERID_Desktop,
            "Downloads" => &FOLDERID_Downloads,
            "Documents" => &FOLDERID_Documents,
            "Pictures" => &FOLDERID_Pictures,
            "Music" => &FOLDERID_Music,
            "Videos" => &FOLDERID_Videos,
            "Profile" => &FOLDERID_Profile,
            "Startup" => &FOLDERID_Startup,
            "CommonStartup" => &FOLDERID_CommonStartup,
            "Programs" => &FOLDERID_Programs,
            "Fonts" => &FOLDERID_Fonts,
            "RoamingAppData" => &FOLDERID_RoamingAppData,
            "LocalAppData" => &FOLDERID_LocalAppData,
            "SendTo" => &FOLDERID_SendTo,
            "SavedGames" => &FOLDERID_SavedGames,
            "RecycleBinFolder" => &FOLDERID_RecycleBinFolder,
            "ComputerFolder" => &FOLDERID_ComputerFolder,
            "NetworkFolder" => &FOLDERID_NetworkFolder,
            "AppsFolder" => &FOLDERID_AppsFolder,
            _ => return None,
        };
        folder(g)
    }

    /// `::{GUID}` 通过 IShellFolder 解析成文件系统路径；解析不出就放弃
    /// （不虚构路径，交给调用方保持编辑态）。
    pub fn resolve_clsid(clsid: &str) -> Option<PathBuf> {
        use windows_sys::Win32::UI::Shell::{
            ILFree, SHParseDisplayName, SHGetPathFromIDListW,
        };
        let w: Vec<u16> = clsid.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mut pidl = std::ptr::null_mut();
            let hr = SHParseDisplayName(w.as_ptr(), std::ptr::null_mut(), &mut pidl, 0,
                                        std::ptr::null_mut());
            if hr != 0 || pidl.is_null() { return None; }
            let mut buf = [0u16; 1024];
            let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
            ILFree(pidl);
            if ok == 0 { return None; }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
            if len == 0 { return None; }
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
        }
    }
}

/// 输入联想候选。
pub struct Suggest {
    pub text: String,
    pub path: PathBuf,
    pub kind: SuggestKind,
}

#[derive(Clone, Copy, PartialEq)]
pub enum SuggestKind {
    /// `shell:` 已知文件夹
    Shell,
    /// 环境变量
    Env,
    /// 目录
    Dir,
}

const SHELL_NAMES: &[&str] = &[
    "shell:Desktop", "shell:Downloads", "shell:Documents", "shell:Pictures",
    "shell:Music", "shell:Videos", "shell:Profile", "shell:Startup",
    "shell:Programs", "shell:Fonts", "shell:AppData", "shell:LocalAppData",
    "shell:SendTo", "shell:SavedGames", "shell:RecycleBinFolder",
    "shell:ComputerFolder", "shell:NetworkFolder", "shell:AppsFolder",
];

/// Resolve the directory that completion would enumerate. Cloud paths return
/// `None` before `read_dir`; local relative/absolute behavior is unchanged.
pub fn completion_dir(expanded: &str, cur: &Path) -> Option<PathBuf> {
    let typed = PathBuf::from(expanded);
    if crate::cloud::path::cloud_namespace_candidate(&typed) { return None; }
    let (parent, prefix) = if expanded.ends_with('\\') || expanded.ends_with('/') {
        (typed.clone(), String::new())
    } else {
        (typed.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
         typed.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    };
    if parent.as_os_str().is_empty() && prefix.is_empty() { return None; }
    let dir = if parent.as_os_str().is_empty() { cur.to_path_buf() }
              else if parent.is_absolute() || zenfile_core::model::is_virtual(cur) { parent }
              else { cur.join(parent) };
    (!crate::cloud::path::cloud_namespace_candidate(&dir)
        && !zenfile_core::model::is_cloud(&dir)).then_some(dir)
}

/// 根据当前输入给出联想列表。最多 8 条。
pub fn suggest(
    raw: &str,
    cur: &Path,
    vars: &[(String, String)],
    resolve_known: &dyn Fn(&str) -> Option<PathBuf>,
) -> Vec<Suggest> {
    let t = raw.trim();
    if t.is_empty() { return Vec::new(); }
    let lower = t.to_ascii_lowercase();
    let mut out: Vec<Suggest> = Vec::new();

    // 1) shell: 前缀 → 列出匹配的已知文件夹
    if "shell:".starts_with(&lower) || lower.starts_with("shell:") {
        for name in SHELL_NAMES {
            if !name.to_ascii_lowercase().starts_with(&lower) { continue; }
            let alias = name[6..].to_owned();
            let path = match shell_alias(&alias) {
                Some(ShellAlias::Known(k)) => resolve_known(k),
                Some(ShellAlias::Virtual(p)) => Some(p),
                _ => None,
            };
            if let Some(p) = path {
                out.push(Suggest { text: (*name).to_owned(), path: p, kind: SuggestKind::Shell });
            }
            if out.len() >= 8 { return out; }
        }
        return out;
    }

    // 2) % 开头的环境变量
    if t.starts_with('%') {
        let prefix = t.trim_start_matches('%').to_ascii_lowercase();
        for (k, _) in vars {
            if !k.to_ascii_lowercase().starts_with(&prefix) { continue; }
            let text = format!("%{k}%");
            let expanded = expand_env_ci(&text, vars);
            let p = PathBuf::from(expanded);
            if !crate::cloud::path::cloud_namespace_candidate(&p)
                && !zenfile_core::model::is_cloud(&p) && p.is_dir()
            {
                out.push(Suggest { text, path: p, kind: SuggestKind::Env });
            }
            if out.len() >= 8 { return out; }
        }
        return out;
    }

    // 3) 目录补全：把输入拆成「父目录 + 已输入的名字前缀」。
    //    纯盘符（`D:`）或没有任何分隔符的输入不做目录补全——否则会把
    //    「D:」当成桌面下的名字前缀，拼出根本不存在的路径。
    if drive_shorthand(t).is_some() { return out; }
    let expanded = expand_env_ci(t, vars);
    let typed = PathBuf::from(&expanded);
    let (parent, prefix) = if t.ends_with('\\') || t.ends_with('/') {
        (typed.clone(), String::new())
    } else {
        (typed.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
         typed.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    };
    // 没有父目录、也没有文件名（如 `D:`）时没有可补全的对象。
    if parent.as_os_str().is_empty() && prefix.is_empty() { return out; }
    let Some(dir) = completion_dir(&expanded, cur) else { return out; };
    let Ok(rd) = std::fs::read_dir(&dir) else { return out; };
    let mut names: Vec<String> = rd.flatten()
        .filter(|e| e.metadata().map(|m| m.is_dir()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase()))
        .collect();
    names.sort_by_key(|n| n.to_ascii_lowercase());
    for n in names.into_iter().take(8) {
        let text = if t.ends_with('\\') || t.ends_with('/') {
            format!("{t}{n}")
        } else if prefix.is_empty() {
            format!("{}{}", dir.to_string_lossy(), n)
        } else {
            let base = &t[..t.len() - prefix.len()];
            format!("{base}{n}")
        };
        out.push(Suggest { text, path: dir.join(&n), kind: SuggestKind::Dir });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vec<(String, String)> {
        vec![
            ("USERPROFILE".into(), r"C:\Users\Bob".into()),
            ("TEMP".into(), r"C:\Temp".into()),
        ]
    }

    fn no_known(_: &str) -> Option<PathBuf> { None }

    #[test]
    fn env_is_case_insensitive_and_multi() {
        let got = expand_env_ci(r"%userprofile%\Desktop\%temp%", &vars());
        assert_eq!(got, r"C:\Users\Bob\Desktop\C:\Temp");
    }

    #[test]
    fn unknown_env_is_kept_verbatim() {
        assert_eq!(expand_env_ci(r"%NOPE%\x", &vars()), r"%NOPE%\x");
    }

    #[test]
    fn drive_shorthand_completes_root() {
        assert_eq!(drive_shorthand("C:"), Some(PathBuf::from(r"C:\")));
        assert_eq!(drive_shorthand("d:"), Some(PathBuf::from("d:\\")));
        assert_eq!(drive_shorthand("C:\\x"), None);
        assert_eq!(drive_shorthand("CD:"), None);
    }

    #[test]
    fn shell_alias_maps_case_insensitively() {
        assert_eq!(shell_alias("Desktop"), Some(ShellAlias::Known("Desktop")));
        assert_eq!(shell_alias("downloads"), Some(ShellAlias::Known("Downloads")));
        assert_eq!(shell_alias("thispc"), Some(ShellAlias::Known("ComputerFolder")));
        assert!(shell_alias("nonsense").is_none());
        match shell_alias("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}") {
            Some(ShellAlias::Clsid(s)) => assert!(s.starts_with("::")),
            _ => panic!("clsid form must be recognised"),
        }
    }

    #[test]
    fn parse_env_relative_and_normalized() {
        let cur = Path::new(r"C:\Users\Bob");
        let got = parse_input(r"%USERPROFILE%\..\..\Windows", cur, &vars(), &no_known);
        assert_eq!(got, Some(PathBuf::from(r"C:\Windows")));
    }

    #[test]
    fn parse_shell_alias_uses_resolver() {
        let cur = Path::new(r"C:\");
        let f = |k: &str| if k == "Desktop" { Some(PathBuf::from(r"D:\Desk")) } else { None };
        let got = parse_input("shell:desktop", cur, &vars(), &f);
        assert_eq!(got, Some(PathBuf::from(r"D:\Desk")));
    }

    #[test]
    fn parse_drive_shorthand_wins_over_relative() {
        let cur = Path::new(r"C:\Users");
        let got = parse_input("E:", cur, &vars(), &no_known);
        assert_eq!(got, Some(PathBuf::from("E:\\")));
    }

    #[test]
    fn parse_quoted_path_strips_quotes() {
        let cur = Path::new(r"C:\");
        let got = parse_input("\"C:\\Windows\"", cur, &vars(), &no_known);
        assert_eq!(got, Some(PathBuf::from(r"C:\Windows")));
    }

    #[test]
    fn suggest_skips_bare_drive() {
        let cur = Path::new(r"C:\Users");
        assert!(suggest("D:", cur, &vars(), &no_known).is_empty());
    }

    #[test]
    fn clsid_maps_to_virtual_pages() {
        let cur = Path::new(r"C:\");
        let got = parse_input("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", cur,
                              &vars(), &no_known);
        assert_eq!(got, Some(PathBuf::from("::{ZENFILE-THIS-PC}")));
        let got = parse_input("shell:::{645FF040-5081-101B-9F08-00AA002F954E}", cur,
                              &vars(), &no_known);
        assert_eq!(got, Some(PathBuf::from("::{ZENFILE-RECYCLE}")));
    }

    #[test]
    fn suggest_shell_prefix_lists_aliases() {
        let cur = Path::new(r"C:\");
        let f = |_: &str| Some(PathBuf::from(r"C:\X"));
        let got = suggest("shell:desk", cur, &vars(), &f);
        assert!(got.iter().any(|s| s.text == "shell:Desktop"));
        assert!(got.iter().all(|s| s.kind == SuggestKind::Shell));
    }

    #[test]
    fn suggest_env_lists_matching_variables() {
        let dir = std::env::temp_dir();
        let vars = vec![("ZFSUGTEST".to_string(), dir.to_string_lossy().into_owned())];
        let cur = Path::new(r"C:\");
        let got = suggest("%zfsug", cur, &vars, &no_known);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "%ZFSUGTEST%");
        assert!(got[0].kind == SuggestKind::Env);
    }

    #[test]
    fn cloud_shell_namespace_is_intercepted_before_clsid_resolution() {
        let cur = Path::new(r"C:\");
        assert_eq!(
            parse_input("shell:::{ZENFILE-CLOUD}", cur, &vars(), &no_known),
            Some(PathBuf::from("::{ZENFILE-CLOUD}"))
        );
        assert_eq!(
            parse_input("shell:::{ZENFILE-CLOUD}:../bad", cur, &vars(), &no_known),
            None
        );
    }

    #[test]
    fn parse_env_expanded_cloud_paths_are_rechecked_before_local_join() {
        let cur = Path::new(r"C:\Users\Bob");
        let vars = vec![
            ("ZF_CLOUD_ROOT".into(), "::{ZENFILE-CLOUD}".into()),
            ("ZF_CLOUD_DOCS".into(), "::{ZENFILE-CLOUD}:mock/docs".into()),
            ("ZF_CLOUD_CASE".into(), "::{zenfile-cloud}:mock/docs".into()),
            ("ZF_CLOUD_SLASH".into(), "::{ZENFILE-CLOUD}/mock/docs".into()),
            ("ZF_CLOUD_BACKSLASH".into(), r"::{ZENFILE-CLOUD}\mock\docs".into()),
            ("ZF_CLOUD_BAD_SEPARATOR".into(), "::{ZENFILE-CLOUD}-mock".into()),
        ];

        assert_eq!(
            parse_input("%ZF_CLOUD_ROOT%", cur, &vars, &no_known),
            Some(PathBuf::from("::{ZENFILE-CLOUD}"))
        );
        assert_eq!(
            parse_input("%ZF_CLOUD_DOCS%", cur, &vars, &no_known),
            Some(PathBuf::from("::{ZENFILE-CLOUD}:mock/docs"))
        );
        for name in [
            "ZF_CLOUD_CASE",
            "ZF_CLOUD_SLASH",
            "ZF_CLOUD_BACKSLASH",
            "ZF_CLOUD_BAD_SEPARATOR",
        ] {
            assert_eq!(
                parse_input(&format!("%{name}%"), cur, &vars, &no_known),
                None,
                "{name}"
            );
        }
    }

    #[test]
    fn cloud_suggest_has_no_directory_enumeration_target() {
        let cloud = Path::new("::{ZENFILE-CLOUD}:mock/docs");
        assert!(completion_dir("child", cloud).is_none());
        assert!(completion_dir("::{ZENFILE-CLOUD}:mock/docs", cloud).is_none());
        assert!(completion_dir("::{ZENFILE-CLOUD}:../bad", cloud).is_none());
        assert!(suggest("child", cloud, &vars(), &no_known).is_empty());
        assert_eq!(parse_input("::{ZENFILE-CLOUD}:../bad", cloud, &vars(), &no_known), None);
    }

    #[test]
    fn local_suggest_keeps_relative_and_absolute_completion_targets() {
        let cur = Path::new(r"C:\Users\Bob");
        assert_eq!(
            completion_dir(r"..\Documents", cur),
            Some(PathBuf::from(r"C:\Users\Bob\.."))
        );
        assert_eq!(
            completion_dir(r"D:\Data", cur),
            Some(PathBuf::from(r"D:\"))
        );
    }
}

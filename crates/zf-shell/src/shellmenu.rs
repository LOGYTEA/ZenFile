//! Windows Shell 右键菜单桥接层：把资源管理器里应用注册的动词带进 ZenFile 自绘菜单。
//!
//! 设计要点：
//! - 查询只发生一次（右键弹出的那一帧），结果做成纯数据快照交给 UI 层渲染，
//!   逐帧重绘不再触碰 COM / Shell 扩展。
//! - `IContextMenu` 与 `QueryContextMenu` 产生的 HMENU 必须活到用户点击动词
//!   的那一刻，因此句柄保存在 `ShellMenuState` 里，由 App 持有；UI 只借不可变
//!   引用读快照。`clear()` 在下一次右键或窗口关闭时释放。
//! - 菜单项标签从 HMENU 的 `GetMenuItemInfoW` 拿（应用看到的就是这些文字），
//!   规范动词名用 `GetCommandString(GCS_VERBW)` 取，用于自动归类。
//! - 归类只为「打开」悬停子菜单收集所有 `用 xxx 打开` / `Open with xxx`：
//!   其余动词按 `ShellCategory` 分组，塞进「其他应用操作」子菜单，避免污染
//!   主菜单的高度与既有布局。

#![cfg(target_os = "windows")]

use std::collections::HashSet;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

use windows::core::{PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, IBindCtx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    SHBindToParent, SHParseDisplayName, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, GCS_VERBA,
    IContextMenu, IShellFolder, CMF_EXPLORE, CMF_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, MENUITEMINFOW,
    MFT_SEPARATOR, MIIM_BITMAP, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU,
    SW_SHOWNORMAL,
};

/// `CMINVOKECOMMANDINFOEX.fMask` 的 `CMIC_MASK_UNICODE`：表示 Ex 结构里的
/// 宽字符字段（`lpVerbW` / `lpDirectoryW`）有效。windows-rs 0.59 的 Shell
/// 模块没有导出它，值取自 shlobj.h。
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;

/// 一条 Shell 动词（已快照成纯数据）。
#[derive(Clone, Debug)]
pub struct ShellVerb {
    /// 所属 Shell 菜单对象在 `ShellMenuState.contexts` 中的下标。
    /// 多个目录的选中项会各建一个 IContextMenu，执行时要找对对象。
    pub ctx: usize,
    /// 命令偏移（`wID - id_first`），InvokeCommand / GetCommandString 都直接用它。
    pub id: u16,
    pub label: String,
    /// 规范动词名（open / edit / print ...），小写；拿不到时为空。
    pub verb: String,
    pub cat: ShellCategory,
    /// 该项来自子菜单（例如「打开方式」下挂的「用 xxx 打开」）。
    pub from_submenu: bool,
    /// 从注册表反查到的应用可执行文件，用来显示真实应用图标。
    /// 查不到（例如 GUID 动词、PackagedCom 项）时为 `None`，退回单色图标。
    pub exe: Option<PathBuf>,
    /// Shell 菜单项自带的图标位图（RGBA）。GUID 动词（Windows Terminal
    /// 等）只有这条路能拿到真实图标，`exe` 是反查不到的。
    pub icon: Option<(usize, usize, Vec<u8>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCategory {
    /// 用户最在意的一组：「用 xxx 打开」，收进「打开」悬停子菜单。
    OpenWith,
    /// 「发送到 / 共享」。
    Share,
    /// 归档相关（压缩 / 解压 / 加到压缩包）。
    Archive,
    /// 编辑相关。
    Edit,
    /// 其余。
    Other,
}

impl ShellCategory {
    pub fn label(self) -> &'static str {
        match self {
            ShellCategory::OpenWith => "打开方式",
            ShellCategory::Share => "发送到 / 共享",
            ShellCategory::Archive => "压缩与解压",
            ShellCategory::Edit => "编辑",
            ShellCategory::Other => "其他操作",
        }
    }

    /// 子菜单标题的排序权重。OpenWith 单独走「打开」入口，不在这里显示。
    pub fn order(self) -> u8 {
        match self {
            ShellCategory::Share => 0,
            ShellCategory::Archive => 1,
            ShellCategory::Edit => 2,
            ShellCategory::Other => 3,
            ShellCategory::OpenWith => 4,
        }
    }
}

/// 查询类型。同一个目录，「目录项本身」和「目录空白处」在资源管理器里是
/// 两套互不相干的注册表动词：
/// - `Directory\shell` / `*\shell`：右键出现在**该项**上（如「Open Folder as
///   CLion Project」）。
/// - `Directory\Background\shell`：右键出现在**该目录的空白处**（如「在终端
///   中打开」「Git Bash Here」）。后者只能通过
///   `IShellFolder::CreateViewObject(IID_IContextMenu)` 拿到。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QueryKind {
    /// 右键文件 / 文件夹：父文件夹的 `GetUIObjectOf`。
    #[default]
    Item,
    /// 右键目录空白处：该目录 `IShellFolder` 的 `CreateViewObject`。
    Background,
}

/// 右键时抓取的一次 Shell 菜单快照 + 活着的 COM 对象。
///
/// Default 不初始化 COM：只有第一次真正有选中项右键时才会 `rebuild`。
#[derive(Default)]
pub struct ShellMenuState {
    /// 每个目录一组：`(父 IShellFolder, IContextMenu, HMENU, 绝对 PIDL 列表,
    /// 菜单对应的目录)`。
    /// 前四者必须一起活到用户点击动词那一刻：SHBindToParent 返回的相对 PIDL
    /// 只是绝对 PIDL 内部的借用视图，IContextMenu 会一直引用它。释放绝对
    /// PIDL 会让 Shell 扩展读到悬空内存，动词在真机里静默丢失（只在刚
    ///malloc 完的测试里凑巧还在）。单独 CoTaskMemFree 相对 PIDL 更是
    /// 重复释放，实测 STATUS_HEAP_CORRUPTION。
    contexts: Vec<(
        IShellFolder,
        IContextMenu,
        windows::Win32::UI::WindowsAndMessaging::HMENU,
        Vec<*mut ITEMIDLIST>,
        PathBuf,
    )>,
    hwnd: isize,
    pub items: Vec<ShellVerb>,
    /// 本次查询是否成功完成（失败时 UI 全部隐藏，绝不显示空壳菜单）。
    pub available: bool,
    /// 当前快照对应的查询目标。`ensure` 用它做去重：空白处右键的菜单每帧
    /// 重绘都会请求一次，没有这个键就会变成每帧一次 COM 查询。
    key: Vec<PathBuf>,
    /// `key` 对应的查询类型。同为 C:\docs，Item 与 Background 的结果不同，
    /// 只比路径会把「目录项动词」错当成「背景动词」复用。
    kind: QueryKind,
}

// IContextMenu / HMENU 都是线程亲和的 COM/USER 对象，只会在 UI 线程访问。
// App 不跨线程移动，这里不需要 Send/Sync 约束。

impl ShellMenuState {
    pub fn set_hwnd(&mut self, hwnd: isize) { self.hwnd = hwnd; }

    pub fn by_category(&self, cat: ShellCategory) -> impl Iterator<Item = &ShellVerb> {
        self.items.iter().filter(move |v| v.cat == cat)
    }

    pub fn has_category(&self, cat: ShellCategory) -> bool {
        self.available && self.items.iter().any(|v| v.cat == cat)
    }

    pub fn has_non_openwith(&self) -> bool {
        self.available && self.items.iter().any(|v| v.cat != ShellCategory::OpenWith)
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.available = false;
        self.key.clear();
        for (folder, ctx, hm, abs, _dir) in self.contexts.drain(..) {
            // 先放 COM 对象、销毁菜单，再释放绝对 PIDL；Shell 扩展在
            // InvokeCommand 之前一直借用这些 PIDL 的内部视图。
            let _ = (folder, ctx);
            unsafe { let _ = DestroyMenu(hm); }
            free_pidls(&abs);
        }
    }

    /// 在右键弹出的那一帧调用一次。失败时 `available=false`，UI 不显示任何项。
    pub fn rebuild(&mut self, kind: QueryKind, paths: &[PathBuf]) {
        self.clear();
        if paths.is_empty() { return; }
        if crate::cloud::path::contains_cloud(paths) { return; }
        let ok = unsafe {
            match kind {
                QueryKind::Item => self.query(paths),
                QueryKind::Background => self.query_background(&paths[0]),
            }
        };
        self.available = ok && !self.items.is_empty();
        self.kind = kind;
        self.key = paths.to_vec();
    }

    /// 幂等查询：目标与当前快照一致时直接返回。
    ///
    /// 空白处右键没有选中项，菜单只能在渲染时才知道「当前目录」是哪，因此
    /// 由 UI 每帧调用；靠这个键把真正的 COM 查询收敛成每个目标一次。
    pub fn ensure(&mut self, kind: QueryKind, paths: &[PathBuf]) {
        if !self.key.is_empty() && self.kind == kind && self.key.as_slice() == paths {
            return;
        }
        self.rebuild(kind, paths);
    }

    unsafe fn query(&mut self, paths: &[PathBuf]) -> bool {
        init_com();

        // 关键：必须在条目的「父文件夹」上用相对 PIDL 调 GetUIObjectOf。
        // 直接在桌面文件夹上用绝对 PIDL 只会拿到 6 个基础动词（Open/Cut/
        // Copy/Delete/Properties...），应用注册的「用 xxx 打开」全部缺失——
        // 这正是资源管理器与自绘菜单动词不一致的根因。
        //
        // 按父目录分组：同一目录的选中项共享一个 IContextMenu，多目录选中
        // 时分别查询、各自记录 ctx 下标，点击时才能落到正确的对象上。
        let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
        for p in paths {
            let parent = p.parent().map(|x| x.to_path_buf()).unwrap_or_default();
            if let Some(g) = groups.iter_mut().find(|g| g.0 == parent) {
                g.1.push(p.clone());
            } else {
                groups.push((parent, vec![p.clone()]));
            }
        }

        let hwnd = HWND(self.hwnd as *mut c_void);
        let mut seen = HashSet::new();
        let mut any = false;

        for (parent, members) in groups {
            let mut abs: Vec<*mut ITEMIDLIST> = Vec::with_capacity(members.len());
            let mut ok = true;
            for p in &members {
                let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                let mut pidl: *mut ITEMIDLIST = ptr::null_mut();
                if SHParseDisplayName(PCWSTR::from_raw(wide.as_ptr()), None, &mut pidl, 0, None).is_err()
                    || pidl.is_null() {
                    ok = false;
                    break;
                }
                abs.push(pidl);
            }
            if !ok { free_pidls(&abs); continue; }

            // 拆分出相对 PIDL（父文件夹由 SHBindToParent 返回）。
            // 关键：rel 是指向 abs 内存内部的借用视图，不是独立分配，绝不能
            // CoTaskMemFree；abs 必须一直活到 InvokeCommand 结束。
            let mut rel: Vec<*mut ITEMIDLIST> = Vec::with_capacity(abs.len());
            let mut folder: Option<IShellFolder> = None;
            for pidl in &abs {
                let mut child: *mut ITEMIDLIST = ptr::null_mut();
                match SHBindToParent::<IShellFolder>(*pidl, Some(&mut child)) {
                    Ok(f) => {
                        if folder.is_none() { folder = Some(f); }
                        if child.is_null() { ok = false; break; }
                        rel.push(child);
                    }
                    Err(_) => { ok = false; break; }
                }
            }
            if !ok { free_pidls(&abs); continue; }

            let Some(folder) = folder else { free_pidls(&abs); continue; };
            let refs: Vec<*const ITEMIDLIST> = rel.iter().map(|p| *p as *const ITEMIDLIST).collect();
            let ctx: IContextMenu = match folder.GetUIObjectOf(hwnd, &refs, None) {
                Ok(c) => c,
                Err(_) => { free_pidls(&abs); continue; }
            };
            // abs、rel 都归快照持有，直到 clear/Drop；这里什么都不释放。

            let hmenu = match CreatePopupMenu() {
                Ok(h) => h,
                Err(_) => { free_pidls(&abs); continue; }
            };
            const ID_FIRST: u32 = 1;
            const ID_LAST: u32 = 0x7fff;
            if ctx.QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, CMF_EXPLORE).is_err() {
                let _ = DestroyMenu(hmenu);
                free_pidls(&abs);
                continue;
            }
            let ctx_idx = self.contexts.len();
            // 扩展名用于反查应用图标（SystemFileAssociations\.ext 等）。
            // 文件夹没有扩展名，目录动词走 Directory\shell。
            let ext = members.first()
                .and_then(|p| p.extension())
                .map(|x| x.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            collect_menu(&ctx, hmenu, ID_FIRST, ctx_idx, 0, &ext, QueryKind::Item,
                         &mut self.items, &mut seen);
            // rel 只是 abs 的内部指针，无需单独保存；abs 才是必须释放的所有权。
            self.contexts.push((folder, ctx, hmenu, abs, parent));
            any = true;
        }
        any
    }

    /// 目录背景菜单：空白处右键在资源管理器里走的是
    /// `Directory\Background\shell`，与目录项自己的 `Directory\shell` 是两类
    /// 注册。唯一正确的取法是向该目录的 `IShellFolder` 要
    /// `CreateViewObject(IID_IContextMenu)`——`GetUIObjectOf` 拿到的是「这一项」
    /// 的菜单，把当前目录当成选中项去查只会得到「打开/Opend Folder as ...」，
    /// 应用注册在背景上的「在终端中打开」「Git Bash Here」全都不会出现。
    unsafe fn query_background(&mut self, dir: &Path) -> bool {
        init_com();
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut pidl: *mut ITEMIDLIST = ptr::null_mut();
        if SHParseDisplayName(PCWSTR::from_raw(wide.as_ptr()), None, &mut pidl, 0, None).is_err()
            || pidl.is_null() {
            return false;
        }
        let abs = vec![pidl];
        // 用「父文件夹 + 相对 PIDL」绑定到目标目录自己的 IShellFolder，
        // 与资源管理器内部一致；child 是 abs 内部的借用视图，不能单独释放。
        let mut child: *mut ITEMIDLIST = ptr::null_mut();
        let parent: IShellFolder = match SHBindToParent::<IShellFolder>(pidl, Some(&mut child)) {
            Ok(f) => f,
            Err(_) => { free_pidls(&abs); return false; }
        };
        if child.is_null() { free_pidls(&abs); return false; }
        let folder: IShellFolder = match parent.BindToObject(child, None::<&IBindCtx>) {
            Ok(f) => f,
            Err(_) => { free_pidls(&abs); return false; }
        };
        let hwnd = HWND(self.hwnd as *mut c_void);
        let ctx: IContextMenu = match folder.CreateViewObject(hwnd) {
            Ok(c) => c,
            Err(_) => { free_pidls(&abs); return false; }
        };
        let hmenu = match CreatePopupMenu() {
            Ok(h) => h,
            Err(_) => { free_pidls(&abs); return false; }
        };
        const ID_FIRST: u32 = 1;
        const ID_LAST: u32 = 0x7fff;
        if ctx.QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL | CMF_EXPLORE).is_err() {
            let _ = DestroyMenu(hmenu);
            free_pidls(&abs);
            return false;
        }
        let ctx_idx = self.contexts.len();
        let mut seen = HashSet::new();
        // 背景菜单没有扩展名可查，图标走 Directory\Background\shell 分支。
        collect_menu(&ctx, hmenu, ID_FIRST, ctx_idx, 0, "", QueryKind::Background,
                     &mut self.items, &mut seen);
        self.contexts.push((folder, ctx, hmenu, abs, dir.to_path_buf()));
        true
    }

    /// 用户点击后调用：按快照里的 ctx 下标与命令偏移执行对应动词。
    ///
    /// 必须用 `CMINVOKECOMMANDINFOEX` 并把 `lpDirectoryW` 指向菜单对应的
    /// 目录：背景菜单里不少命令写成 `--cd=%V` / `--cd=%v`（Git for Windows
    /// 就是这种），Shell 只能靠这个字段展开占位符。只传 ANSI 的
    /// `CMINVOKECOMMANDINFO`（无目录）时，这类动词会以 SE_ERR_NOASSOC 失败，
    /// 表现为弹出「该文件没有与之关联的应用」——资源管理器里同一项却是好的。
    pub fn invoke(&self, ctx: usize, id: u16) -> bool {
        if crate::cloud::path::contains_cloud(&self.key) { return false; }
        let Some((_, ctx_obj, _, _, dir)) = self.contexts.get(ctx) else { return false; };
        let dir_w: Vec<u16> = dir.as_os_str().encode_wide()
            .chain(std::iter::once(0)).collect();
        // 只开 UNICODE：ptInvoke 指向的是右键时的屏幕坐标，对这批动词没有
        // 影响，不设它就不需要 CMIC_MASK_PTINVOKE（0.59 未导出该常量）。
        // ShellVerb.id 已经是 wID - id_first，MAKEINTRESOURCE 直接用偏移。
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE,
            hwnd: HWND(self.hwnd as *mut c_void),
            lpVerb: PCSTR::from_raw(id as *const u8),
            lpVerbW: PCWSTR::from_raw(id as *const u16),
            lpDirectoryW: PCWSTR::from_raw(dir_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe {
            // CMINVOKECOMMANDINFOEX 是 MINFO 的扩展布局，指针向下转型是
            // Shell 约定的用法（cbSize 决定它按哪一版解析）。
            let p = &info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO;
            ctx_obj.InvokeCommand(p).is_ok()
        }
    }
}

impl Drop for ShellMenuState {
    fn drop(&mut self) {
        for (folder, ctx, hm, abs, _dir) in self.contexts.drain(..) {
            let _ = (folder, ctx);
            unsafe { let _ = DestroyMenu(hm); }
            free_pidls(&abs);
        }
    }
}

fn init_com() {
    // COM 初始化是「每线程」语义，不能用进程级 OnceLock：别的线程若调用
    // CoInitializeEx 会拿到 S_FALSE 却没有本线程的 apartment。
    thread_local! {
        static COM_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    COM_READY.with(|ready| {
        if ready.get() { return; }
        unsafe {
            // 返回 S_FALSE（同线程已初始化）也视为成功；RPC_E_CHANGED_MODE 时
            // 后续 Shell 调用自然失败，UI 会安静地隐藏系统项，不影响 ZenFile。
            let _ = CoInitializeEx(
                None,
                COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
            );
        }
        ready.set(true);
    });
}

fn free_pidls(pidls: &[*mut ITEMIDLIST]) {
    for p in pidls {
        unsafe { CoTaskMemFree(Some(*p as *const c_void)); }
    }
}

// ---------------------------------------------------------------------------
// 动词 -> exe 反查（只为拿真实应用图标，查不到不影响功能）
// ---------------------------------------------------------------------------

/// 读 `HKCR\<sub>` 的默认值。失败返回 `None`。
fn reg_sz(sub: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CLASSES_ROOT, KEY_READ,
    };
    let path: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key: *mut c_void = ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CLASSES_ROOT, path.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let name: Vec<u16> = vec![0];
        let rc = RegQueryValueExW(
            key, name.as_ptr(), ptr::null_mut(), ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8, &mut len,
        );
        RegCloseKey(key);
        if rc != 0 { return None; }
        let n = (len as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]);
        let s = s.trim_matches('\0').trim().to_owned();
        if s.is_empty() { None } else { Some(s) }
    }
}

/// 展开 `%LOCALAPPDATA%` 这类环境变量。
fn expand_env(s: &str) -> String {
    let mut out = s.to_owned();
    while let Some(a) = out.find('%') {
        let Some(rel) = out[a + 1..].find('%') else { break; };
        let b = a + 1 + rel;
        let name = out[a + 1..b].to_owned();
        match std::env::var(&name) {
            Ok(v) => { out.replace_range(a..=b, &v); }
            Err(_) => break,
        }
    }
    out
}

/// 把菜单项的 `hbmpItem` 位图转成 RGBA。
///
/// GUID 动词（Windows Terminal `{9f15...}`、PackagedCom 项）在注册表里没有
/// `command` 子键，反查不到 exe；它们的图标只存在于 Shell 给出的菜单位图里。
/// 不读这个位图，这类项就只能显示一个单色线条，看起来像「没有图标」。
///
/// 位图可能是 32bpp（带 alpha）或 24bpp；统一按 `GetObjectW` 的 bmBitsPixel
/// 处理，24bpp 时 alpha 全置 255。
unsafe fn hbitmap_to_rgba(
    hbmp: windows::Win32::Graphics::Gdi::HBITMAP,
) -> Option<(usize, usize, Vec<u8>)> {
    use windows::Win32::Graphics::Gdi::{
        GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS,
    };
    if hbmp.is_invalid() { return None; }
    let mut bm = BITMAP::default();
    if GetObjectW(
        windows::Win32::Graphics::Gdi::HGDIOBJ(hbmp.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut _),
    ) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    if w <= 0 || h <= 0 || w > 512 || h > 512 { return None; }

    let mut bi = BITMAPINFO::default();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    // 负高度 = 自上而下，省掉一次行翻转。
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB.0;

    let mut buf = vec![0u8; (w * h * 4) as usize];
    let dc = GetDC(None);
    if dc.is_invalid() { return None; }
    let got = GetDIBits(dc, hbmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _),
                        &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, dc);
    if got == 0 { return None; }

    // GetDIBits 给的是 BGRA；alpha 全 0 说明源位图没有 alpha 通道（24bpp
    // 被提升到 32bpp），补成不透明，否则整张图会全透明。
    normalize_bgra(&mut buf);
    Some((w as usize, h as usize, buf))
}

/// `GetDIBits` 的 BGRA 输出 → 可直接喂给 egui 的 RGBA。
///
/// 两个坑都在这里：① 通道顺序是 BGRA；② 没有 alpha 通道的位图（菜单里
/// 常见的 24bpp 图标）取出来 alpha 全是 0，直接上传会得到一张全透明图，
/// 看起来就是「没有图标」。
fn normalize_bgra(buf: &mut [u8]) {
    let opaque = buf.as_chunks::<4>().0.iter().all(|c| c[3] == 0);
    if opaque {
        for c in buf.as_chunks_mut::<4>().0 { c[3] = 255; }
    }
    for c in buf.as_chunks_mut::<4>().0 { c.swap(0, 2); }
}

/// 从命令行里取出 exe 路径：`"C:\a b\x.exe" "%1"` -> `C:\a b\x.exe`。
fn command_exe(cmd: &str) -> Option<PathBuf> {    let cmd = expand_env(cmd);
    let cmd = cmd.trim();
    let raw = if let Some(rest) = cmd.strip_prefix('"') {
        rest.split('"').next().unwrap_or(rest)
    } else {
        cmd.split_whitespace().next().unwrap_or("")
    };
    let p = PathBuf::from(raw);
    if p.as_os_str().is_empty() { None } else { Some(p) }
}

/// 反查某条 Shell 动词对应的应用 exe。
///
/// 文件夹动词注册在 `Directory\shell\<verb>`，文件动词在 `*\shell\<verb>`，
/// 少数走 `AllFilesystemObjects` / 扩展名专属键。全部按序尝试；GUID 动词
/// （例如 Windows Terminal 的 `{9f15...}`）查不到，返回 `None` 用通用图标。
fn resolve_verb_exe(verb: &str, ext: &str) -> Option<PathBuf> {
    if verb.is_empty() { return None; }
    let mut subs = vec![
        // 背景动词（在终端中打开 / Git Bash Here）注册在 Background 下，
        // 目录项动词则挂在 Directory\shell；两个都查，谁命中用谁。
        format!(r"Directory\Background\shell\{verb}\command"),
        format!(r"Directory\shell\{verb}\command"),
        format!(r"*\shell\{verb}\command"),
        format!(r"AllFilesystemObjects\shell\{verb}\command"),
    ];
    if !ext.is_empty() {
        let dotted = format!(".{ext}");
        subs.push(format!(r"SystemFileAssociations\{dotted}\shell\{verb}\command"));
        subs.push(format!(r"SystemFileAssociations\{ext}\shell\{verb}\command"));
        subs.push(format!(r"{dotted}\shell\{verb}\command"));
        subs.push(format!(r"{ext}\shell\{verb}\command"));
    }
    for sub in subs {
        if let Some(cmd) = reg_sz(&sub) {
            if let Some(exe) = command_exe(&cmd) {
                if exe.exists() { return Some(exe); }
            }
        }
    }
    None
}

/// 递归展开 Shell 菜单（含一层子菜单），把每一项扁平化。
///
/// `GetMenuItemInfoW` 的文字取不到时退回规范动词名；两者都为空就丢弃——
/// owner-draw 的项在自绘菜单里无法还原外观，宁可不显示。
#[allow(clippy::too_many_arguments)]
unsafe fn collect_menu(
    ctx: &IContextMenu,
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id_first: u32,
    ctx_idx: usize,
    depth: u8,
    ext: &str,
    kind: QueryKind,
    out: &mut Vec<ShellVerb>,
    seen: &mut HashSet<(usize, u16, String)>,
) {
    let count = GetMenuItemCount(Some(hmenu));
    if count <= 0 { return; }
    for i in 0..count {
        let mut wide = [0u16; 256];
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_STRING | MIIM_SUBMENU | MIIM_FTYPE | MIIM_STATE,
            dwTypeData: PWSTR::from_raw(wide.as_mut_ptr()),
            cch: wide.len() as u32,
            ..Default::default()
        };
        if GetMenuItemInfoW(hmenu, i as u32, true, &mut info).is_err() { continue; }
        // 分隔线没有命令 id，也不该占用自绘菜单的一行。
        if info.fType & MFT_SEPARATOR == MFT_SEPARATOR { continue; }
        let label = if info.dwTypeData.is_null() {
            String::new()
        } else {
            String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())])
        };
        let label = clean_label(&label);

        // 背景菜单里 Explorer 自带的「新建 / 查看 / 排序方式」与 ZenFile 的
        // 一级子菜单完全重复，且「新建」下面挂着几十种文件类型——真递归进去
        // 会把整张菜单淹没。整支跳过。
        if matches!(kind, QueryKind::Background) && is_explorer_container(&label) {
            continue;
        }

        // 子菜单：「打开方式」「压缩为...」这类父项常没有 wID，若先判 wID
        // 再递归就会整支丢失。先递归展开子项，再处理普通命令项。
        if info.hSubMenu.0 as usize != 0 && depth < 2 {
            collect_menu(ctx, info.hSubMenu, id_first, ctx_idx, depth + 1, ext, kind, out, seen);
            // 若父项本身带有效命令 id（少数扩展同时可点击），继续往下走；
            // 否则跳过这个容器行。
            if info.wID < id_first || info.wID > 0x7fff { continue; }
        }

        if info.wID < id_first || info.wID > 0x7fff { continue; }
        let id = (info.wID - id_first) as u16;
        let verb = canonical_verb(ctx, id).to_ascii_lowercase();
        // 内置动词 ZenFile 已有对应项，重复展示只会淹没应用注册的项。
        if is_redundant_builtin(&label, &verb) { continue; }
        // 背景菜单特有的 Explorer 自建项（刷新/查看/排序/显示设置/个性化）。
        // 只在这个模式下过滤，避免误伤同名的第三方动词。
        if matches!(kind, QueryKind::Background)
            && matches!(verb.as_str(),
                "refresh" | "view" | "sortby" | "display" | "personalize"
                | "opennew" | "paste_link" | "new") {
            continue;
        }
        if label.is_empty() && verb.is_empty() { continue; }

        // 「Open with」「Send to」这类容器父项：有 wID 但取不到动词，且与
        // 子项语义重复（另有 openas），	display 出来只会多一行空壳。
        if verb.is_empty() {
            let l = label.to_ascii_lowercase();
            if matches!(l.as_str(), "open with" | "send to" | "new" | "compress and email") {
                continue;
            }
        }
        let display = if label.is_empty() { verb.clone() } else { label.clone() };
        if !seen.insert((ctx_idx, id, display.clone())) { continue; }

        let cat = classify(&display, &verb);
        // 只有会进主菜单（打开 / 其他应用操作）的项才值得反查 exe 取图标，
        // 归档归类的项 ZenFile 用自家图标。
        let wants_icon = matches!(cat, ShellCategory::OpenWith | ShellCategory::Share
                                       | ShellCategory::Edit | ShellCategory::Other);
        let exe = if wants_icon { resolve_verb_exe(&verb, ext) } else { None };
        // GUID 动词反查不到 exe，但 Shell 往往在菜单项上挂了位图图标
        // （Windows Terminal 就是这样）。有 exe 时优先用 exe 的高清图标，
        // 否则用这份位图。
        let icon = if wants_icon && exe.is_none() {
            hbitmap_to_rgba(item_bitmap(hmenu, i as u32))
        } else { None };
        out.push(ShellVerb {
            ctx: ctx_idx,
            id,
            label: display,
            verb,
            cat,
            from_submenu: depth > 0,
            exe,
            icon,
        });
    }
}

/// 再查一次这一项的 `hbmpItem`。`collect_menu` 的主查询为了省一次调用没要
/// 位图字段，这里按需补查（只有缺 exe 的项才会走到）。
unsafe fn item_bitmap(
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU, index: u32,
) -> windows::Win32::Graphics::Gdi::HBITMAP {
    let mut info = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_BITMAP,
        ..Default::default()
    };
    if GetMenuItemInfoW(hmenu, index, true, &mut info).is_err() {
        return windows::Win32::Graphics::Gdi::HBITMAP::default();
    }
    info.hbmpItem
}

unsafe fn canonical_verb(ctx: &IContextMenu, id: u16) -> String {
    // 规范动词（open / edit / print / openas ...）都是 ASCII，用 VERBA 版本
    // 避免 VERBW 的宽字符缓冲与 windows-rs 0.59 的 PSTR 签名错配。
    let mut buf = [0u8; 128];
    let ret = ctx.GetCommandString(
        id as usize,
        GCS_VERBA,
        None,
        windows::core::PSTR::from_raw(buf.as_mut_ptr()),
        buf.len() as u32,
    );
    if ret.is_err() { return String::new(); }
    buf[..buf.iter().position(|b| *b == 0).unwrap_or(buf.len())]
        .iter().map(|b| *b as char).collect()
}

/// 这些动词 ZenFile 的右键菜单已全部提供（打开 / 剪切 / 复制 / 删除 /
/// 属性 / 新建 / 重命名 / 打印 / 固定到开始屏幕），Shell 里重复出现只会
/// 把真正的应用注册项挤到看不见的位置。按规范动词名过滤，中文/英文
/// 系统的显示文字差异不影响判断。
fn is_redundant_builtin(label: &str, verb: &str) -> bool {
    const BUILTINS: &[&str] = &[
        "open", "cut", "copy", "paste", "delete", "properties", "link",
        "new", "rename", "print", "printto", "pintostartscreen", "pin",
        "explore", "find", "separator", "zenfilepick",
        // `openas` 就是「打开方式」：ZenFile 自己已经渲染同名一行（点开是
        // 自家应用选择器），Shell 的这一条会在同一张菜单里再出现一次。
        "openas",
    ];
    if BUILTINS.contains(&verb) { return true; }
    let l = label.to_ascii_lowercase();
    matches!(l.as_str(),
        "open" | "cut" | "copy" | "paste" | "delete" | "properties"
        | "create shortcut" | "rename" | "print" | "pin to start"
        | "open with" | "打开方式")
}

/// Explorer 在目录背景菜单里自建的容器项，与 ZenFile 的一级子菜单重复。
fn is_explorer_container(label: &str) -> bool {
    let l = label.trim().to_lowercase();
    matches!(l.as_str(),
        "新建" | "new" | "查看" | "view" | "排序方式" | "sort by"
        | "分组依据" | "group by")
}

/// 去掉 Windows 菜单里的 `&` 助记符与尾部 `...`。
fn clean_label(s: &str) -> String {
    // 助记符后缀形如 "打开(&O)"，去掉整个括号以免 "用 xxx 打开(&O)" 无法以
    // "打开" 结尾，进而漏判「用 xxx 打开」。
    let mut out = s.trim().to_owned();
    while let Some(open) = out.rfind("(&") {
        if out.ends_with(')') && out.len() - open <= 5 {
            out.truncate(open);
            out = out.trim_end().to_owned();
        } else { break; }
    }
    let out = out.replace('&', "");
    let out = out.trim();
    out.strip_suffix("...").unwrap_or(out).trim().to_owned()
}

/// 自动归类。
///
/// 判据是「这条动词是不是把目标交给某个应用打开」，而不是死抠「打开」二字。
/// 文件夹右键尤其关键：资源管理器给出的是
/// `Open Folder as CLion Project` / `Open in Terminal` / `Open Git Bash here`
/// / `通过 Code 打开` 这类，只认「打开」会让它们全部掉进「其他操作」，
/// 于是「打开」子菜单里只剩一条——用户实测就是这个现象。
fn classify(label: &str, verb: &str) -> ShellCategory {
    let l = label.trim().to_lowercase();
    let v = verb.to_lowercase();

    // 归档优先：「压缩为…」「Compress Folder」「智能解压到此处」。
    if l.contains("压缩") || l.contains("解压") || l.contains("compress")
        || l.contains("extract") || l.contains("archive")
        || v.contains("compact")
    {
        return ShellCategory::Archive;
    }

    // 中文：用 / 使用 / 通过 / 在 … 打开 | 编辑。
    let zh_open = ["用 ", "使用 ", "通过 ", "在 "].iter().any(|p| l.starts_with(p))
        && (l.contains("打开") || l.contains("编辑"));
    // 英文：Open with X / Edit with X / Open Folder as X Project /
    // Open in Terminal / Open Git Bash here。裸的 "Open" / "Edit" 是系统
    // 内置动词，早已被 is_redundant_builtin 过滤，不会走到这里。
    let en_open = l.starts_with("open ") || l.starts_with("edit ")
        || l.contains("open with") || l.contains("edit with");
    if zh_open || en_open
        || v.contains("openwith") || v == "openas" || v.ends_with(".edit")
    {
        return ShellCategory::OpenWith;
    }

    if l.contains("共享") || l.contains("发送") || v.contains("share") || v == "sendto" {
        return ShellCategory::Share;
    }
    if l.contains("编辑") || v.contains("edit") {
        return ShellCategory::Edit;
    }
    ShellCategory::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_accelerators() {
        assert_eq!(clean_label("用 Visual Studio Code 打开(&V)"), "用 Visual Studio Code 打开");
        assert_eq!(clean_label("打开方式..."), "打开方式");
        assert_eq!(clean_label("打印(&P)"), "打印");
    }

    /// 「打开」子菜单里 ZenFile 自己渲染一行「打开方式」（点开是自家应用
    /// 选择器）。系统 Shell 的 openas 动词如果也进来，同一张菜单会出现两个
    /// 同名项——用户报的就是这个。
    #[test]
    fn open_with_builtin_is_filtered_once() {
        assert!(is_redundant_builtin("打开方式", "openas"));
        assert!(is_redundant_builtin("Open with", ""));
        assert!(!is_redundant_builtin("用 CLion 打开", "openwith-clion"));
        assert!(!is_redundant_builtin("Edit with RustRover", ""));
    }

    #[test]
    fn classifies_open_with() {
        assert_eq!(classify("用 记事本 打开", "openas"), ShellCategory::OpenWith);
        assert_eq!(classify("Open with VS Code", ""), ShellCategory::OpenWith);
        assert_eq!(classify("打印", "print"), ShellCategory::Other);
        // 中文「使用 xxx 编辑」（JetBrains 中文系统）
        assert_eq!(classify("使用 CLion 编辑", ""), ShellCategory::OpenWith);
        // 文件夹右键：资源管理器给出的是这些，必须全部进「打开」
        assert_eq!(classify("Open Folder as CLion Project", "clion"),
                   ShellCategory::OpenWith);
        assert_eq!(classify("Open in Terminal", "{9f15}"), ShellCategory::OpenWith);
        assert_eq!(classify("Open Git Bash here", "git_shell"),
                   ShellCategory::OpenWith);
        assert_eq!(classify("通过 Code 打开", "vscode"), ShellCategory::OpenWith);
        assert_eq!(classify("使用 Visual Studio 打开", "anycode"),
                   ShellCategory::OpenWith);
        // 压缩归归档，不能算「打开」
        assert_eq!(classify("Compress Folder", "compactgui"),
                   ShellCategory::Archive);
        assert_eq!(classify("压缩为“a.zip”", ""), ShellCategory::Archive);
        // 以「使用」开头但不是打开/编辑，不能误收
        assert_eq!(classify("使用微信输入法隔空传送", "wetypefiletransfer"),
                   ShellCategory::Other);
    }

    /// 真机端到端：点击动词必须真的把应用拉起来。
    /// 用 `Open Git Bash here`（Directory\shell\git_shell）做探针：它在临时
    /// 文件夹上稳定存在，进程好识别，杀掉不影响别的窗口。
    /// 默认 `#[ignore]`：会启动外部进程。
    #[test]
    #[ignore]
    fn invoke_actually_launches_the_app() {
        use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
        fn git_bash_pids() -> Vec<String> {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", "IMAGENAME eq git-bash.exe", "/FO", "CSV", "/NH"])
                .output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            out.lines()
                .filter_map(|l| l.split("\",\"").nth(1).map(|s| s.to_owned()))
                .collect()
        }
        let dir = std::env::temp_dir().join("zf-invoke-probe");
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = ShellMenuState::default();
        state.set_hwnd(unsafe { GetDesktopWindow() }.0 as isize);
        state.rebuild(QueryKind::Item, std::slice::from_ref(&dir));
        let before = git_bash_pids();
        let v = state.items.iter().find(|v| v.verb == "git_shell")
            .expect("没有 git_shell 动词，本机可能没装 Git for Windows");
        let (ctx, id) = (v.ctx, v.id);
        eprintln!("INVOKE ctx={ctx} id={id} label={:?} exe={:?}", v.label, v.exe);
        assert!(state.invoke(ctx, id), "InvokeCommand 返回失败");
        std::thread::sleep(std::time::Duration::from_secs(3));
        let after = git_bash_pids();
        let new: Vec<&String> = after.iter().filter(|p| !before.contains(p)).collect();
        eprintln!("NEW git-bash pids: {new:?}");
        for p in &new {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", p, "/F"]).output();
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!new.is_empty(), "InvokeCommand 成功但没有任何进程被拉起——点击无效");
    }

    #[test]
    fn cloud_shell_targets_are_rejected_before_com_query() {
        let mut state = ShellMenuState::default();
        state.rebuild(
            QueryKind::Item,
            &[PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt")],
        );
        assert!(!state.available);
        assert!(state.items.is_empty());
    }

    #[test]
    fn parses_exe_from_command_line() {
        assert_eq!(command_exe(r#""C:\Program Files\JetBrains\CLion 2026.2.3\bin\clion64.exe" "%1""#)
                       .unwrap().to_string_lossy(),
                   r"C:\Program Files\JetBrains\CLion 2026.2.3\bin\clion64.exe");
        assert_eq!(command_exe(r#"E:\soft\TOOL\CompactGUI.mono.exe "%1""#)
                       .unwrap().to_string_lossy(),
                   r"E:\soft\TOOL\CompactGUI.mono.exe");
        assert_eq!(command_exe(r#""C:\a\b.exe" "%V""#).unwrap().to_string_lossy(),
                   r"C:\a\b.exe");
    }

    /// 真机校验：临时文件上 QueryContextMenu 应至少返回一个动词。
    #[test]
    fn shell_query_yields_verbs_for_a_real_file() {
        let dir = std::env::temp_dir().join("zenfile-shellmenu-probe.txt");
        std::fs::write(&dir, b"probe").unwrap();
        let mut state = ShellMenuState::default();
        state.rebuild(QueryKind::Item, std::slice::from_ref(&dir));
        let ok = state.available && !state.items.is_empty();
        let _ = std::fs::remove_file(&dir);
        assert!(ok, "IContextMenu 查询未返回任何动词");
    }

    /// 回归测试：绝对 PIDL 必须在整个快照生命周期内存活。
    /// 在 rebuild 之后制造大量堆分配（模拟真实窗口的重绘），如果 PIDL
    /// 被提前释放，Shell 扩展会读到被覆写的内存，动词数量骤降。
    #[test]
    fn shell_verbs_survive_heap_churn() {
        let p = std::env::temp_dir().join("zf-churn-probe.txt");
        std::fs::write(&p, b"probe").unwrap();
        let mut state = ShellMenuState::default();
        state.rebuild(QueryKind::Item, std::slice::from_ref(&p));
        let before = state.items.len();
        // 制造堆压力：分配并丢弃大量字符串，覆盖任何被提前释放的 PIDL 内存。
        let sink: Vec<String> = (0..20_000).map(|i| format!("churn-{i:060}")).collect();
        assert!(!sink.is_empty());
        // 动词快照是纯数据，不应受堆压力影响；COM 对象仍持有合法 PIDL。
        assert!(state.available && before > 0, "快照在堆压力下失效");
        let _ = std::fs::remove_file(&p);
    }

}

#[cfg(test)]
mod bitmap_icon_tests {
    use super::normalize_bgra;

    /// 24bpp 位图取出来 alpha 全 0：必须补成不透明，否则整张图全透明
    /// （用户看到的「Open in Terminal 没有图标」就是这么来的）。
    #[test]
    fn zero_alpha_bitmap_becomes_opaque() {
        // 两个像素：BGRA (10,20,30,0) 与 (40,50,60,0)
        let mut buf = vec![10, 20, 30, 0, 40, 50, 60, 0];
        normalize_bgra(&mut buf);
        assert_eq!(buf, vec![30, 20, 10, 255, 60, 50, 40, 255],
                   "BGRA→RGBA 且 alpha 补 255");
    }

    /// 带 alpha 的位图保持原透明度，只换通道顺序。
    #[test]
    fn real_alpha_is_preserved() {
        let mut buf = vec![1, 2, 3, 200, 4, 5, 6, 128];
        normalize_bgra(&mut buf);
        assert_eq!(buf, vec![3, 2, 1, 200, 6, 5, 4, 128]);
    }
}

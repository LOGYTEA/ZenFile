//! In-app browsing of MTP/PTP portable devices (phones, cameras).
//!
//! These devices have no Win32 path: `open_device` could only hand them to
//! Explorer with `ShellExecute`. Windows exposes their contents through the
//! Shell namespace instead, so this module walks the device with
//! `IShellFolder` / `IEnumIDList` and returns plain data the host can render
//! as a virtual directory. `windows-sys` ships the C entry points but not the
//! COM interfaces, so the small vtables we need are declared manually (the
//! same approach `devices.rs` already uses for `IPortableDeviceManager`).

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortableItem {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

pub type ListResult = Result<Vec<PortableItem>, String>;

#[cfg(windows)]
mod win {
    use super::{ListResult, PortableItem};
    use std::ffi::c_void;
    use std::path::Path;
    use windows_sys::core::GUID;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
    use windows_sys::Win32::UI::Shell::{
        ILFree, SHGetDesktopFolder, SHParseDisplayName, StrRetToBufW,
    };

    const IID_ISHELLFOLDER: GUID =
        GUID::from_u128(0x000214E6_0000_0000_C000_000000000046);
    const IID_ISHELLFOLDER2: GUID =
        GUID::from_u128(0x93F2F68C_1D1B_11D3_A30E_00C04F79ABD1);
    const IID_ISTREAM: GUID =
        GUID::from_u128(0x0000000C_0000_0000_C000_000000000046);

    const SHCONTF_FOLDERS: u32 = 0x20;
    const SHCONTF_NONFOLDERS: u32 = 0x40;
    const SHGDN_INFOLDER: u32 = 0x1;
    const SFGAO_FOLDER: u32 = 0x2000_0000;
    const MAX_ITEMS: usize = 20_000;

    /// PKEY_Size: fmtid B725F130-47EF-101A-A5F1-02608C9EEBAC, pid 12.
    #[repr(C)]
    struct PropertyKey { fmtid: GUID, pid: u32 }
    const PKEY_SIZE: PropertyKey = PropertyKey {
        fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC),
        pid: 12,
    };
    /// PROPVARIANT: 8 bytes of vt + reserved, then the tagged union.
    /// VT_UI8 stores its payload as a u64 in the union's first 8 bytes.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PropVariant { header: [u16; 4], value: u64 }
    const VT_UI8: u16 = 21;

    type Qi = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    type RefCount = unsafe extern "system" fn(*mut c_void) -> u32;
    type EnumObjects = unsafe extern "system" fn(
        *mut c_void, *mut c_void, u32, *mut *mut c_void) -> i32;
    type BindTo = unsafe extern "system" fn(
        *mut c_void, *const ITEMIDLIST, *mut c_void, *const GUID,
        *mut *mut c_void) -> i32;
    type GetAttributesOf = unsafe extern "system" fn(
        *mut c_void, u32, *const *const ITEMIDLIST, *mut u32) -> i32;
    type GetDisplayNameOf = unsafe extern "system" fn(
        *mut c_void, *const ITEMIDLIST, u32, *mut STRRET) -> i32;
    type EnumNext = unsafe extern "system" fn(
        *mut c_void, u32, *mut *mut ITEMIDLIST, *mut u32) -> i32;
    type GetDetailsEx = unsafe extern "system" fn(
        *mut c_void, *const ITEMIDLIST, *const PropertyKey,
        *mut PropVariant) -> i32;
    type StreamRead = unsafe extern "system" fn(
        *mut c_void, *mut c_void, u32, *mut u32) -> i32;

    /// IShellFolder (0..12) followed by IShellFolder2's extra slots. Only
    /// `get_details_ex` is used from the second half, and only on an object
    /// that answered QueryInterface(IID_IShellFolder2).
    #[repr(C)]
    struct FolderVtbl {
        query_interface: Qi,
        _add_ref: RefCount,
        release: RefCount,
        _parse_display_name: usize,
        enum_objects: EnumObjects,
        bind_to_object: BindTo,
        bind_to_storage: BindTo,
        _compare_ids: usize,
        _create_view_object: usize,
        get_attributes_of: GetAttributesOf,
        _get_ui_object_of: usize,
        get_display_name_of: GetDisplayNameOf,
        _set_name_of: usize,
        _default_search_guid: usize,
        _enum_searches: usize,
        _default_column: usize,
        _default_column_state: usize,
        get_details_ex: GetDetailsEx,
    }

    #[repr(C)]
    struct EnumVtbl {
        _query_interface: Qi,
        _add_ref: RefCount,
        release: RefCount,
        next: EnumNext,
    }

    #[repr(C)]
    struct StreamVtbl {
        _query_interface: Qi,
        _add_ref: RefCount,
        release: RefCount,
        read: StreamRead,
    }

    fn vtbl<T>(obj: *mut c_void) -> &'static T {
        unsafe { &*(*(obj as *const *const T)) }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(p: *const u16) -> String {
        if p.is_null() { return String::new(); }
        let mut n = 0usize;
        unsafe {
            while *p.add(n) != 0 && n < 4096 { n += 1; }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        }
    }

    /// Every COM interface has Release in vtable slot 2.
    struct Com(*mut c_void);
    impl Drop for Com {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { (vtbl::<FolderVtbl>(self.0).release)(self.0); }
            }
        }
    }

    struct Pidl(*mut ITEMIDLIST);
    impl Drop for Pidl {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ILFree(self.0 as *const ITEMIDLIST); }
            }
        }
    }

    /// `StrRetToBufW` copies the name but does not free a STRRET_WSTR
    /// allocation, so release it explicitly to avoid a per-item leak.
    unsafe fn strret_name(sr: &mut STRRET, pidl: *const ITEMIDLIST) -> String {
        let mut buf = [0u16; 512];
        let rc = StrRetToBufW(sr, pidl, buf.as_mut_ptr(), buf.len() as u32);
        if sr.uType == 0 {
            let p = sr.Anonymous.pOleStr;
            if !p.is_null() { CoTaskMemFree(p as *const c_void); }
        }
        if rc < 0 { String::new() } else { from_wide(buf.as_ptr()) }
    }

    unsafe fn display_name(folder: *mut c_void, pidl: *const ITEMIDLIST) -> String {
        let vt = vtbl::<FolderVtbl>(folder);
        // 部分 MTP Shell 扩展只实现 SHGDN_NORMAL，INFOLDER 会返回 E_NOTIMPL。
        for flags in [SHGDN_INFOLDER, 0] {
            let mut sr: STRRET = std::mem::zeroed();
            if (vt.get_display_name_of)(folder, pidl, flags, &mut sr) >= 0 {
                let s = strret_name(&mut sr, pidl);
                if !s.is_empty() { return s; }
            }
        }
        String::new()
    }

    unsafe fn is_folder(folder: *mut c_void, pidl: *const ITEMIDLIST) -> bool {
        let mut attrs = SFGAO_FOLDER;
        let vt = vtbl::<FolderVtbl>(folder);
        let rc = (vt.get_attributes_of)(folder, 1, &pidl, &mut attrs);
        rc >= 0 && attrs & SFGAO_FOLDER != 0
    }

    /// Best-effort size through IShellFolder2::GetDetailsEx(PKEY_Size).
    /// Devices without IShellFolder2 simply report 0 rather than an error.
    unsafe fn item_size(folder: *mut c_void, pidl: *const ITEMIDLIST) -> u64 {
        let mut sf2: *mut c_void = std::ptr::null_mut();
        let vt = vtbl::<FolderVtbl>(folder);
        if (vt.query_interface)(folder, &IID_ISHELLFOLDER2, &mut sf2) < 0
            || sf2.is_null() { return 0; }
        let guard = Com(sf2);
        let mut pv: PropVariant = std::mem::zeroed();
        let rc = (vtbl::<FolderVtbl>(guard.0).get_details_ex)(
            guard.0, pidl, &PKEY_SIZE, &mut pv);
        if rc >= 0 && pv.header[0] == VT_UI8 { pv.value } else { 0 }
    }

    // ---- 存储容量（手机「内存」）---------------------------------------
    // Windows 对 MTP 存储对象同时暴露 Shell 规范属性（System.Capacity /
    // System.FreeSpace）与 WPD 原生属性。规范名用 PSGetPropertyKeyFromName
    // 动态解析，避免硬编码记错的 GUID；WPD 键来自 PortableDevice.h 的
    // WPD_STORAGE_OBJECT_PROPERTIES_V1，pid 4 = 容量，pid 5 = 空闲字节。

    const WPD_STORAGE_PROPS: GUID =
        GUID::from_u128(0x01a3057a_74d6_4e80_bea7_dc4c212ce50a);

    fn wpd_storage_key(pid: u32) -> PropertyKey {
        PropertyKey { fmtid: WPD_STORAGE_PROPS, pid }
    }

    fn shell_pkey(fmtid: u128, pid: u32) -> PropertyKey {
        PropertyKey { fmtid: GUID::from_u128(fmtid), pid }
    }

    fn shell_key(canonical: &str) -> Option<PropertyKey> {
        use windows_sys::Win32::UI::Shell::PropertiesSystem::{
            PSGetPropertyKeyFromName, PROPERTYKEY,
        };
        let w = wide(canonical);
        let mut k: PROPERTYKEY = unsafe { std::mem::zeroed() };
        let hr = unsafe { PSGetPropertyKeyFromName(w.as_ptr(), &mut k) };
        if hr < 0 { return None; }
        Some(PropertyKey { fmtid: k.fmtid, pid: k.pid })
    }

    /// IShellFolder2::GetDetailsEx 读一个整型属性。容量有时是 VT_UI8，
    /// 老设备也可能给 VT_UI4 / VT_I4，统一折算成 u64。
    unsafe fn detail_u64(folder: *mut c_void, pidl: *const ITEMIDLIST,
                         key: &PropertyKey) -> Option<u64> {
        let mut sf2: *mut c_void = std::ptr::null_mut();
        let vt = vtbl::<FolderVtbl>(folder);
        if (vt.query_interface)(folder, &IID_ISHELLFOLDER2, &mut sf2) < 0
            || sf2.is_null() { return None; }
        let guard = Com(sf2);
        let mut pv: PropVariant = std::mem::zeroed();
        let rc = (vtbl::<FolderVtbl>(guard.0).get_details_ex)(
            guard.0, pidl, key, &mut pv);
        if rc < 0 { return None; }
        match pv.header[0] {
            VT_UI8 | 20 => Some(pv.value),                 // VT_UI8 / VT_I8
            19 | 3 | 22 | 2 => Some((pv.value as u32) as u64),
            _ => None,
        }
    }

    fn first_value(folder: *mut c_void, pidl: *const ITEMIDLIST,
                   keys: &[PropertyKey]) -> Option<u64> {
        keys.iter().find_map(|k| unsafe { detail_u64(folder, pidl, k) })
    }

    /// 设备根下的每个目录就是一个存储对象（内部存储 / SD 卡）。累加它们的
    /// 总容量与可用空间，与资源管理器「此电脑」设备磁贴的口径一致。
    fn capacity_of(name: &str, device_id: &str) -> Result<(u64, u64), String> {
        unsafe {
            let dev = resolve_device(name, device_id)?;
            let children = enumerate(dev.0)?;
            // 不同手机 / 不同 Shell 扩展暴露的属性名不一致，按命中率从高到
            // 低逐个试；first_value 一命中就短路，不会把十几个键都打一遍。
            let total_keys: Vec<PropertyKey> = [
                shell_key("System.Capacity"),
                shell_key("System.Devices.StorageCapacity"),
                shell_key("System.Storage.Capacity"),
                shell_key("System.TotalSpace"),
                // 本机 MTP 实测：System.Capacity / System.FreeSpace 解析出的
                // 键是 {9B174B35-40FF-11D2-A27E-00C04FC30871} 的 pid 3 / 2。
                Some(shell_pkey(0x9b174b35_40ff_11d2_a27e_00c04fc30871, 3)),
                Some(wpd_storage_key(4)),      // WPD_STORAGE_CAPACITY
            ].into_iter().flatten().collect();
            let free_keys: Vec<PropertyKey> = [
                shell_key("System.FreeSpace"),
                shell_key("System.Devices.StorageFreeSpace"),
                shell_key("System.Storage.FreeSpace"),
                shell_key("System.AvailableSpace"),
                shell_key("System.Drive.FreeSpace"),
                Some(shell_pkey(0x9b174b35_40ff_11d2_a27e_00c04fc30871, 2)),
                Some(wpd_storage_key(5)),      // WPD_STORAGE_FREE_SPACE_IN_BYTES
            ].into_iter().flatten().collect();
            let mut total = 0u64;
            let mut free = 0u64;
            for (it, pidl) in &children {
                if !it.is_dir { continue; }
                let Some(t) = first_value(dev.0, pidl.0, &total_keys) else { continue; };
                if t == 0 { continue; }
                total = total.saturating_add(t);
                let f = first_value(dev.0, pidl.0, &free_keys).unwrap_or(0).min(t);
                free = free.saturating_add(f);
            }
            if total == 0 { return Err("设备未报告存储容量".into()); }
            Ok((total, free.min(total)))
        }
    }

    pub fn capacity(name: &str, device_id: &str) -> Option<(u64, u64)> {
        with_com(|| capacity_of(name, device_id)).ok()
    }

    /// One level of an IShellFolder. Child PIDLs are returned as RAII guards
    /// so callers can BindToObject/ BindToStorage and then drop them safely.
    unsafe fn enumerate(folder: *mut c_void)
        -> Result<Vec<(PortableItem, Pidl)>, String>
    {
        let mut enumerator: *mut c_void = std::ptr::null_mut();
        let vt = vtbl::<FolderVtbl>(folder);
        let rc = (vt.enum_objects)(folder, std::ptr::null_mut(),
                                   SHCONTF_FOLDERS | SHCONTF_NONFOLDERS,
                                   &mut enumerator);
        if rc < 0 || enumerator.is_null() {
            return Err("设备未返回内容（可能锁屏或未授权文件访问）".into());
        }
        let en = Com(enumerator);
        let ev = vtbl::<EnumVtbl>(en.0);
        let mut out: Vec<(PortableItem, Pidl)> = Vec::new();
        loop {
            let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
            let mut fetched: u32 = 0;
            if (ev.next)(en.0, 1, &mut child, &mut fetched) < 0
                || fetched == 0 || child.is_null() { break; }
            let pidl = Pidl(child);
            let name = display_name(folder, pidl.0);
            if name.is_empty() { continue; }
            let dir = is_folder(folder, pidl.0);
            let size = if dir { 0 } else { item_size(folder, pidl.0) };
            out.push((PortableItem { name, is_dir: dir, size }, pidl));
            if out.len() >= MAX_ITEMS { break; }
        }
        Ok(out)
    }

    /// 此电脑的 Shell 解析名。便携设备的节点挂在这里。
    const THIS_PC: &str = "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

    /// 把一个 parsing name 解析成绝对 PIDL，再绑定到它的 IShellFolder。
    unsafe fn bind_by_name(parsing: &str) -> Option<Com> {
        let w = wide(parsing);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        if SHParseDisplayName(w.as_ptr(), std::ptr::null_mut(), &mut pidl,
                              0, std::ptr::null_mut()) < 0 || pidl.is_null() {
            return None;
        }
        let guard = Pidl(pidl);
        let mut desktop: *mut c_void = std::ptr::null_mut();
        if SHGetDesktopFolder(&mut desktop) < 0 || desktop.is_null() { return None; }
        let desk = Com(desktop);
        let mut folder: *mut c_void = std::ptr::null_mut();
        let dv = vtbl::<FolderVtbl>(desk.0);
        if (dv.bind_to_object)(desk.0, guard.0, std::ptr::null_mut(),
                               &IID_ISHELLFOLDER, &mut folder) < 0
            || folder.is_null() { return None; }
        Some(Com(folder))
    }

    /// WPD 设备 ID 是 `\\?\usb#...#{...}` 接口路径，SHParseDisplayName
    /// 通常解析不了。最可靠的定位方式是枚举「此电脑」的子节点，按设备
    /// 友好名匹配；这也正是 Explorer 展示设备的方式。
    unsafe fn resolve_device(name: &str, device_id: &str) -> Result<Com, String> {
        // 1) 先试原始 ID，以及带「此电脑」前缀的两种常见写法。
        for candidate in [
            device_id.to_owned(),
            format!("{THIS_PC}\\{device_id}"),
            format!("::{{20D04FE0-3AEA-1069-A2D8-08002B30309D}}\\{device_id}"),
        ] {
            if let Some(f) = bind_by_name(&candidate) { return Ok(f); }
        }
        // 2) 枚举「此电脑」，按显示名找设备节点。
        let pc = bind_by_name(THIS_PC)
            .ok_or_else(|| "无法访问「此电脑」Shell 命名空间".to_owned())?;
        let children = enumerate(pc.0)?;
        let wanted = name.to_ascii_lowercase();
        let mut device: *mut c_void = std::ptr::null_mut();
        for (it, pidl) in &children {
            let label = it.name.to_ascii_lowercase();
            let hit = !wanted.is_empty()
                && (label == wanted || label.contains(&wanted)
                    || wanted.contains(&label));
            if !hit { continue; }
            let pv = vtbl::<FolderVtbl>(pc.0);
            if (pv.bind_to_object)(pc.0, pidl.0, std::ptr::null_mut(),
                                   &IID_ISHELLFOLDER, &mut device) >= 0
                && !device.is_null() { break; }
            device = std::ptr::null_mut();
        }
        drop(children);
        if device.is_null() {
            return Err("找不到该设备，请确认已连接并在手机上允许文件访问".into());
        }
        Ok(Com(device))
    }

    /// Bind the device root, then descend through `inner` by display name.
    unsafe fn open_level(name: &str, device_id: &str, inner: &str)
        -> Result<Com, String>
    {
        let mut current = resolve_device(name, device_id)?;
        for part in inner.split('/').filter(|s| !s.is_empty()) {
            let children = enumerate(current.0)?;
            let Some((_, child)) = children.iter()
                .find(|(it, _)| it.name == part && it.is_dir) else {
                return Err(format!("找不到目录：{part}"));
            };
            let mut next: *mut c_void = std::ptr::null_mut();
            let cv = vtbl::<FolderVtbl>(current.0);
            let rc = (cv.bind_to_object)(current.0, child.0,
                                         std::ptr::null_mut(),
                                         &IID_ISHELLFOLDER, &mut next);
            drop(children);
            if rc < 0 || next.is_null() {
                return Err(format!("无法进入目录：{part}"));
            }
            current = Com(next);
        }
        Ok(current)
    }

    /// Runs on a worker thread, so COM is initialised here rather than on the
    /// UI thread (STA is what Shell namespace extensions expect).
    fn with_com<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        unsafe {
            let hr = CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            let uninit = hr == 0 || hr == 1;     // S_OK / S_FALSE
            let result = f();
            if uninit { CoUninitialize(); }
            result
        }
    }

    pub fn list(name: &str, device_id: &str, inner: &str) -> ListResult {
        with_com(|| unsafe {
            let folder = open_level(name, device_id, inner)?;
            let children = enumerate(folder.0)?;
            Ok(children.into_iter().map(|(it, _)| it).collect())
        })
    }

    /// Copy one device object to a local file through IStream. MTP files have
    /// no Win32 path, so this is the only way to open them without Explorer.
    pub fn export(name: &str, device_id: &str, inner: &str, dest: &Path) -> Result<u64, String> {
        with_com(|| unsafe {
            let parts: Vec<&str> = inner.split('/').filter(|s| !s.is_empty()).collect();
            if parts.is_empty() { return Err("无效的设备内路径".into()); }
            let (parents, leaf) = parts.split_at(parts.len() - 1);
            let folder = open_level(name, device_id, &parents.join("/"))?;
            let children = enumerate(folder.0)?;
            let mut stream_ptr: *mut c_void = std::ptr::null_mut();
            for (it, pidl) in &children {
                if it.name == leaf[0] && !it.is_dir {
                    let fv = vtbl::<FolderVtbl>(folder.0);
                    if (fv.bind_to_storage)(folder.0, pidl.0,
                                            std::ptr::null_mut(), &IID_ISTREAM,
                                            &mut stream_ptr) >= 0
                        && !stream_ptr.is_null() { break; }
                    stream_ptr = std::ptr::null_mut();
                }
            }
            drop(children);
            if stream_ptr.is_null() {
                return Err("该设备不提供文件流，请解锁手机或改用系统导出".into());
            }
            let stream = Com(stream_ptr);
            let sv = vtbl::<StreamVtbl>(stream.0);
            let mut file = std::fs::File::create(dest)
                .map_err(|e| format!("无法创建临时文件：{e}"))?;
            use std::io::Write;
            let mut buf = vec![0u8; 64 * 1024];
            let mut total = 0u64;
            loop {
                let mut got: u32 = 0;
                let rc = (sv.read)(stream.0, buf.as_mut_ptr() as *mut c_void,
                                   buf.len() as u32, &mut got);
                if rc < 0 || got == 0 { break; }
                file.write_all(&buf[..got as usize])
                    .map_err(|e| format!("写入失败：{e}"))?;
                total += got as u64;
            }
            Ok(total)
        })
    }
}

#[cfg(windows)]
pub fn list(name: &str, device_id: &str, inner: &str) -> ListResult {
    win::list(name, device_id, inner)
}

#[cfg(not(windows))]
pub fn list(_name: &str, _device_id: &str, _inner: &str) -> ListResult {
    Err("仅 Windows 支持便携设备".into())
}

#[cfg(windows)]
pub fn export(name: &str, device_id: &str, inner: &str, dest: &Path) -> Result<u64, String> {
    win::export(name, device_id, inner, dest)
}

#[cfg(not(windows))]
pub fn export(_name: &str, _device_id: &str, _inner: &str, _dest: &Path) -> Result<u64, String> {
    Err("仅 Windows 支持便携设备".into())
}

/// 便携设备存储容量：(总字节, 可用字节)。读不到时返回 None，UI 退化为
/// 只显示「已连接」。必须在后台线程调用 —— MTP 属性查询可能耗时数秒。
#[cfg(windows)]
pub fn capacity(name: &str, device_id: &str) -> Option<(u64, u64)> {
    win::capacity(name, device_id)
}

#[cfg(not(windows))]
pub fn capacity(_name: &str, _device_id: &str) -> Option<(u64, u64)> { None }

/// Where a device object is staged before ZenFile opens it.
pub fn staging_dir() -> PathBuf {
    std::env::temp_dir().join("ZenFileDeviceView")
        .join(format!("{}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_dir_is_process_scoped() {
        let d = staging_dir();
        assert!(d.to_string_lossy().contains("ZenFileDeviceView"));
        assert!(d.to_string_lossy().contains(&std::process::id().to_string()));
    }

    /// 手写 IShellFolder / IEnumIDList vtable 的槽位一旦写错就会直接崩进程，
    /// 所以用一个必定存在的 Shell 命名空间根（此电脑）真实跑一遍全链路：
    /// CoInitialize -> SHParseDisplayName -> BindToObject -> EnumObjects
    /// -> GetDisplayNameOf/StrRetToBufW -> GetAttributesOf -> Release。
    #[cfg(windows)]
    #[test]
    fn shell_namespace_enumeration_works_on_a_known_root() {
        let items = win::list(
            "", "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", "")
            .expect("此电脑命名空间必须可枚举");
        assert!(!items.is_empty(), "此电脑至少应有盘符或快捷文件夹");
        assert!(items.iter().any(|i| i.is_dir), "应有文件夹类条目");
        assert!(items.iter().all(|i| !i.name.is_empty()), "条目名不得为空");
    }

    /// 无效设备 ID 必须干净地返回错误，不能 panic 或泄漏 COM 对象。
    #[cfg(windows)]
    #[test]
    fn invalid_device_id_returns_an_error() {
        let r = list("不存在的设备", "::{NOT-A-REAL-DEVICE}", "");
        assert!(r.is_err(), "{r:?}");
    }

    /// 本机连着 MTP 手机时确认容量可读；没设备时跳过，不产生假失败。
    #[cfg(windows)]
    #[test]
    fn portable_capacity_is_readable_when_a_phone_is_connected() {
        let devices = crate::devices::enumerate_portable_for_test();
        if devices.is_empty() { return; }
        let mut ok = 0;
        for (id, name) in &devices {
            if let Some((total, free)) = capacity(name, id) {
                assert!(total > 0 && free <= total, "容量数值必须自洽");
                ok += 1;
            }
        }
        assert!(ok > 0, "已连接的手机应至少有一台能读出存储容量");
    }
}

#[cfg(all(test, windows))]
mod live_device_test {
    use super::*;

    /// 本机连着 MTP 手机时，用真实 WPD ID 跑一次枚举，确认
    /// SHParseDisplayName 能解析设备 ID、且设备根目录可被读取。
    /// 没有设备时自动跳过，避免在无手机机器上产生假失败。
    #[test]
    fn enumerate_a_connected_mtp_device_if_present() {
        // 与 UI 用同一份合并列表：COM 枚举在某些主机上返回空，设备其实
        // 是 SetupAPI 发现的，对应的 ID 是设备接口路径而非 PnP ID。
        let devices = crate::devices::enumerate_portable_for_test();
        if devices.is_empty() { println!("[mtp] no device found - skipped"); return; }
        println!("[mtp] {} device(s) discovered", devices.len());
        let mut resolved = 0usize;
        for (id, name) in &devices {
            println!("[mtp] id = {id}");
            match list(name, id, "") {
                Ok(items) => {
                    resolved += 1;
                    println!("[mtp] {name}: OK, {} items", items.len());
                    assert!(items.iter().all(|i| !i.name.is_empty()));
                    // 根目录通常只有「内部存储设备」，必须能继续下钻。
                    if let Some(dir) = items.iter().find(|i| i.is_dir) {
                        match list(name, id, &dir.name) {
                            Ok(inner) => println!(
                                "[mtp] {}/{}: {} items", name, dir.name, inner.len()),
                            Err(e) => println!(
                                "[mtp] {}/{}: refused -> {e}", name, dir.name),
                        }
                    }
                }
                Err(e) => println!("[mtp] {name}: refused -> {e}"),
            }
        }
        // 至少有一台设备（本机 Xiaomi 17 状态 OK）必须能被 Shell 解析，
        // 否则说明 ID 格式选错了，ZenFile 里会全部显示「无法定位」。
        assert!(resolved > 0,
            "没有任何设备 ID 能被 Shell 命名空间解析，检查 ID 来源");
    }
}

//! Wi-Fi 可用网络：WLAN API 枚举放后台线程，UI 只读快照。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// 采样间隔：一次枚举几十毫秒，每秒刷新够用。
const SAMPLE_MS: u64 = 1_000;

/// 一个可用热点；信号是 WLAN 报告的 0-100 质量值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiAp {
    pub ssid: String,
    pub signal: u32,
    pub secure: bool,
    pub connected: bool,
}

/// SSID 是原始字节串，按 UTF-8 解释并截掉结尾 0。
pub fn ssid_text(raw: &[u8]) -> String {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_owned()
}

/// 同 SSID 只留信号最强的一条，按信号降序排列；空 SSID 丢弃。
pub fn rank_aps(list: Vec<WifiAp>) -> Vec<WifiAp> {
    let mut out: Vec<WifiAp> = Vec::with_capacity(list.len());
    for ap in list {
        if ap.ssid.is_empty() { continue; }
        match out.iter_mut().find(|o| o.ssid == ap.ssid) {
            Some(o) => {
                o.connected |= ap.connected;
                o.secure |= ap.secure;
                if ap.signal > o.signal { o.signal = ap.signal; }
            }
            None => out.push(ap),
        }
    }
    // 信号相同按名字排，避免每次采样顺序抖动。
    out.sort_by(|a, b| b.signal.cmp(&a.signal).then_with(|| a.ssid.cmp(&b.ssid)));
    out
}

fn slot() -> &'static Mutex<Vec<WifiAp>> {
    static S: OnceLock<Mutex<Vec<WifiAp>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

fn hint_slot() -> &'static Mutex<Option<String>> {
    static S: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// 当前可用网络快照；后台线程还没采到时为空。
pub fn wifi_snapshot() -> Vec<WifiAp> {
    slot().lock().map(|g| g.clone()).unwrap_or_default()
}

/// 取走连接动作的结果提示（只取一次）。
pub fn take_hint() -> Option<String> {
    hint_slot().lock().ok().and_then(|mut g| g.take())
}

/// 枚举要开 WLAN 句柄并做一次扫描，绝不能落在 UI 线程上。
pub fn start_worker() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) { return; }
    let _ = std::thread::Builder::new().name("zf-tray-wifi-list".into()).spawn(|| loop {
        let list = wifi_networks();
        if let Ok(mut g) = slot().lock() {
            if *g != list { *g = list; }
        }
        std::thread::sleep(Duration::from_millis(SAMPLE_MS));
    });
}

/// 连接请求放后台线程：`WlanConnect` 会走驱动，不能卡住绘制。
pub fn request_connect(ssid: &str) {
    let name = ssid.to_owned();
    let _ = std::thread::Builder::new().name("zf-tray-wifi-join".into()).spawn(move || {
        let msg = match connect_now(&name) {
            Ok(()) => format!("正在连接 {name}"),
            Err(e) => format!("{name}：{e}"),
        };
        if let Ok(mut g) = hint_slot().lock() { *g = Some(msg); }
    });
}

#[cfg(windows)]
fn wide_text(raw: &[u16]) -> String {
    let end = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..end])
}

#[cfg(windows)]
pub fn wifi_networks() -> Vec<WifiAp> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle,
        WLAN_INTERFACE_INFO_LIST,
    };
    let mut out = Vec::new();
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = std::ptr::null_mut();
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0 {
            return out;
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) == 0 && !list.is_null() {
            let n = (*list).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            for info in infos {
                read_interface(handle, &info.InterfaceGuid, &mut out);
            }
            WlanFreeMemory(list as *const _);
        }
        WlanCloseHandle(handle, std::ptr::null());
    }
    rank_aps(out)
}

/// 单个无线网卡的可用网络列表；失败什么都不加。
#[cfg(windows)]
unsafe fn read_interface(handle: windows_sys::Win32::Foundation::HANDLE,
                         guid: &windows_sys::core::GUID, out: &mut Vec<WifiAp>) {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WlanFreeMemory, WlanGetAvailableNetworkList, DOT11_AUTH_ALGO_80211_OPEN,
        WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_ADHOC_PROFILES,
        WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES, WLAN_AVAILABLE_NETWORK_LIST,
    };
    let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
    let flags = WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_ADHOC_PROFILES
        | WLAN_AVAILABLE_NETWORK_INCLUDE_ALL_MANUAL_HIDDEN_PROFILES;
    if WlanGetAvailableNetworkList(handle, guid, flags, std::ptr::null(), &mut list) != 0
        || list.is_null() {
        return;
    }
    let n = (*list).dwNumberOfItems as usize;
    let rows = std::slice::from_raw_parts((*list).Network.as_ptr(), n);
    for row in rows {
        let len = (row.dot11Ssid.uSSIDLength as usize).min(row.dot11Ssid.ucSSID.len());
        let ssid = ssid_text(&row.dot11Ssid.ucSSID[..len]);
        if ssid.is_empty() { continue; }
        out.push(WifiAp {
            ssid,
            signal: row.wlanSignalQuality.min(100),
            secure: row.bSecurityEnabled != 0
                || row.dot11DefaultAuthAlgorithm != DOT11_AUTH_ALGO_80211_OPEN,
            connected: row.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
        });
    }
    WlanFreeMemory(list as *const _);
}

#[cfg(not(windows))]
pub fn wifi_networks() -> Vec<WifiAp> { Vec::new() }

/// 用系统配置里的同名 profile 连接；没有配置就明确回报，不静默失败。
#[cfg(windows)]
fn connect_now(ssid: &str) -> Result<(), &'static str> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        dot11_BSS_type_infrastructure, wlan_connection_mode_profile, WlanCloseHandle,
        WlanConnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetProfileList, WlanOpenHandle,
        WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST, WLAN_PROFILE_INFO_LIST,
    };
    unsafe {
        let mut negotiated = 0u32;
        let mut handle = std::ptr::null_mut();
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0 {
            return Err("无线服务不可用");
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) != 0
            || list.is_null() || (*list).dwNumberOfItems == 0 {
            if !list.is_null() { WlanFreeMemory(list as *const _); }
            WlanCloseHandle(handle, std::ptr::null());
            return Err("没有无线网卡");
        }
        let guid = *(*list).InterfaceInfo.as_ptr();
        let guid = guid.InterfaceGuid;
        WlanFreeMemory(list as *const _);

        let mut profiles: *mut WLAN_PROFILE_INFO_LIST = std::ptr::null_mut();
        let mut has_profile = false;
        if WlanGetProfileList(handle, &guid, std::ptr::null(), &mut profiles) == 0
            && !profiles.is_null() {
            let n = (*profiles).dwNumberOfItems as usize;
            let rows = std::slice::from_raw_parts((*profiles).ProfileInfo.as_ptr(), n);
            has_profile = rows.iter().any(|p| wide_text(&p.strProfileName) == ssid);
            WlanFreeMemory(profiles as *const _);
        }
        if !has_profile {
            WlanCloseHandle(handle, std::ptr::null());
            return Err("需要先在系统设置中创建配置");
        }

        let profile = crate::shellmode::wide(ssid);
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: profile.as_ptr(),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: 0,
        };
        let rc = WlanConnect(handle, &guid, &params, std::ptr::null());
        WlanCloseHandle(handle, std::ptr::null());
        if rc == 0 { Ok(()) } else { Err("连接请求失败") }
    }
}

#[cfg(not(windows))]
fn connect_now(_ssid: &str) -> Result<(), &'static str> { Err("系统不支持无线连接") }

#[cfg(test)]
mod tests {
    use super::*;

    fn ap(ssid: &str, signal: u32, secure: bool, connected: bool) -> WifiAp {
        WifiAp { ssid: ssid.into(), signal, secure, connected }
    }

    /// SSID 是定长字节缓冲：按长度截断、去掉结尾 0、非法 UTF-8 不 panic。
    #[test]
    fn ssid_bytes_decode_by_length() {
        assert_eq!(ssid_text(b"WLAN"), "WLAN");
        let mut raw = [0u8; 32];
        raw[..4].copy_from_slice(b"Home");
        assert_eq!(ssid_text(&raw), "Home", "结尾 0 必须截掉");
        assert_eq!(ssid_text(b""), "");
        assert_eq!(ssid_text(&[0xff, 0xfe]), "\u{fffd}\u{fffd}", "非法字节走替换字符");
        assert_eq!(ssid_text(b"  spaced  "), "spaced");
    }

    /// 同 SSID 只留最强信号，结果按信号降序，连接标记合并过来。
    #[test]
    fn same_ssid_keeps_the_strongest() {
        let ranked = rank_aps(vec![
            ap("B", 30, true, false),
            ap("A", 80, false, false),
            ap("A", 55, true, true),
            ap("A", 20, true, false),
            ap("", 99, false, false),
        ]);
        assert_eq!(ranked.len(), 2, "空 SSID 丢掉，同 SSID 归并");
        assert_eq!(ranked[0].ssid, "A");
        assert_eq!(ranked[0].signal, 80, "必须留信号最强的那条");
        assert!(ranked[0].connected, "弱信号副本的已连接标记要合并");
        assert!(ranked[0].secure, "加密标记要合并");
        assert_eq!(ranked[1].ssid, "B");
        assert!(ranked[0].signal >= ranked[1].signal, "必须降序");
    }

    /// 排序稳定：信号相同时按 SSID，采样多轮顺序不抖。
    #[test]
    fn ranking_is_stable_for_equal_signals() {
        let a = rank_aps(vec![ap("z", 50, false, false), ap("a", 50, false, false)]);
        let b = rank_aps(vec![ap("a", 50, false, false), ap("z", 50, false, false)]);
        assert_eq!(a, b);
        assert_eq!(a[0].ssid, "a");
    }

    /// 没有无线硬件 / 服务不可用时返回空表，绝不 panic，也不编数据。
    #[test]
    fn enumeration_degrades_without_panicking() {
        let list = wifi_networks();
        assert!(list.len() <= 128, "枚举结果异常膨胀：{}", list.len());
        for (i, ap) in list.iter().enumerate() {
            assert!(!ap.ssid.is_empty(), "第 {i} 条 SSID 为空");
            assert!(ap.signal <= 100, "第 {i} 条信号越界：{}", ap.signal);
            assert!(!list[..i].iter().any(|o| o.ssid == ap.ssid), "{} 重复", ap.ssid);
            if i > 0 { assert!(list[i - 1].signal >= ap.signal, "结果必须降序"); }
        }
    }

    /// 快照必须立刻返回：调用方在绘制线程，不能被枚举拖住。
    #[test]
    fn snapshot_never_blocks_the_caller() {
        start_worker();
        let t0 = std::time::Instant::now();
        let _ = wifi_snapshot();
        assert!(t0.elapsed() < Duration::from_millis(500), "读取快照阻塞");
    }
}

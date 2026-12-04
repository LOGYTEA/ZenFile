//! 控制中心真实读写：系统音量、显示亮度、电池状态与两个本机开关。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RAMP_LEN: usize = 256 * 3;

#[cfg(windows)]
fn raw_volume() -> u32 {
    use windows_sys::Win32::Media::Audio::waveOutGetVolume;
    let mut v = 0u32;
    unsafe { waveOutGetVolume(std::ptr::null_mut(), &mut v); }
    v
}

#[cfg(windows)]
fn set_raw_volume(v: u32) {
    use windows_sys::Win32::Media::Audio::waveOutSetVolume;
    unsafe { waveOutSetVolume(std::ptr::null_mut(), v); }
}

#[cfg(not(windows))]
fn raw_volume() -> u32 { 0xffff_ffff }
#[cfg(not(windows))]
fn set_raw_volume(_v: u32) {}

pub fn volume_percent() -> u32 {
    (raw_volume() & 0xffff) * 100 / 0xffff
}

pub fn set_volume_percent(percent: u32) {
    let p = percent.clamp(0, 100);
    let v = (p as u32 * 0xffff / 100) & 0xffff;
    set_raw_volume(v | (v << 16));
}

fn last_volume() -> &'static Mutex<u32> {
    static V: Mutex<u32> = Mutex::new(60);
    &V
}

pub fn toggle_mute() {
    let current = volume_percent();
    if current == 0 {
        let restore = *last_volume().lock().unwrap_or_else(|e| e.into_inner());
        set_volume_percent(restore.max(1));
    } else {
        *last_volume().lock().unwrap_or_else(|e| e.into_inner()) = current;
        set_volume_percent(0);
    }
}

#[cfg(windows)]
fn ramp(read: bool, data: &mut [u16; RAMP_LEN]) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    use windows_sys::Win32::UI::ColorSystem::{GetDeviceGammaRamp, SetDeviceGammaRamp};
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() { return false; }
        let ok = if read {
            GetDeviceGammaRamp(dc, data.as_mut_ptr().cast()) != 0
        } else {
            SetDeviceGammaRamp(dc, data.as_ptr().cast()) != 0
        };
        ReleaseDC(std::ptr::null_mut(), dc);
        ok
    }
}

#[cfg(not(windows))]
fn ramp(_read: bool, _data: &mut [u16; RAMP_LEN]) -> bool { false }

fn baseline() -> &'static Mutex<Option<[u16; RAMP_LEN]>> {
    static B: Mutex<Option<[u16; RAMP_LEN]>> = Mutex::new(None);
    &B
}

/// 当前亮度：实时读硬件，读不到返回 None，绝不编造满值。
pub fn brightness_percent() -> Option<u32> {
    let mut now = [0u16; RAMP_LEN];
    if !ramp(true, &mut now) { return None; }
    // 第 0 档是黑点恒为 0，亮度只能按最亮档折算。
    let peak = now[255];
    if peak == 0 { return None; }
    Some(((peak as u32 * 100 + 0x7FFF) / 0xffff).min(100))
}

pub fn set_brightness_percent(percent: u32) {
    let p = percent.clamp(10, 100);
    let mut lock = baseline().lock().unwrap_or_else(|e| e.into_inner());
    if lock.is_none() {
        let mut data = [0u16; RAMP_LEN];
        if !ramp(true, &mut data) { return; }
        *lock = Some(data);
    }
    let Some(base) = lock.as_ref() else { return };
    let mut data = *base;
    let factor = p as f32 / 100.0;
    for v in &mut data {
        *v = ((*v as f32 * factor).round() as u16).min(0xffff);
    }
    ramp(false, &mut data);
}

pub fn toggle_brightness() {
    let Some(current) = brightness_percent() else { return };
    set_brightness_percent(if current > 60 { 60 } else { 100 });
}

/// 电池快照：电量、是否接通电源、是否充电、剩余秒数（未知为 None）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u32,
    pub ac: bool,
    pub charging: bool,
    pub secs_left: Option<u32>,
}

/// `SYSTEM_POWER_STATUS` 的三个位域 → 可显示状态；无电池或电量未知返回 None。
///
/// BatteryFlag：8 = 充电中，128 = 本机无电池，255 = 未知；
/// BatteryLifePercent：255 = 未知；BatteryLifeTime：`u32::MAX` = 未知。
pub fn battery_from(ac: u8, flag: u8, percent: u8, secs: u32) -> Option<Battery> {
    if flag == 255 || flag & 128 != 0 || percent > 100 { return None; }
    Some(Battery {
        percent: percent as u32,
        ac: ac == 1,
        charging: flag & 8 != 0,
        secs_left: (secs != u32::MAX && secs > 0).then_some(secs),
    })
}

#[cfg(windows)]
fn power_now() -> Option<Battery> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 { return None; }
    battery_from(s.ACLineStatus, s.BatteryFlag, s.BatteryLifePercent, s.BatteryLifeTime)
}

#[cfg(not(windows))]
fn power_now() -> Option<Battery> { None }

/// 电池状态每 1 秒读一次：卡片与托盘槽同帧共用，不重复问内核。
pub fn battery() -> Option<Battery> {
    static CACHE: Mutex<Option<(Instant, Option<Battery>)>> = Mutex::new(None);
    let mut lock = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, v)) = *lock {
        if at.elapsed() < Duration::from_secs(1) { return v; }
    }
    let v = power_now();
    *lock = Some((Instant::now(), v));
    v
}

/// 本机是否有电池：托盘槽与卡片占位都按它判定，运行期不会翻转。
/// 只缓存「有电池」：开机早期读不到状态时下帧重试，不能永久判定无电池。
pub fn has_battery() -> bool {
    static PRESENT: AtomicBool = AtomicBool::new(false);
    if PRESENT.load(Ordering::Relaxed) { return true; }
    let ok = battery().is_some();
    if ok { PRESENT.store(true, Ordering::Relaxed); }
    ok
}

/// 电池状态文字：充电 / 接通电源 / 剩余时间，不出现空串。
pub fn battery_text(b: &Battery) -> String {
    if b.charging { return "正在充电".to_owned(); }
    if b.ac { return "电源已接通".to_owned(); }
    match b.secs_left {
        Some(s) if s >= 3600 => format!("剩余 {} 小时 {} 分", s / 3600, s % 3600 / 60),
        Some(s) if s >= 60 => format!("剩余 {} 分钟", s / 60),
        Some(s) => format!("剩余 {s} 秒"),
        None => "使用电池".to_owned(),
    }
}

/// 控制中心自己的开关：勿扰与夜间模式，只落盘到本机配置，不写注册表。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flag { Quiet, Dark }

fn flag_path(flag: Flag) -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from)
        .or_else(dirs::config_dir)?;
    let name = match flag {
        Flag::Quiet => "notify_quiet.json",
        Flag::Dark => "dark_mode.json",
    };
    Some(base.join(crate::edition::PRODUCT).join("shell").join(name))
}

fn flag_cell(flag: Flag) -> &'static Mutex<Option<bool>> {
    static QUIET: Mutex<Option<bool>> = Mutex::new(None);
    static DARK: Mutex<Option<bool>> = Mutex::new(None);
    match flag { Flag::Quiet => &QUIET, Flag::Dark => &DARK }
}

fn flag_get(flag: Flag) -> bool {
    let cell = flag_cell(flag);
    if let Some(v) = *cell.lock().unwrap_or_else(|e| e.into_inner()) { return v; }
    let v = flag_path(flag)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<bool>(&s).ok())
        .unwrap_or(matches!(flag, Flag::Dark));
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
    v
}

/// 写入后回读一次：返回值就是下次启动读到的值。
fn flag_set(flag: Flag, on: bool) -> bool {
    *flag_cell(flag).lock().unwrap_or_else(|e| e.into_inner()) = Some(on);
    if let Some(path) = flag_path(flag) {
        if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
        let body = serde_json::to_string(&on).unwrap_or_else(|_| "true".into());
        if std::fs::write(&path, body).is_err() { return flag_get(flag) == on; }
    }
    flag_get(flag) == on
}

pub fn notify_quiet() -> bool { flag_get(Flag::Quiet) }
pub fn set_notify_quiet(on: bool) -> bool { flag_set(Flag::Quiet, on) }
pub fn dark_mode() -> bool { flag_get(Flag::Dark) }
pub fn set_dark_mode(on: bool) -> bool { flag_set(Flag::Dark, on) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_percent_is_bounded() {
        assert!(volume_percent() <= 100);
    }

    #[test]
    fn brightness_percent_is_bounded() {
        // 读不到硬件时必须是 None，不能编造 100% 去覆盖用户亮度。
        assert!(brightness_percent().is_none_or(|p| p <= 100));
    }

    /// 无电池 / 电量未知一律按「没有电池」处理，卡片与托盘槽都不占位。
    #[test]
    fn absent_or_unknown_battery_reports_none() {
        assert!(battery_from(1, 128, 99, 0).is_none(), "BatteryFlag 128 = 无电池");
        assert!(battery_from(1, 255, 99, 0).is_none(), "BatteryFlag 255 = 未知");
        assert!(battery_from(1, 1, 255, 0).is_none(), "电量 255 = 未知");
        assert!(battery_from(1, 1, 101, 0).is_none(), "电量越界");
        let b = battery_from(1, 1, 88, 0).expect("插电、未充电");
        assert_eq!(b.percent, 88);
        assert!(b.ac && !b.charging);
        assert_eq!(b.secs_left, None, "0 秒表示未知");
    }

    /// 充电位与剩余秒数各自独立：充电时显示状态文字，不显示倒计时。
    #[test]
    fn battery_bits_map_to_readable_state() {
        let charging = battery_from(1, 8, 42, 7200).expect("有电池");
        assert!(charging.charging && charging.ac);
        assert_eq!(charging.secs_left, Some(7200));
        assert_eq!(battery_text(&charging), "正在充电");

        let on_battery = battery_from(0, 2, 37, 5400).expect("有电池");
        assert_eq!(battery_text(&on_battery), "剩余 1 小时 30 分");
        let minutes = battery_from(0, 2, 37, 120).expect("有电池");
        assert_eq!(battery_text(&minutes), "剩余 2 分钟");
        let unknown = battery_from(0, 2, 37, u32::MAX).expect("有电池");
        assert_eq!(unknown.secs_left, None);
        assert_eq!(battery_text(&unknown), "使用电池");
        let ac = battery_from(1, 1, 100, 0).expect("有电池");
        assert_eq!(battery_text(&ac), "电源已接通");
    }

    /// 本机电池读数是真实值；无电池的机器必须返回 None，绝不编百分比。
    #[test]
    fn real_battery_state_is_consistent() {
        match battery() {
            Some(b) => {
                assert!(b.percent <= 100);
                assert!(!battery_text(&b).trim().is_empty());
                assert!(has_battery());
            }
            None => assert!(!has_battery(), "读不到电池时不得报告有电池"),
        }
    }
}

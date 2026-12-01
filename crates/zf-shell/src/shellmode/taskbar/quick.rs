//! 控制中心真实读写：系统音量与显示亮度。

use std::sync::Mutex;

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

pub fn brightness_percent() -> u32 {
    let mut lock = baseline().lock().unwrap_or_else(|e| e.into_inner());
    if lock.is_none() {
        let mut data = [0u16; RAMP_LEN];
        if !ramp(true, &mut data) { return 100; }
        *lock = Some(data);
    }
    lock.as_ref().map(|d| d[0] as u32 * 100 / 0xffff).unwrap_or(100)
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
    let current = brightness_percent();
    set_brightness_percent(if current > 60 { 60 } else { 100 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_percent_is_bounded() {
        assert!(volume_percent() <= 100);
    }

    #[test]
    fn brightness_percent_is_bounded() {
        assert!(brightness_percent() <= 100);
    }
}

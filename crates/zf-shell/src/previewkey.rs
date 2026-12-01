//! 预览触发键的编解码。
//!
//! 配置要能 `Copy` + serde，所以按键存成一个 `u8`：`0` = 未设置，`1..=32`
//! 是键盘键，`>=100` 是鼠标键。这里只放纯函数，UI 与 App 都能用。

use egui::{Key, PointerButton};

pub const OFF: u8 = 0;

/// 鼠标键编码起点。
const MOUSE_BASE: u8 = 100;
const MOUSE_MIDDLE: u8 = MOUSE_BASE;
const MOUSE_EXTRA1: u8 = MOUSE_BASE + 1;
const MOUSE_EXTRA2: u8 = MOUSE_BASE + 2;

/// 可绑定的键盘键。空格是最顺手的「预览一下」，其余是常见空闲键。
const KEYS: &[(u8, Key, &str)] = &[
    (1, Key::Space, "空格"),
    (2, Key::F2, "F2"),
    (3, Key::F3, "F3"),
    (4, Key::F4, "F4"),
    (5, Key::F5, "F5"),
    (6, Key::F6, "F6"),
    (7, Key::F7, "F7"),
    (8, Key::F8, "F8"),
    (9, Key::Enter, "回车"),
    (10, Key::Backtick, "`"),
    (11, Key::P, "P"),
    (12, Key::Q, "Q"),
    (13, Key::V, "V"),
    (14, Key::E, "E"),
];

pub fn label(code: u8) -> &'static str {
    if code == OFF { return "未设置"; }
    if let Some((_, _, name)) = KEYS.iter().find(|(c, _, _)| *c == code) {
        return name;
    }
    match code {
        MOUSE_MIDDLE => "鼠标中键",
        MOUSE_EXTRA1 => "鼠标侧键 1",
        MOUSE_EXTRA2 => "鼠标侧键 2",
        _ => "未设置",
    }
}

/// 这个键码对应哪个 egui 键盘键（鼠标键返回 `None`）。
pub fn egui_key(code: u8) -> Option<Key> {
    KEYS.iter().find(|(c, _, _)| *c == code).map(|(_, k, _)| *k)
}

/// 这个键码对应哪个鼠标键。
pub fn egui_button(code: u8) -> Option<PointerButton> {
    match code {
        MOUSE_MIDDLE => Some(PointerButton::Middle),
        MOUSE_EXTRA1 => Some(PointerButton::Extra1),
        MOUSE_EXTRA2 => Some(PointerButton::Extra2),
        _ => None,
    }
}

pub fn code_for_key(k: Key) -> Option<u8> {
    KEYS.iter().find(|(_, key, _)| *key == k).map(|(c, _, _)| *c)
}

/// 只接受中键与两个侧键：左键是「打开」，右键是菜单，不能被抢。
pub fn code_for_button(b: PointerButton) -> Option<u8> {
    match b {
        PointerButton::Middle => Some(MOUSE_MIDDLE),
        PointerButton::Extra1 => Some(MOUSE_EXTRA1),
        PointerButton::Extra2 => Some(MOUSE_EXTRA2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for (code, key, name) in KEYS {
            assert_eq!(egui_key(*code), Some(*key));
            assert_eq!(code_for_key(*key), Some(*code));
            assert!(!name.is_empty());
            assert_eq!(super::label(*code), *name);
        }
        for b in [PointerButton::Middle, PointerButton::Extra1, PointerButton::Extra2] {
            let code = code_for_button(b).expect("鼠标键要能绑定");
            assert_eq!(egui_button(code), Some(b));
            assert_ne!(label(code), "未设置");
        }
        // 左右键不能绑：那是打开与菜单。
        assert_eq!(code_for_button(PointerButton::Primary), None);
        assert_eq!(code_for_button(PointerButton::Secondary), None);
        assert_eq!(label(OFF), "未设置");
        assert_eq!(egui_key(OFF), None);
    }
}

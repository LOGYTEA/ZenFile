//! Remappable keyboard shortcuts.
//!
//! A command table (id + label + group + default chord) is the single source of
//! truth for both dispatch and the settings page. Bindings are persisted as
//! `(command id, canonical chord)` pairs in state.json, so an unknown or
//! damaged entry simply falls back to the default instead of breaking input.
//!
//! All judgements happen on key RELEASE, matching the rest of the shell.

use egui::{Event, Key};

/// Every remappable shell command. The discriminant is also the index into
/// `Shortcuts::binds`, and is what the UI passes through `Action`s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cmd {
    NewTab,
    NewWindow,
    DuplicateTab,
    DetachTab,
    CloseTab,
    CloseOtherTabs,
    CloseRightTabs,
    NextTab,
    PrevTab,
    RefreshTab,

    Back,
    Forward,
    Up,
    FocusAddress,
    FocusSearch,
    OpenSelected,

    SelectAll,
    CopySel,
    CutSel,
    Paste,
    ShowProperties,
    DeleteSel,
    RenameStart,
    Refresh,
    NewFolder,
    CopyPath,
    OpenWith,

    ToggleHidden,
    ToggleProtected,
    OpenSettings,
    ViewDetails,
    ViewList,
    ViewIcons,
    TogglePreview,
    Quit,
}

impl Cmd {
    pub const ALL: &'static [Cmd] = &[
        Cmd::NewTab, Cmd::NewWindow, Cmd::DuplicateTab, Cmd::DetachTab,
        Cmd::CloseTab, Cmd::CloseOtherTabs, Cmd::CloseRightTabs,
        Cmd::NextTab, Cmd::PrevTab, Cmd::RefreshTab,
        Cmd::Back, Cmd::Forward, Cmd::Up, Cmd::FocusAddress,
        Cmd::FocusSearch, Cmd::OpenSelected,
        Cmd::SelectAll, Cmd::CopySel, Cmd::CutSel, Cmd::Paste, Cmd::ShowProperties,
        Cmd::DeleteSel, Cmd::RenameStart, Cmd::Refresh, Cmd::NewFolder, Cmd::CopyPath,
        Cmd::OpenWith, Cmd::ToggleHidden, Cmd::ToggleProtected, Cmd::OpenSettings,
        Cmd::ViewDetails, Cmd::ViewList, Cmd::ViewIcons, Cmd::TogglePreview, Cmd::Quit,
    ];

    /// Stable position in `ALL`; never relies on enum discriminants.
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Option<Cmd> { Self::ALL.get(i).copied() }

    pub fn id(self) -> &'static str {
        match self {
            Cmd::NewTab => "new_tab",
            Cmd::NewWindow => "new_window",
            Cmd::DuplicateTab => "duplicate_tab",
            Cmd::DetachTab => "detach_tab",
            Cmd::CloseTab => "close_tab",
            Cmd::CloseOtherTabs => "close_other_tabs",
            Cmd::CloseRightTabs => "close_right_tabs",
            Cmd::NextTab => "next_tab",
            Cmd::PrevTab => "prev_tab",
            Cmd::RefreshTab => "refresh_tab",
            Cmd::Back => "back",
            Cmd::Forward => "forward",
            Cmd::Up => "up",
            Cmd::FocusAddress => "focus_address",
            Cmd::FocusSearch => "focus_search",
            Cmd::OpenSelected => "open_selected",
            Cmd::SelectAll => "select_all",
            Cmd::CopySel => "copy_sel",
            Cmd::CutSel => "cut_sel",
            Cmd::Paste => "paste",
            Cmd::ShowProperties => "show_properties",
            Cmd::DeleteSel => "delete_sel",
            Cmd::RenameStart => "rename_start",
            Cmd::Refresh => "refresh",
            Cmd::NewFolder => "new_folder",
            Cmd::CopyPath => "copy_path",
            Cmd::OpenWith => "open_with",
            Cmd::ToggleHidden => "toggle_hidden",
            Cmd::ToggleProtected => "toggle_protected",
            Cmd::OpenSettings => "open_settings",
            Cmd::ViewDetails => "view_details",
            Cmd::ViewList => "view_list",
            Cmd::ViewIcons => "view_icons",
            Cmd::TogglePreview => "toggle_preview",
            Cmd::Quit => "quit",
        }
    }

    pub fn from_id(s: &str) -> Option<Cmd> {
        Self::ALL.iter().copied().find(|c| c.id() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Cmd::NewTab => "新建标签页",
            Cmd::NewWindow => "新建窗口",
            Cmd::DuplicateTab => "复制当前标签页",
            Cmd::DetachTab => "标签页移至新窗口",
            Cmd::CloseTab => "关闭当前标签页",
            Cmd::CloseOtherTabs => "关闭其他标签页",
            Cmd::CloseRightTabs => "关闭右侧标签页",
            Cmd::NextTab => "下一个标签页",
            Cmd::PrevTab => "上一个标签页",
            Cmd::RefreshTab => "重新加载当前标签页",
            Cmd::Back => "后退",
            Cmd::Forward => "前进",
            Cmd::Up => "向上一级",
            Cmd::FocusAddress => "定位到地址栏",
            Cmd::FocusSearch => "定位到搜索框",
            Cmd::OpenSelected => "打开选中项",
            Cmd::SelectAll => "全选",
            Cmd::CopySel => "复制",
            Cmd::CutSel => "剪切",
            Cmd::Paste => "粘贴",
            Cmd::ShowProperties => "属性",
            Cmd::DeleteSel => "删除到回收站",
            Cmd::RenameStart => "重命名",
            Cmd::Refresh => "刷新",
            Cmd::NewFolder => "新建文件夹",
            Cmd::CopyPath => "复制路径",
            Cmd::OpenWith => "打开方式",
            Cmd::ToggleHidden => "显示隐藏的项目",
            Cmd::ToggleProtected => "显示受保护的隐藏文件",
            Cmd::OpenSettings => "打开设置",
            Cmd::ViewDetails => "详细信息视图",
            Cmd::ViewList => "列表视图",
            Cmd::ViewIcons => "大图标视图",
            Cmd::TogglePreview => "显示/隐藏预览窗格",
            Cmd::Quit => "退出 ZenFile",
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            Cmd::NewTab | Cmd::NewWindow | Cmd::DuplicateTab | Cmd::DetachTab
            | Cmd::CloseTab | Cmd::CloseOtherTabs | Cmd::CloseRightTabs
            | Cmd::NextTab | Cmd::PrevTab | Cmd::RefreshTab => "标签页",
            Cmd::Back | Cmd::Forward | Cmd::Up | Cmd::FocusAddress
            | Cmd::FocusSearch | Cmd::OpenSelected => "导航",
            Cmd::SelectAll | Cmd::CopySel | Cmd::CutSel | Cmd::Paste | Cmd::DeleteSel
            | Cmd::RenameStart | Cmd::Refresh | Cmd::NewFolder | Cmd::CopyPath
            | Cmd::OpenWith | Cmd::ShowProperties => "文件操作",
            Cmd::ToggleHidden | Cmd::ToggleProtected | Cmd::OpenSettings | Cmd::ViewDetails
            | Cmd::ViewList | Cmd::ViewIcons | Cmd::TogglePreview | Cmd::Quit => "视图与系统",
        }
    }

    /// Empty string means "unassigned" - the command stays visible but inert.
    pub fn default_chord(self) -> &'static str {
        match self {
            Cmd::NewTab => "Ctrl+T",
            Cmd::NewWindow => "Ctrl+N",
            Cmd::DuplicateTab => "Ctrl+Shift+D",
            Cmd::DetachTab => "Ctrl+Shift+X",
            Cmd::CloseTab => "Ctrl+W",
            Cmd::CloseOtherTabs => "Ctrl+Shift+W",
            Cmd::CloseRightTabs => "",
            Cmd::NextTab => "Ctrl+Tab",
            Cmd::PrevTab => "Ctrl+Shift+Tab",
            Cmd::RefreshTab => "Ctrl+R",
            Cmd::Back => "Alt+Left",
            Cmd::Forward => "Alt+Right",
            Cmd::Up => "Alt+Up",
            Cmd::FocusAddress => "Ctrl+L",
            Cmd::FocusSearch => "Ctrl+F",
            Cmd::OpenSelected => "Enter",
            Cmd::SelectAll => "Ctrl+A",
            Cmd::CopySel => "Ctrl+C",
            Cmd::CutSel => "Ctrl+X",
            Cmd::Paste => "Ctrl+V",
            Cmd::DeleteSel => "Ctrl+D",
            Cmd::ShowProperties => "Alt+Enter",
            Cmd::RenameStart => "F2",
            Cmd::Refresh => "F5",
            Cmd::NewFolder => "Ctrl+Shift+N",
            Cmd::CopyPath => "Ctrl+Shift+C",
            Cmd::OpenWith => "Ctrl+Shift+O",
            Cmd::ToggleHidden => "Ctrl+H",
            Cmd::ToggleProtected => "",
            Cmd::OpenSettings => "Ctrl+Comma",
            // Alt+digit, not Ctrl+Shift+digit: with Shift, winit reports the
            // shifted glyph (e.g. "!") instead of the physical digit key.
            Cmd::ViewDetails => "Alt+1",
            Cmd::ViewList => "Alt+2",
            Cmd::ViewIcons => "Alt+3",
            Cmd::TogglePreview => "Alt+P",
            Cmd::Quit => "Ctrl+Q",
        }
    }
}

/// A single chord. `Key` is stored as its canonical egui name so that the
/// persisted JSON is human-readable and needs no serde feature on egui.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Binding {
    pub fn new(key: Key, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self { ctrl, shift, alt, key }
    }

    /// Canonical, round-trippable representation written to state.json.
    pub fn chord(self) -> String {
        let mut s = String::new();
        if self.ctrl { s.push_str("Ctrl+"); }
        if self.shift { s.push_str("Shift+"); }
        if self.alt { s.push_str("Alt+"); }
        s.push_str(self.key.name());
        s
    }

    /// One display token per physical key. Callers that render keyboard-cap
    /// chips need the tokens separately; splitting `label()` on '+' would
    /// corrupt the "+" key itself.
    pub fn parts(self) -> Vec<String> {
        let mut parts = Vec::with_capacity(4);
        if self.ctrl { parts.push("Ctrl".to_string()); }
        if self.shift { parts.push("Shift".to_string()); }
        if self.alt { parts.push("Alt".to_string()); }
        parts.push(key_label(self.key));
        parts
    }

    /// Compact display form used in menus and the settings key chips.
    pub fn label(self) -> String { self.parts().join("+") }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() { return None; }
        let bits: Vec<&str> = s.split('+').collect();
        let (key_name, mods) = bits.split_last()?;
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        for m in mods {
            match m.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "shift" => shift = true,
                "alt" => alt = true,
                _ => return None,
            }
        }
        let key = Key::from_name(key_name.trim())
            .or_else(|| key_from_label(key_name.trim()))?;
        Some(Self { ctrl, shift, alt, key })
    }

    /// True when this chord belongs to the text field currently being edited.
    /// egui keeps `Memory::focused()` set after a click elsewhere, so a plain
    /// "is anything focused?" guard would silently kill every shell shortcut
    /// for the rest of the session. Window-level chords (Ctrl+T/W/N/L/F/…,
    /// Alt+arrows, function keys) must still be delivered; only real typing
    /// and the standard edit chords stay with the field.
    pub fn text_edit_conflict(self) -> bool {
        if self.ctrl && !self.shift && !self.alt {
            matches!(self.key, Key::A | Key::C | Key::X | Key::V | Key::Z | Key::Y)
        } else if !self.ctrl && !self.shift && !self.alt {
            let n = self.key.name();
            let is_fn = n.starts_with('F') && n[1..].bytes().all(|b| b.is_ascii_digit());
            !is_fn
        } else {
            false
        }
    }

    /// True when this chord was released this frame. Modifiers are read from
    /// the event itself, not from `InputState::modifiers`: on Ctrl+W the user
    /// may let go of Ctrl first, and the frame-level value would already be
    /// stale by the time W is released.
    pub fn released_in(self, events: &[Event]) -> bool {
        events.iter().any(|e| match e {
            Event::Key { key, pressed: false, modifiers, .. } => {
                *key == self.key
                    && modifiers.ctrl == self.ctrl
                    && modifiers.shift == self.shift
                    && modifiers.alt == self.alt
            }
            _ => false,
        })
    }
}

/// Short labels for keys whose canonical names are verbose. Arrow glyphs are
/// deliberately avoided: the shipped CJK font is a locally generated subset
/// and does not contain U+2190..U+2193, so they would render as tofu boxes.
fn key_label(k: Key) -> String {
    let s = match k {
        Key::Delete => "Del", Key::Escape => "Esc",
        Key::Backspace => "Backspace",
        Key::Comma => ",", Key::Period => ".", Key::Minus => "-",
        Key::Plus => "+", Key::Equals => "=", Key::Semicolon => ";",
        Key::Quote => "'", Key::Slash => "/", Key::Backslash => "\\",
        Key::Colon => ":", Key::Questionmark => "?",
        Key::Exclamationmark => "!", Key::Pipe => "|",
        Key::OpenBracket => "[", Key::CloseBracket => "]",
        Key::OpenCurlyBracket => "{", Key::CloseCurlyBracket => "}",
        Key::Backtick => "`", Key::Space => "Space",
        _ => return k.name().to_string(),
    };
    s.to_string()
}

fn key_from_label(s: &str) -> Option<Key> {
    Some(match s {
        "←" | "Left" => Key::ArrowLeft,
        "→" | "Right" => Key::ArrowRight,
        "↑" | "Up" => Key::ArrowUp,
        "↓" | "Down" => Key::ArrowDown,
        "Del" => Key::Delete,
        "Esc" => Key::Escape,
        "," => Key::Comma,
        "." => Key::Period,
        "-" => Key::Minus,
        "+" => Key::Plus,
        "=" => Key::Equals,
        ";" => Key::Semicolon,
        "'" => Key::Quote,
        "/" => Key::Slash,
        "\\" => Key::Backslash,
        ":" => Key::Colon,
        "?" => Key::Questionmark,
        "!" => Key::Exclamationmark,
        "|" => Key::Pipe,
        "[" => Key::OpenBracket,
        "]" => Key::CloseBracket,
        "{" => Key::OpenCurlyBracket,
        "}" => Key::CloseCurlyBracket,
        "`" => Key::Backtick,
        _ => return None,
    })
}

/// Indexed by `Cmd as usize`; `None` means "unassigned".
pub struct Shortcuts {
    binds: Vec<Option<Binding>>,
}

impl Default for Shortcuts {
    fn default() -> Self { Self::defaults() }
}

impl Shortcuts {
    pub fn defaults() -> Self {
        let binds = Cmd::ALL.iter()
            .map(|c| Binding::parse(c.default_chord()))
            .collect();
        Self { binds }
    }

    /// Merge persisted pairs over the defaults. Invalid/unknown entries are
    /// ignored; a valid empty chord clears the binding.
    pub fn from_pairs(pairs: &[(String, String)]) -> Self {
        let mut s = Self::defaults();
        for (id, chord) in pairs {
            let Some(cmd) = Cmd::from_id(id) else { continue; };
            if cmd == Cmd::DeleteSel && chord == "Delete" { continue; }
            s.binds[cmd.index()] = if chord.is_empty() {
                None
            } else {
                Binding::parse(chord).or(s.binds[cmd.index()])
            };
        }
        s
    }

    pub fn to_pairs(&self) -> Vec<(String, String)> {
        Cmd::ALL.iter().map(|c| {
            let chord = self.get(*c).map(|b| b.chord()).unwrap_or_default();
            (c.id().to_string(), chord)
        }).collect()
    }

    pub fn get(&self, c: Cmd) -> Option<Binding> { self.binds.get(c.index()).copied().flatten() }

    /// Standard keys that remain available alongside the remappable primary binding.
    pub fn additional(c: Cmd) -> Option<Binding> {
        (c == Cmd::DeleteSel).then_some(Binding::new(Key::Delete, false, false, false))
    }

    /// Menu hint; empty string when the command has no binding.
    pub fn label(&self, c: Cmd) -> String {
        self.get(c).map(|b| b.label()).unwrap_or_default()
    }

    pub fn conflict(&self, b: Binding, except: Cmd) -> Option<Cmd> {
        Cmd::ALL.iter().copied()
            .find(|c| *c != except && (self.get(*c) == Some(b) || Self::additional(*c) == Some(b)))
    }

    /// Returns the conflicting command's label on failure.
    pub fn set(&mut self, c: Cmd, b: Option<Binding>) -> Result<(), String> {
        if let Some(b) = b {
            if let Some(other) = self.conflict(b, c) {
                return Err(format!("该组合键已被「{}」占用", other.label()));
            }
        }
        self.binds[c.index()] = b;
        Ok(())
    }

    pub fn reset(&mut self) { *self = Self::defaults(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Modifiers;

    fn key_event(key: Key, pressed: bool, ctrl: bool, shift: bool, alt: bool) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers { alt, ctrl, shift, mac_cmd: false, command: ctrl, },
        }
    }

    #[test]
    fn every_default_chord_parses_and_round_trips() {
        let s = Shortcuts::defaults();
        for cmd in Cmd::ALL {
            let chord = cmd.default_chord();
            if chord.is_empty() {
                assert!(s.get(*cmd).is_none(), "{} should be unassigned", cmd.id());
                continue;
            }
            let b = Binding::parse(chord)
                .unwrap_or_else(|| panic!("{}: cannot parse '{}'", cmd.id(), chord));
            assert_eq!(Binding::parse(&b.chord()), Some(b), "{} round-trip", cmd.id());
        }
    }

    #[test]
    fn parts_keep_the_plus_key_as_one_token() {
        let b = Binding::new(Key::Plus, true, false, false);
        assert_eq!(b.parts(), vec!["Ctrl".to_string(), "+".to_string()]);
        assert_eq!(b.label(), "Ctrl++");
        let shift = Binding::new(Key::T, true, true, false);
        assert_eq!(shift.parts(),
                   vec!["Ctrl".to_string(), "Shift".to_string(), "T".to_string()]);
    }

    #[test]
    fn default_chords_are_unique() {
        let s = Shortcuts::defaults();
        for cmd in Cmd::ALL {
            if let Some(b) = s.get(*cmd) {
                assert!(s.conflict(b, *cmd).is_none(), "{} collides", cmd.id());
            }
        }
    }

    #[test]
    fn dispatch_requires_exact_release_modifiers() {
        let b = Binding::parse("Ctrl+Shift+T").unwrap();
        assert!(b.released_in(&[key_event(Key::T, false, true, true, false)]));
        assert!(!b.released_in(&[key_event(Key::T, true, true, true, false)]));
        assert!(!b.released_in(&[key_event(Key::T, false, false, true, false)]));
        assert!(!b.released_in(&[key_event(Key::T, false, true, false, false)]));
        assert!(!b.released_in(&[key_event(Key::W, false, true, true, false)]));
        let plain = Binding::parse("F5").unwrap();
        assert!(plain.released_in(&[key_event(Key::F5, false, false, false, false)]));
        assert!(!plain.released_in(&[key_event(Key::F5, false, true, false, false)]));
    }

    #[test]
    fn delete_and_properties_defaults_dispatch_on_release() {
        let shortcuts = Shortcuts::defaults();
        let delete = shortcuts.get(Cmd::DeleteSel).unwrap();
        assert_eq!(delete.chord(), "Ctrl+D");
        assert!(delete.released_in(&[key_event(Key::D, false, true, false, false)]));
        assert!(!delete.released_in(&[key_event(Key::D, true, true, false, false)]));
        let delete_key = Shortcuts::additional(Cmd::DeleteSel).unwrap();
        assert!(delete_key.released_in(&[key_event(Key::Delete, false, false, false, false)]));
        assert!(shortcuts.conflict(delete_key, Cmd::RenameStart).is_some());
        let properties = shortcuts.get(Cmd::ShowProperties).unwrap();
        assert_eq!(properties.chord(), "Alt+Enter");
        assert!(properties.released_in(&[key_event(Key::Enter, false, false, false, true)]));
        assert!(!properties.released_in(&[key_event(Key::Enter, false, false, false, false)]));
    }

    #[test]
    fn legacy_delete_binding_migrates_to_ctrl_d() {
        let shortcuts = Shortcuts::from_pairs(&[("delete_sel".into(), "Delete".into())]);
        assert_eq!(shortcuts.get(Cmd::DeleteSel).unwrap().chord(), "Ctrl+D");
        assert!(Shortcuts::additional(Cmd::DeleteSel).unwrap()
            .released_in(&[key_event(Key::Delete, false, false, false, false)]));
    }

    #[test]
    fn persistence_overrides_and_resets() {
        let pairs = vec![
            ("new_tab".to_string(), "Ctrl+Alt+N".to_string()),
            ("close_right_tabs".to_string(), "Ctrl+Shift+9".to_string()),
            ("quit".to_string(), String::new()),
            ("ghost_command".to_string(), "Ctrl+Z".to_string()),
        ];
        let mut s = Shortcuts::from_pairs(&pairs);
        assert_eq!(s.get(Cmd::NewTab).unwrap().chord(), "Ctrl+Alt+N");
        assert_eq!(s.get(Cmd::CloseRightTabs).unwrap().chord(), "Ctrl+Shift+9");
        assert!(s.get(Cmd::Quit).is_none());
        assert_eq!(s.to_pairs().len(), Cmd::ALL.len());
        s.reset();
        assert_eq!(s.get(Cmd::NewTab).unwrap().chord(), "Ctrl+T");
    }

    #[test]
    fn assignment_rejects_conflicts_and_clears() {
        let mut s = Shortcuts::defaults();
        let taken = s.get(Cmd::CloseTab).unwrap();
        assert!(s.set(Cmd::NextTab, Some(taken)).is_err());
        assert_eq!(s.get(Cmd::NextTab).unwrap().chord(), "Ctrl+Tab");
        assert!(s.set(Cmd::NextTab, None).is_ok());
        assert!(s.get(Cmd::NextTab).is_none());
    }

    #[test]
    fn text_field_only_blocks_real_typing() {
        assert!(Binding::parse("Ctrl+A").unwrap().text_edit_conflict());
        assert!(Binding::parse("Enter").unwrap().text_edit_conflict());
        assert!(!Binding::parse("Ctrl+T").unwrap().text_edit_conflict());
        assert!(!Binding::parse("Alt+Left").unwrap().text_edit_conflict());
        assert!(!Binding::parse("F5").unwrap().text_edit_conflict());
    }
}

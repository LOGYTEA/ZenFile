//! 「打开方式」的宿主侧瘦封装。
//!
//! 注册表扫描、原生浏览对话框和应用启动都在 `zenfile_plugins.dll` 里；
//! 这里只保留 UI 需要的数据结构、图标映射和动态调用转发，避免把 Win32
//! 逻辑链进主程序。

use std::path::{Path, PathBuf};

use crate::coloricons::ColorIcon;
use crate::loader::{self, OpenWithChoice};

#[derive(Clone, Debug)]
pub struct AppChoice {
    pub name: String,
    pub exe: PathBuf,
    pub icon: ColorIcon,
    pub recommended: bool,
}

fn icon_from_key(k: &str) -> ColorIcon {
    match k {
        "text" => ColorIcon::Text,
        "paint" => ColorIcon::Paint,
        "document" => ColorIcon::Document,
        "code" => ColorIcon::Code,
        "cloud" => ColorIcon::Cloud,
        "archive" => ColorIcon::Archive,
        "video" => ColorIcon::Video,
        "folder" => ColorIcon::Folder,
        _ => ColorIcon::App,
    }
}

pub fn from_loader(c: OpenWithChoice) -> AppChoice {
    AppChoice {
        name: c.name,
        exe: c.exe,
        icon: icon_from_key(&c.icon),
        recommended: c.recommended,
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 扩展名统一成不带点的小写形式。
pub fn ext_key(path: &Path) -> String {
    path.extension()
        .map(|x| x.to_string_lossy().trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn candidates(path: &Path) -> Vec<AppChoice> {
    loader::openwith_choices(path).into_iter().map(from_loader).collect()
}

/// 原生「选择应用」对话框，返回完整候选（含友好名与图标）。
pub fn browse() -> Option<AppChoice> {
    loader::openwith_browse().map(from_loader)
}

/// 用指定应用打开文件。
pub fn launch(exe: &Path, file: &Path) -> Result<(), String> {
    loader::openwith_launch(exe, file)
}

/// 用系统默认关联打开（未设置 ZenFile 默认应用时走这里）。
pub fn launch_default(file: &Path) -> Result<(), String> {
    open::that(file).map_err(|e| format!("无法打开文件：{e}"))
}

/// 取应用的真实 exe 图标并缓存成 egui 纹理。
///
/// 注册表扫出来的第三方应用（Bandizip、7-Zip 等）没有内置语义图标，
/// 必须问 Shell 要它自己的 HICON；缓存键是 exe 路径，同一应用只提取一次，
/// 提取失败也把 `None` 缓存下来，避免每帧重复走 DLL。
pub fn icon_texture(ctx: &egui::Context, exe: &Path) -> Option<egui::TextureHandle> {
    let key = exe.to_string_lossy().to_ascii_lowercase();
    let id = egui::Id::new(("zf-ow-icon-v1", key.as_str()));
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    let tex = loader::openwith_icon(exe).map(|(w, h, rgba)| {
        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
        ctx.load_texture(format!("zf-ow-icon:{}", exe.display()), img,
                              egui::TextureOptions::LINEAR)
    });
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

/// 直接给一份 RGBA 位图做纹理（Shell 菜单项自带的 `hbmpItem` 图标）。
///
/// 这类项（Windows Terminal 的 GUID 动词）反查不到 exe，图标只存在于菜单
/// 位图里。缓存键用像素内容的哈希：同一张图不会重复上传纹理，而 Shell 换图
/// 时会自然拿到新纹理。
pub fn bitmap_texture(ctx: &egui::Context, w: usize, h: usize, rgba: &[u8])
    -> Option<egui::TextureHandle>
{
    if w == 0 || h == 0 || rgba.len() < w * h * 4 { return None; }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(w, h), &mut hasher);
    std::hash::Hash::hash(rgba, &mut hasher);
    let key = std::hash::Hasher::finish(&hasher);
    let id = egui::Id::new(("zf-ow-bitmap-v1", key));
    if let Some(cached) = ctx.data(|m| m.get_temp::<Option<egui::TextureHandle>>(id)) {
        return cached;
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([w, h], rgba);
    let tex = Some(ctx.load_texture(format!("zf-ow-bitmap:{key}"), img,
                                    egui::TextureOptions::LINEAR));
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

/// 主窗口内「打开方式」对话框的完整状态。
#[derive(Clone, Debug)]
pub struct Dialog {
    pub path: PathBuf,
    pub choices: Vec<AppChoice>,
    pub selected: usize,
    pub always: bool,
}

impl Dialog {
    pub fn new(path: PathBuf) -> Self {
        let choices = candidates(&path);
        Self { path, choices, selected: 0, always: false }
    }

    pub fn chosen(&self) -> Option<&AppChoice> { self.choices.get(self.selected) }

    /// 「浏览…」选中的 exe 插到最前并选中；同名只高亮已有项。
    pub fn add_choice(&mut self, c: AppChoice) {
        let key = file_name(&c.exe).to_ascii_lowercase();
        if let Some(i) = self.choices.iter()
            .position(|x| file_name(&x.exe).to_ascii_lowercase() == key) {
            self.selected = i;
            return;
        }
        self.choices.insert(0, AppChoice { recommended: true, ..c });
        self.selected = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(dir: &str) -> AppChoice {
        AppChoice {
            name: "MyViewer".into(),
            exe: PathBuf::from(dir).join("MyViewer.exe"),
            icon: ColorIcon::App,
            recommended: false,
        }
    }

    #[test]
    fn ext_key_is_lowercase_without_dot() {
        assert_eq!(ext_key(Path::new(r"D:\a\Photo.JPG")), "jpg");
        assert_eq!(ext_key(Path::new(r"D:\a\noext")), "");
    }

    #[test]
    fn browsing_an_existing_app_moves_it_to_the_front() {
        let mut d = Dialog {
            path: PathBuf::from(r"D:\x\notes.txt"),
            choices: vec![], selected: 0, always: false,
        };
        d.add_choice(choice(r"C:\Tools"));
        assert_eq!(d.choices.len(), 1);
        assert_eq!(d.selected, 0);
        assert_eq!(d.chosen().unwrap().name, "MyViewer");
        assert!(d.chosen().unwrap().recommended);
        let n = d.choices.len();
        d.add_choice(choice(r"C:\Other"));
        assert_eq!(d.choices.len(), n);
        assert_eq!(d.selected, 0);
    }

    #[test]
    fn icon_keys_map_to_real_icons() {
        assert!(matches!(icon_from_key("text"), ColorIcon::Text));
        assert!(matches!(icon_from_key("unknown"), ColorIcon::App));
    }
}

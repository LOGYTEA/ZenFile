//! 安装进度页展厅的 5 张产品截图与配套文案。
//!
//! 解码在后台线程完成（只解成 `ColorImage`，纹理在主线程上传），避免进入
//! 安装页时卡顿。

use egui::{ColorImage, TextureHandle, TextureOptions};

/// 展厅的一页：标题 + 说明。顺序与 `SLIDE_PNGS` 一一对应。
pub struct Slide {
    pub title: &'static str,
    pub desc: &'static str,
}

pub static SLIDES: &[Slide] = &[
    Slide {
        title: "多标签 · 分窗格",
        desc: "把文件夹右键拖到窗格边缘，立刻分出第二个窗格；标签也能拖出独立窗口，并排比对随手可及。",
    },
    Slide {
        title: "全格式文件类型",
        desc: "上百种格式各有自己的彩色图标，一眼分辨压缩包、文档、代码与影音文件。",
    },
    Slide {
        title: "全格式预览",
        desc: "压缩包、文档、图片、影音都能直接浏览，不必先解压或另开软件。",
    },
    Slide {
        title: "插件与系统集成",
        desc: "打开方式、阅读器、压缩包引擎与 Shell 接管，都可在设置里逐项开关、随时还原。",
    },
    Slide {
        title: "可自定义一切",
        desc: "图标、主题、右键菜单与每一栏的按钮顺序，都能按自己的习惯重排。",
    },
];

const SLIDE_PNGS: &[&[u8]] = &[
    include_bytes!("../../../assets/setup/main.png"),
    include_bytes!("../../../assets/setup/icons.png"),
    include_bytes!("../../../assets/setup/p_media.png"),
    include_bytes!("../../../assets/setup/p_plugins.png"),
    include_bytes!("../../../assets/setup/p_shortcuts.png"),
];

pub enum Loaded {
    Slide(usize, ColorImage),
}

#[derive(Default)]
pub struct Media {
    pub slides: Vec<Option<TextureHandle>>,
}

impl Media {
    pub fn ensure_len(&mut self, n: usize) {
        if self.slides.len() < n {
            self.slides.resize_with(n, || None);
        }
    }

    pub fn apply(&mut self, ctx: &egui::Context, msg: Loaded) {
        match msg {
            Loaded::Slide(i, img) => {
                if i < self.slides.len() && self.slides[i].is_none() {
                    self.slides[i] = Some(ctx.load_texture(
                        format!("zf-slide-{i}"), img, TextureOptions::LINEAR));
                }
            }
        }
    }
}

fn decode_png(bytes: &'static [u8], width: u32) -> Option<ColorImage> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width().max(1), rgba.height().max(1));
    let nh = (width as f32 * h as f32 / w as f32).round().max(1.0) as u32;
    let scaled = image::imageops::resize(
        &rgba, width, nh, image::imageops::FilterType::Triangle);
    Some(ColorImage::from_rgba_unmultiplied(
        [width as usize, nh as usize], scaled.as_raw()))
}

/// 后台解码全部展厅截图，通过 channel 逐件交付。
pub fn spawn_loader() -> std::sync::mpsc::Receiver<Loaded> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("zenfile-setup-media".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            for (i, png) in SLIDE_PNGS.iter().enumerate() {
                if let Some(img) = decode_png(png, 660) {
                    if tx.send(Loaded::Slide(i, img)).is_err() { return; }
                }
            }
        })
        .ok();
    rx
}

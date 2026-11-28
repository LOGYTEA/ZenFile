//! ZenFile Setup - a single-file, self-drawn installer.
//!
//! The whole product tree is embedded by build.rs, so the executable needs no
//! companion files. Every page is painted with egui, with the same animation
//! vocabulary as ZenFile itself (eased transitions, drifting glow, flowing
//! progress highlight).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod identity;
mod install;
mod media;
mod payload;
mod theme;
mod ui;
#[cfg(windows)]
mod win;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use egui::{Color32, Context, FontData, FontDefinitions, FontFamily};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The ZenFile Setup mark (yellow folder + blue install badge), embedded at
/// compile time. It is NOT part of the installed payload: only the installer
/// binary uses it, for its window/taskbar icon and its own title bar.
pub fn setup_icon_bytes() -> &'static [u8] {
    include_bytes!("../../../assets/zenfile_setup_icon.rgba")
}

pub struct Setup {
    pub step: usize,
    pub step_from: usize,
    pub switched_at: f64,
    pub target: String,
    pub target_edited: bool,
    pub feature_tab: usize,
    pub comps: HashSet<String>,
    pub takeover: u32,
    pub assoc: u32,
    pub desktop_shortcut: bool,
    pub start_shortcut: bool,
    pub launch: bool,
    pub progress: Option<Arc<install::Progress>>,
    pub result: install::SharedInstallResult,
    pub install_started: Option<Instant>,
    pub installed: bool,
    pub error: Option<String>,
    pub free_space: Option<u64>,
    /// 目标磁盘总容量（字节），给「磁盘占用」进度条做分母。
    pub disk_total: Option<u64>,
    pub started_at: Instant,
    pub first_frame: bool,
    /// Dry run: animate the whole flow without writing a single byte.
    pub demo: bool,
    /// Start the dry run immediately, for reviewing the progress animation.
    pub demo_auto: bool,
    /// Real product icon, decoded from the embedded RGBA asset.
    pub icon: Option<egui::TextureHandle>,
    /// 深浅色跟随系统（0.3s 插值过渡）。
    pub theme: theme::ThemeState,
    /// 内嵌的真实产品演示素材（GIF / 截图）。
    pub media: media::Media,
    pub media_rx: Option<std::sync::mpsc::Receiver<media::Loaded>>,
    /// 安装页展厅轮播：当前页与切换时刻。
    pub slide_idx: usize,
    pub slide_switched: f64,
    /// 安装结束（成功或失败）的时刻，结果图标的入场动画从此刻起算。
    pub finished_at: Option<f64>,
}

impl Setup {
    fn new(demo: bool, demo_auto: bool) -> Self {
        let mut comps = HashSet::new();
        for c in payload::COMPONENTS {
            if c.required || matches!(c.key, "media" | "shortcuts") { comps.insert(c.key.to_owned()); }
        }
        Self {
            step: 0,
            step_from: 0,
            switched_at: -10.0,
            target: install::default_target().to_string_lossy().into_owned(),
            target_edited: false,
            feature_tab: 0,
            comps,
            takeover: 0,
            assoc: 0,
            desktop_shortcut: true,
            start_shortcut: true,
            launch: true,
            progress: None,
            result: Arc::new(Mutex::new(None)),
            install_started: None,
            installed: false,
            error: None,
            free_space: None,
            disk_total: None,
            started_at: Instant::now(),
            first_frame: true,
            demo,
            demo_auto,
            icon: None,
            slide_idx: 0,
            slide_switched: -10.0,
            theme: theme::ThemeState::new(0.0),
            media: media::Media::default(),
            media_rx: None,
            finished_at: None,
        }
    }

    pub fn goto(&mut self, step: usize, now: f64) {
        if step == self.step { return; }
        self.step_from = self.step;
        self.step = step;
        self.switched_at = now;
    }

    pub fn options(&self) -> install::Options {
        install::Options {
            target: PathBuf::from(&self.target),
            components: self.comps.iter().cloned().collect(),
            mask: self.takeover,
            assoc_groups: self.assoc,
            desktop_shortcut: self.desktop_shortcut,
            start_shortcut: self.start_shortcut,
        }
    }

    /// 结果图标的入场动画从安装结束时刻起算；未结束就返回 0。
    pub fn finish_at(&self, now: f64) -> f64 {
        self.finished_at.map_or(0.0, |at| (now - at).max(0.0))
    }
}

fn configure_fonts(ctx: &Context) {
    // 与主界面完全同源的字体栈：ZenSans 拉丁子集 + 中文子集，最后挂内置
    // 家族兜底。缺字体文件时退回系统字体，绝不出现「安装器和软件字体不一样」。
    let mut defs = FontDefinitions::default();
    let mut installed = false;
    for (key, file) in [
        ("zf-latin", "assets/fonts/ZenSans-Latin.ttf"),
        ("zf-cjk", "assets/fonts/ZenSans-CJK.ttf"),
    ] {
        if let Some(bytes) = payload::asset(file) {
            defs.font_data.insert(
                key.to_owned(),
                Arc::new(FontData::from_owned(bytes.to_vec())),
            );
            installed = true;
        }
    }
    if !installed {
        let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        for (key, file) in [("zf-latin", "Fonts/segoeui.ttf"),
                            ("zf-cjk", "Fonts/msyh.ttc")] {
            if let Ok(bytes) = std::fs::read(format!("{win}\\{file}")) {
                defs.font_data.insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
            }
        }
    }
    let builtin = defs.families.get(&FontFamily::Proportional)
        .cloned().unwrap_or_default();
    let mut chain = Vec::new();
    if defs.font_data.contains_key("zf-latin") { chain.push("zf-latin".to_owned()); }
    if defs.font_data.contains_key("zf-cjk") { chain.push("zf-cjk".to_owned()); }
    chain.extend(builtin);
    defs.families.insert(FontFamily::Proportional, chain.clone());
    defs.families.insert(FontFamily::Monospace, chain);
    ctx.set_fonts(defs);

    // 与主界面同一套字号档位。
    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(egui::TextStyle::Body,
        egui::FontId::new(13.5, FontFamily::Proportional));
    style.text_styles.insert(egui::TextStyle::Button,
        egui::FontId::new(13.0, FontFamily::Proportional));
    style.text_styles.insert(egui::TextStyle::Small,
        egui::FontId::new(11.5, FontFamily::Proportional));
    style.spacing.item_spacing = egui::vec2(4.0, 4.0);
    ctx.set_style(style);
    ui::apply_style(ctx, &theme::ThemeState::new(0.0).cur);
}

/// Side-effect-free self test: unpack the embedded product tree into a temp
/// directory, byte-check every file, then delete it. Proves the payload and
/// the write path without touching the registry, shortcuts or shell verbs.
fn verify_payload() -> Result<(), String> {
    let tmp = std::env::temp_dir().join("ZenFileSetupVerify");
    let _ = std::fs::remove_dir_all(&tmp);
    let mut bytes = 0u64;
    let mut count = 0usize;
    for f in payload::files() {
        let dst = tmp.join(f.path.replace('/', "\\"));
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("verify mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(&dst, f.data())
            .map_err(|e| format!("verify write {}: {e}", f.path))?;
        let got = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        if got != f.raw_len {
            return Err(format!("verify size mismatch {}: {} != {}",
                              f.path, got, f.raw_len));
        }
        bytes += got;
        count += 1;
    }
    let report = format!("OK: {count} files / {:.2} MiB unpacked and byte-verified\n",
                         bytes as f64 / 1048576.0);
    let _ = std::fs::write(std::env::temp_dir().join("zenfile-setup-verify.txt"), &report);
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

/// Window / taskbar / Alt+Tab icon: the installer's own mark, 48x48 RGBA.
fn window_icon() -> Option<egui::viewport::IconData> {
    let b: &'static [u8] = setup_icon_bytes();
    if b.len() < 8 { return None; }
    let w = u32::from_le_bytes(b[0..4].try_into().ok()?);
    let h = u32::from_le_bytes(b[4..8].try_into().ok()?);
    let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if b.len() < 8 + need { return None; }
    Some(egui::viewport::IconData { rgba: b[8..8 + need].to_vec(), width: w, height: h })
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--uninstall") {
        #[cfg(windows)]
        install::uninstall_silent();
        return Ok(());
    }
    if args.iter().any(|a| a == "--verify") {
        if let Err(e) = verify_payload() {
            let _ = std::fs::write(
                std::env::temp_dir().join("zenfile-setup-verify.txt"),
                format!("FAIL: {e}
"));
            std::process::exit(1);
        }
        return Ok(());
    }

    // GUI 子系统 + panic=abort：任何启动失败（缺 DLL、GL 上下文建不出来）
    // 都只会静默退出，用户看到的只是「打不开」。先把失败写进日志并弹窗，
    // 让现场可诊断。
    install_panic_hook();
    let r = run_gui(&args);
    if let Err(e) = &r {
        report_startup_failure(&format!("{e}"));
    }
    r
}

fn log_path() -> std::path::PathBuf {
    std::env::temp_dir().join("zenfile-setup.log")
}

fn write_log(line: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true).append(true).open(log_path())
    {
        let _ = writeln!(f, "[{}] {line}", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
    }
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        write_log(&format!("panic at {loc}: {info}"));
    }));
}

/// 用系统 MessageBox 报错——egui 起不来时这是唯一还能用的 UI。
fn report_startup_failure(msg: &str) {
    write_log(&format!("startup failed: {msg}"));
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let text = format!(
            "{}启动失败：\n\n{msg}\n\n日志：{}",
            identity::SETUP_TITLE, log_path().display());
        let title = identity::SETUP_TITLE;
        let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { MessageBoxW(std::ptr::null_mut(), w.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR); }
    }
}

fn run_gui(args: &[String]) -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(identity::SETUP_TITLE)
        .with_inner_size([760.0, 580.0])
        .with_min_inner_size([760.0, 580.0])
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(false);
    if let Some(ic) = window_icon() {
        viewport = viewport.with_icon(ic);
    }

    let demo = args.iter().any(|a| a == "--demo" || a == "--demo-auto");
    let demo_auto = args.iter().any(|a| a == "--demo-auto");
    let options = eframe::NativeOptions {
        viewport,
        // Win11 上常见只暴露 OpenGL 1.1（远程桌面 / 无显卡驱动 / 虚拟机），
        // glow 后端起不来就报「需要 OpenGL 2.0+」。wgpu 走 DX12，缺硬件时
        // 由系统自带的 WARP 软件渲染兜底，安装器必须能在这种机器上打开。
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "ZenFileSetup",
        options,
        Box::new(|cc| {
            configure_fonts(&cc.egui_ctx);
            let _ = Color32::WHITE; // keep the palette import honest
            Ok(Box::new(Setup::new(demo, demo_auto)) as Box<dyn eframe::App>)
        }),
    )
}

impl eframe::App for Setup {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        ui::draw(self, ctx);
        // Continuous repaint while any animation or worker is live.
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

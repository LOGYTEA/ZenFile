// Deliberate placeholders: the vendored Fluent glyph table, split-tree
// helpers and the plugin ABI are kept resident by design.
#![allow(dead_code)]

// 误配保护：`cargo build --features mini` 不关默认 feature 时，mini 与
// plugins / shell 会同时成立。那既不是 mini 也不是 max，版次身份（配置目录、
// 单实例槽位、窗口标题）会与真正的 max 撞车。必须在编译期报错，而不是静默
// 产出一个错版次的包。
#[cfg(all(feature = "mini", feature = "plugins"))]
compile_error!(
    "zf-shell: `mini` 不能与 `plugins` / `shell` 同时启用；构建迷你版请用 \
     --no-default-features --features mini"
);

mod ai;
mod addrinput;
mod anim;
mod app;
mod backdrop;
mod bench;
mod coloricons;
#[cfg(windows)]
mod cloud;
mod compact;
mod contextmenu;
mod live_blur;
mod menu_layer;
mod devices;
mod diskinfo;
mod dlgbar;
mod edition;
mod explorer_watch;
mod fast_recycle;
mod filelock;
mod pickagent;
mod filepicker;
mod filetype_map;
mod format_icons;
mod loader;
mod lockprobe;
mod menu_exit;
mod monoicons;
mod native_drag;
mod newitem;
mod notify;
mod opchart;
mod ops;
mod recycle;
mod openwith;
mod popup;
mod portable;
mod procman;
mod preview;
mod previewkey;
mod foldericon;
mod hash;
mod hit;
mod inject;
mod shellmenu;
mod shortcut;
mod shortcuts;
#[cfg(all(windows, feature = "shell"))]
mod shellmode;
mod sysbackdrop;
mod space;
mod sysinfo;
mod sysmon;
mod sysservices;
mod sysconnections;
mod taskhistory;
mod taskprefs;
mod theme;
mod thumbdisk;
mod thumbhost;
mod thumbs;
mod tray;
mod ui;
mod hotwindow;

/// `--bench` 开关：`run()` 解析参数后置位，首帧绘制完成处（`app::update`）
/// 读它决定是否落盘并自动退出。放在模块级是因为两者不在同一个函数里。
pub(crate) static BENCH_MODE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Taskbar icon pixels live in a loose asset file instead of being compiled
/// into the exe. This removes the whole ICO/PNG decoder from the binary and
/// keeps the executable small; the Windows resource script still embeds the
/// multi-resolution .ico for Explorer.
pub(crate) fn window_icon() -> Option<egui::viewport::IconData> {
    let path = loader::paths().assets.join("zenfile_icon.rgba");
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 8 { return None; }
    let w = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let h = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || bytes.len() < 8 + need { return None; }
    Some(egui::viewport::IconData {
        rgba: bytes[8..8 + need].to_vec(),
        width: w,
        height: h,
    })
}

/// The Properties viewport builder is rebuilt every frame, so the icon bytes
/// are read once and shared instead of hitting the disk on every repaint.
pub(crate) fn window_icon_cached() -> Option<std::sync::Arc<egui::viewport::IconData>> {
    use std::sync::{Arc, OnceLock};
    static CACHE: OnceLock<Option<Arc<egui::viewport::IconData>>> = OnceLock::new();
    CACHE.get_or_init(|| window_icon().map(Arc::new)).clone()
}

fn detached_path_arg(raw: &str) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    use zenfile_core::model::{is_cloud, this_pc_path};

    let mut path = PathBuf::from(raw);
    if crate::cloud::path::malformed_cloud_namespace(&path) {
        return None;
    }
    if is_cloud(&path) {
        return Some(path);
    }
    // Shell takeover may pass a file, an empty string, or a CLSID placeholder.
    if path.is_file() {
        path = path.parent().map(|parent| parent.to_path_buf()).unwrap_or(path);
    }
    if path.as_os_str().is_empty() {
        path = this_pc_path();
    }
    Some(path)
}

fn selected_path_arg(raw: &str) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    use zenfile_core::model::is_cloud;

    let path = PathBuf::from(raw);
    if path.as_os_str().is_empty() || crate::cloud::path::malformed_cloud_namespace(&path) {
        return None;
    }
    if is_cloud(&path) {
        return Some(path);
    }
    (!path.is_dir()).then_some(path)
}

fn run() -> eframe::Result<()> {
    struct HotGuard(bool);
    impl Drop for HotGuard {
        fn drop(&mut self) {
            if self.0 { crate::hotwindow::release_hot_instance(); }
        }
    }
    // Win+E 唤起：代理在 spawn 前写入绝对时间戳，这里算出「按键→本进程创建」的耗时。
    if let Some(ns) = std::env::var("ZENFILE_HOOK_FIRED_NS").ok()
        .and_then(|s| s.parse::<u128>().ok()) {
        let now_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        if now_ns > ns {
            let gap_us = ((now_ns - ns) / 1000) as u64;
            bench::record_gap("hook_to_process", gap_us);
        }
    }
    // 性能打点：进程一进入 run 就记下起点，之后每个 mark 都是相对它的偏移。
    bench::mark("process_start");
    // GUI 子系统没有控制台，panic 信息默认完全丢失。写到临时目录，
    // 闪退时能直接看到 panic 位置（这是唯一的现场证据）。
    std::panic::set_hook(Box::new(|info| {
        let path = std::env::temp_dir().join("zenfile-panic.txt");
        let bt = std::backtrace::Backtrace::force_capture();
        let _ = std::fs::write(&path, format!("{info}\n\n{bt}\n"));
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    // 性能基准模式：正常启动流程照跑，但首帧后落盘打点并退出。启动打点
    // 发生在窗口线程，`--bench` 的判定必须在那之前写进进程级开关。
    let bench_mode = args.iter().any(|a| a == "--bench");
    let hot_mode = args.iter().any(|a| a == "--hot");
    if hot_mode && !crate::hotwindow::claim_hot_instance() { return Ok(()); }
    BENCH_MODE.store(bench_mode, std::sync::atomic::Ordering::Relaxed);
    // 提权助手：UAC 以管理员身份启动同一个 exe，只执行一次创建就退出，
    // 不建窗口、不常驻。由 newitem::elevate_create 通过 runas 调起。
    if args.first().map(|s| s.as_str()) == Some("--elevated-create") {
        std::process::exit(crate::newitem::elevated_create(&args));
    }
    // 文件选择接管常驻进程：无窗口，只有热键/注入器消息循环。必须早于
    // 单实例检查与 eframe 初始化，否则会和主窗口抢单实例锁。
    if args.iter().any(|a| a == "--agent") {
        return crate::pickagent::run();
    }
    // 传输吞吐基准：`--bench-transfer <src> <dst>`，跑完打印 JSON 并退出。
    // 不建窗口、不抢单实例锁；目标目录不存在时先建出来，避免测量被「目录
    // 不存在」这种与吞吐无关的原因打断。
    if let Some(i) = args.iter().position(|a| a == "--bench-transfer") {
        let src = args.get(i + 1).map(std::path::PathBuf::from);
        let dst = args.get(i + 2).map(std::path::PathBuf::from);
        if let (Some(src), Some(dst)) = (src, dst) {
            let kind = if src.is_dir() {
                crate::bench::ThroughputKind::ManySmall
            } else {
                crate::bench::ThroughputKind::SingleLarge
            };
            let t = std::fs::create_dir_all(&dst)
                .and_then(|()| crate::bench::measure_copy(&src, &dst, kind));
            let out = std::env::temp_dir().join("zenfile-bench-transfer.json");
            let body = match t {
                Ok(t) => serde_json::to_string_pretty(&t).unwrap_or_default(),
                Err(e) => format!("{{\"error\":\"{e}\"}}"),
            };
            let _ = std::fs::write(&out, body);
            std::process::exit(0);
        }
        std::process::exit(2);
    }
    // 视频缩略图的隔离子进程：第三方 Shell 解码器崩溃/卡死只影响它自己。
    // 必须最早返回，不能建窗口、不能抢单实例锁。
    if args.iter().any(|a| a == crate::thumbhost::HOST_ARG) {
        crate::thumbhost::run();
        return Ok(());
    }
    // 外壳层（仅 max）：宿主 / 任务栏 / 桌面 / 注册表接管。三者都是独立进程，
    // 必须早于文件管理器的单实例检查分流，否则会和主窗口抢锁。
    #[cfg(all(windows, feature = "shell"))]
    if let Some(mode) = crate::shellmode::parse(&args) {
        return crate::shellmode::run(mode);
    }
    // 普通双击（无模式开关）：自动拉起外壳宿主，用户不需要记 --shell。
    // 只在没有任何命令行开关时触发，避免 --pick / --detached 等被带上外壳。
    #[cfg(all(windows, feature = "shell"))]
    if args.is_empty() {
        crate::shellmode::autostart();
    }
    // --pick 由 zenfile-pick:// 协议调起：一个独立的文件选择器窗口。
    let picker_mode = args.iter().any(|a| a == "--pick");
    // --pick 由「接管系统文件选择框」调起：一个独立的选择器窗口，
    // 界面模仿主程序，但不复用主 App。
    if picker_mode { return filepicker::run(&args); }
    // --recycle 由「回收站接管」调起：单实例内打开回收站虚拟页。
    let recycle_start = args.iter().any(|a| a == "--recycle");
    // A GUI-subsystem binary has no console, so diagnostics go to a file that
    // the installer (or a support script) can read.
    if args.iter().any(|a| a == "--diagnose") {
        let mut report = String::new();
        for (name, value) in loader::component_versions() {
            report.push_str(&format!("{name}: {value}
"));
        }
        report.push_str(&format!("assets: {}
", loader::paths().assets.display()));
        report.push_str(&format!("dlls:   {}
", loader::paths().dlls.display()));
        let path = std::env::temp_dir().join("zenfile-diagnose.txt");
        let _ = std::fs::write(&path, report);
        return Ok(());
    }

    // A tab dragged out of the strip becomes a real OS window: this instance
    // is launched with --detached <path> and starts with exactly one tab.
    // The path may also be one of the virtual paths (::{ZENFILE-...}).
    let mut detached: Option<std::path::PathBuf> = None;
    // 「在磁盘中显示」：除了 --detached <dir> 之外再带上 --select <file>，
    // 打开该目录并选中、滚动到这个文件。由 ShellExecute/explorer /select
    // 的接管注入发起。
    let mut select_path: Option<std::path::PathBuf> = None;
    let mut ai = args.iter().peekable();
    while let Some(a) = ai.next() {
        if a == "--detached" {
            if let Some(p) = ai.next() {
                if let Some(path) = detached_path_arg(p) {
                    detached = Some(path);
                }
            }
        } else if a == "--select" {
            if let Some(p) = ai.next() {
                if let Some(path) = selected_path_arg(p) {
                    select_path = Some(path);
                }
            }
        }
    }
    // --select 指向文件时，目录从它反推；没给 --detached 也能用。
    if let Some(sel) = &select_path {
        if detached.is_none() {
            if let Some(parent) = sel.parent() {
                detached = Some(parent.to_path_buf());
            }
        }
    }

    if recycle_start {
        detached = Some(zenfile_core::model::recycle_path());
    }
    if hot_mode {
        detached = Some(zenfile_core::model::this_pc_path());
        select_path = None;
    }
    // 常驻进程：进程活着就只有一个主窗口。第二次启动不再开新窗口，只把
    // 已有窗口从隐藏状态要回来（需要打开的路径交给它自己处理），然后退出。
    // --detached 是拖出来的独立窗口，故意绕过单实例；--recycle 必须走单实例。
    let real_detached = detached.is_some() && !recycle_start;
    if !real_detached && !picker_mode && !tray::claim_single_instance() {
        tray::activate_existing();
        let _ = tray::wake_existing();
        if let Some(ref path) = detached {
            tray::send_path_to_existing(path);
        }
        return Ok(());
    }
    bench::mark("single_instance");

    // Eagerly resolve the always-resident components; the media DLL stays
    // unloaded until the first icon/preview actually needs it.
    let _ = loader::core();
    let _ = loader::plugins();
    bench::mark("dll_loaded");

    // Every caption site (sidebar / breadcrumbs / tab titles / 此电脑 tiles)
    // resolves drive roots through the bus-aware shell classifier, so a U 盘
    // or 移动硬盘 shows its own volume label instead of "本地磁盘".
    zenfile_core::model::set_drive_name_resolver(devices::display_name);

    // Restore the last window geometry instead of always opening at a fixed
    // position. `outer_rect` and `with_position` both use egui points. The
    // normalized snapshot is shared with App::new so state.json is read once.
    let persisted = app::load_persisted();
    let st = app::startup_state(&persisted);
    bench::mark("state_loaded");
    let silent_start = st.silent_start;
    let saved = st.window;
    // 所有没有显式落点的新窗口都避开已有窗口；标签拖出自带父窗口偏移，
    // 热窗口首帧后再由交接逻辑定位，不能在这里提前占位。
    if real_detached
        && !hot_mode
        && std::env::var_os("ZENFILE_WINDOW_POS").is_none()
    {
        if let Some((x, y)) = tray::cascade_pos() {
            std::env::set_var("ZENFILE_WINDOW_POS", format!("{x},{y}"));
        }
    }
    // 带 ZENFILE_WINDOW_POS 的 detached 窗口继承尺寸但使用独立落点；
    // 系统 Shell 接管没有位置参数，因此也要先走上面的级联定位。
    let tab_detach = detached.is_some()
        && std::env::var_os("ZENFILE_WINDOW_POS").is_some();
    let detach_pos = std::env::var("ZENFILE_WINDOW_POS").ok().and_then(|pos| {
        let mut it = pos.split(',');
        let x = it.next().and_then(|v| v.parse::<f32>().ok());
        let y = it.next().and_then(|v| v.parse::<f32>().ok());
        x.zip(y)
    });
    let initially_active = !hot_mode
        && !(silent_start && detached.is_none() && !picker_mode);
    // 窗口标题按版次身份生成：预热态用 hot 标题，选择器态用「选择文件」，
    // 其余用产品名。正式版与精简版并排运行时，标题必须能区分，否则跨进程
    // 的窗口查找（拖放、菜单弹层）会认错版次的窗口。
    let initial_title = if hot_mode {
        crate::edition::HOT_TITLE.to_string()
    } else if picker_mode {
        crate::edition::picker_title()
    } else {
        crate::edition::PRODUCT.to_string()
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(initial_title.clone())
        .with_min_inner_size([900.0, 560.0])
        .with_decorations(false)
        // 首帧提交前不露脸：显示时机由 `App::update` 控制，避免白闪与空窗。
        .with_visible(false)
        .with_active(initially_active)
        // 客户区带 alpha：系统 DWM 背板（Acrylic / Mica）必须透过窗口才能
        // 显示。材质关闭时 clear_color 用不透明色，窗口外观不受影响。
        .with_transparent(true);
    // Taskbar / Alt-Tab icon comes from the same vendored Fluent artwork that
    // is compiled into the .exe resource and used by the tray.
    if let Some(icon) = window_icon_cached() {
        viewport = viewport.with_icon(icon);
    }
    match saved {
        Some([x, y, w, h]) if w > 500.0 && h > 350.0 && detached.is_none() => {
            // 主窗口：完整恢复坐标、尺寸。
            viewport = viewport.with_position([x, y]).with_inner_size([w, h]);
        }
        Some([x, y, w, h]) if w > 500.0 && h > 350.0 && !tab_detach => {
            // 系统 Shell 接管启动：位置 / 尺寸与主窗口一致。
            viewport = viewport.with_position([x, y]).with_inner_size([w, h]);
        }
        Some([_, _, w, h]) if w > 500.0 && h > 350.0 => {
            // 标签拖出的独立窗口：继承尺寸，位置按父窗口右下偏移。
            viewport = viewport.with_inner_size([w, h]);
            if let Some((px, py)) = detach_pos {
                viewport = viewport.with_position([px, py]);
            }
        }
        _ => {
            viewport = viewport.with_inner_size([1320.0, 840.0]);
            if let Some((px, py)) = detach_pos {
                viewport = viewport.with_position([px, py]);
            }
        }
    }
    // 最大化状态只对主窗口与 Shell 接管窗口生效；拖出的标签保持普通尺寸。
    if st.maximized && !tab_detach {
        viewport = viewport.with_maximized(true);
    }
    // Silent background start: the shell exists but stays in the tray until
    // the user restores it. Detached windows always open normally.
    if silent_start && detached.is_none() && !picker_mode {
        viewport = viewport.with_visible(false);
    }

    // 冷启动交给系统：窗口在 GL 交换链和字体准备好之前不显示，首帧提交后
    // 由 `App::update` 一次 `ShowWindow` 露脸，没有中间态占位窗。
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        &initial_title,
        options,
        Box::new(move |cc| {
            bench::mark("gl_ready");
            theme::configure_fonts(&cc.egui_ctx);
            bench::mark("fonts_loaded");
            let app = app::App::new(
                cc,
                detached.clone(),
                select_path.clone(),
                picker_mode,
                hot_mode,
                persisted,
            )
                .map_err(|error| format!("ZenFile: {error}"))?;
            bench::mark("app_constructed");
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    )
}

/// ZenFile.exe 是极薄的启动器：加载本 DLL 后调用这里，全部 UI / 业务逻辑
/// 都留在依赖文件里，不占用主程序体积。
#[no_mangle]
pub extern "C" fn zenfile_shell_main() -> i32 {
    match run() {
        Ok(()) => 0,
        Err(e) => {
            let _ = std::fs::write(
                std::env::temp_dir().join("zenfile-start-error.txt"),
                format!("ZenFile 启动失败：{e}"),
            );
            1
        }
    }
}

#[cfg(test)]
mod startup_path_tests {
    use super::{detached_path_arg, selected_path_arg};
    use std::path::PathBuf;
    use zenfile_core::model::this_pc_path;

    #[test]
    fn detached_command_line_paths_reject_malformed_cloud_before_local_probe() {
        for path in [
            "::{ZENFILE-CLOUD}:../bad",
            "::{zenfile-cloud}:mock/docs",
            "::{ZENFILE-CLOUD}/mock/docs",
            r"::{ZENFILE-CLOUD}\mock\docs",
            "::{ZENFILE-CLOUD}-mock",
        ] {
            assert_eq!(detached_path_arg(path), None, "{path}");
            assert_eq!(selected_path_arg(path), None, "{path}");
        }
    }

    #[test]
    fn command_line_paths_reject_cloud_sources_inside_virtual_wrappers() {
        for path in [
            r"::{ZENFILE-ARCHIVE}:::{ZENFILE-CLOUD}-bad\|",
            r"::{ZENFILE-ARCHIVE}:C:\Temp\::{ZENFILE-CLOUD}:mock\bundle.zip|docs",
            r"::{ZENFILE-READER}:::{zenfile-cloud}-bad",
            r"::{ZENFILE-READER}:C:\Temp\::{ZENFILE-CLOUD}\note.txt",
        ] {
            assert_eq!(detached_path_arg(path), None, "{path}");
            assert_eq!(selected_path_arg(path), None, "{path}");
        }
    }

    #[test]
    fn command_line_paths_allow_valid_cloud_and_preserve_local_rules() {
        for path in [
            "::{ZENFILE-CLOUD}",
            "::{ZENFILE-CLOUD}:mock/docs",
        ] {
            let expected = PathBuf::from(path);
            assert_eq!(detached_path_arg(path), Some(expected.clone()));
            assert_eq!(selected_path_arg(path), Some(expected));
        }
        assert_eq!(detached_path_arg(""), Some(this_pc_path()));

        let dir = std::env::temp_dir().join(format!("zf-startup-arg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("file.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(detached_path_arg(dir.to_str().unwrap()), Some(dir.clone()));
        assert_eq!(detached_path_arg(file.to_str().unwrap()), Some(dir.clone()));
        assert_eq!(selected_path_arg(dir.to_str().unwrap()), None);
        assert_eq!(selected_path_arg(file.to_str().unwrap()), Some(file));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

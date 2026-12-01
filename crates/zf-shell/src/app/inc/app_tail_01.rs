
// ---------------------------------------------------------------------------

fn collect_views<'a>(node: &'a mut Node, out: &mut Vec<(&'a mut DirView, u64)>) {
    match node {
        Node::Leaf(p) => {
            for t in &mut p.tabs { out.push((&mut t.view, t.id)); }
        }
        Node::Split { a, b, .. } => { collect_views(a, out); collect_views(b, out); }
    }
}

fn for_each_view(node: &mut Node, f: &mut dyn FnMut(&mut DirView)) {
    match node {
        Node::Leaf(p) => for t in &mut p.tabs { f(&mut t.view); },
        Node::Split { a, b, .. } => { for_each_view(a, f); for_each_view(b, f); }
    }
}

fn for_each_tab<F: FnMut(&Tab)>(node: &Node, f: &mut F) {
    match node {
        Node::Leaf(p) => for t in &p.tabs { f(t); },
        Node::Split { a, b, .. } => { for_each_tab(a, f); for_each_tab(b, f); }
    }
}

fn collect_tab_ids(node: &Node, out: &mut Vec<(u64, usize)>) {
    match node {
        Node::Leaf(p) => for (i, _) in p.tabs.iter().enumerate() { out.push((p.id, i)); },
        Node::Split { a, b, .. } => { collect_tab_ids(a, out); collect_tab_ids(b, out); }
    }
}

fn collect_paths(node: &Node, out: &mut Vec<(u64, PathBuf, u64, bool)>) {
    match node {
        Node::Leaf(p) => for t in &p.tabs {
            out.push((t.id, t.path.clone(), t.view.generation, t.view.complete));
        },
        Node::Split { a, b, .. } => { collect_paths(a, out); collect_paths(b, out); }
    }
}

fn find_tab(node: &Node, tab_id: u64) -> Option<(u64, usize)> {
    match node {
        Node::Leaf(p) => p.tabs.iter().position(|t| t.id == tab_id).map(|i| (p.id, i)),
        Node::Split { a, b, .. } => find_tab(a, tab_id).or_else(|| find_tab(b, tab_id)),
    }
}

/// 编辑器右键「插入时间戳」的本地时间文本。
pub fn reader_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn display_path(path: &std::path::Path) -> String {
    if is_this_pc(path) { return "此电脑".into(); }
    if is_network(path) { return "网络".into(); }
    if is_settings(path) { return "设置".into(); }
    if is_tasks(path) { return "任务管理器".into(); }
    if is_recycle(path) { return "回收站".into(); }
    if let Some(src) = reader_source(path) {
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "文档".into());
        return format!("{name} [阅读器]");
    }
    if let Some((src, inner)) = archive_source(path) {
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "压缩包".into());
        return if inner.is_empty() { format!("{name} [压缩包]") }
               else { format!("{name}:/{inner}") };
    }
    if let Some((name, _, inner)) = device_source(path) {
        return if inner.is_empty() { format!("{name} [便携设备]") }
               else { format!("{name}:/{inner}") };
    }
    path.to_string_lossy().into_owned()
}

fn sanitize_cloud_account(account: &str) -> String {
    account
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn nav_entries() -> Vec<(crate::coloricons::ColorIcon, String, PathBuf)> {
    use crate::coloricons::ColorIcon as C;
    let home = home_path();
    let mut v = vec![
        (C::Home, "主页".into(), home.clone()),
        (C::Image, "图库".into(), home.join("Pictures")),
    ];
    for (icon, label, sub) in [
        (C::Desktop, "桌面", "Desktop"),
        (C::Downloads, "下载", "Downloads"),
        (C::Document, "文档", "Documents"),
        (C::Image, "图片", "Pictures"),
        (C::Audio, "音乐", "Music"),
        (C::Video, "视频", "Videos"),
    ] {
        let p = home.join(sub);
        if p.is_dir() { v.push((icon, label.into(), p)); }
    }
    // "This PC" is synthesized by the navigation renderer immediately before
    // its first child. Keeping Cloud here makes the visible order This PC →
    // Cloud → drives without duplicating the parent node in `nav_entries`.
    v.push((C::Cloud, "云盘".into(), cloud_root()));
    for letter in b'A'..=b'Z' {
        let p = PathBuf::from(format!("{}:\\", letter as char));
        if p.is_dir() {
            // Volume label + device class, never a blanket "本地磁盘".
            let icon = crate::devices::classify(&p).icon();
            let name = zenfile_core::model::drive_display_name(&p);
            v.push((icon, name, p));
        }
    }
    let tasks = tasks_path();
    v.push((C::for_path(&tasks), "任务管理器".into(), tasks));
    let recycle = recycle_path();
    v.push((C::for_path(&recycle), "回收站".into(), recycle));
    v.push((C::Network, "网络".into(), network_path()));
    v
}

#[cfg(test)]
mod picker_tests {
    use super::*;

    #[test]
    fn root_listing_exposes_drives_and_user_folders() {
        let (v, err) = picker_listing(Path::new(""), true);
        assert!(err.is_none());
        assert!(v.iter().any(|e| e.is_drive), "at least one drive must be listed");
        assert!(v.iter().all(|e| e.is_dir));
        assert!(v.iter().any(|e| e.name == "桌面" || e.name == "文档"));
    }

    #[test]
    fn checksum_filter_keeps_only_manifest_files_and_sorts_dirs_first() {
        let dir = std::env::temp_dir().join("zf-picker-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("子目录")).unwrap();
        for n in ["a.iso", "b.sha256", "c.md5", "d.txt", "e.bin"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let (filtered, err) = picker_listing(&dir, true);
        assert!(err.is_none());
        assert_eq!(filtered.first().map(|e| e.name.as_str()), Some("子目录"));
        assert!(filtered.iter().any(|e| e.name == "b.sha256"));
        assert!(filtered.iter().any(|e| e.name == "c.md5"));
        assert!(filtered.iter().any(|e| e.name == "d.txt"));
        assert!(!filtered.iter().any(|e| e.name == "a.iso"));
        assert!(!filtered.iter().any(|e| e.name == "e.bin"));

        let (all, _) = picker_listing(&dir, false);
        assert!(all.iter().any(|e| e.name == "a.iso"));
        assert!(all.iter().any(|e| e.name == "e.bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn breadcrumbs_start_at_this_pc_and_grow_with_depth() {
        assert_eq!(picker_crumbs(Path::new("")),
                   vec![("此电脑".to_owned(), PathBuf::new())]);
        let nested = PathBuf::from(r"C:\Users\Administrator\Documents");
        let c = picker_crumbs(&nested);
        assert_eq!(c.first().unwrap().0, "此电脑");
        assert!(c.len() >= 2);
        assert_eq!(c.last().unwrap().1, nested);
        assert_eq!(c.last().unwrap().0, "Documents");
    }

    #[test]
    fn unreadable_directory_reports_an_error_instead_of_panicking() {
        let missing = std::env::temp_dir().join("zf-picker-no-such-dir-xyz");
        let _ = std::fs::remove_dir_all(&missing);
        let (v, err) = picker_listing(&missing, true);
        assert!(v.is_empty());
        assert!(err.is_some());
    }
}

#[cfg(test)]
mod rename_click_setting_tests {
    use super::*;

    const LEGACY_STATE: &str = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    #[test]
    fn rename_click_defaults_follow_windows_double_click_time() {
        let expected = system_double_click_ms();
        assert_eq!(UiConfig::default().rename_click_ms, expected);
        assert_eq!(fresh_persisted().rename_click_ms, expected);
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        assert_eq!(persisted.rename_click_ms, expected);
    }

    #[test]
    fn rename_click_setting_round_trips_and_clamps() {
        let mut value = serde_json::from_str::<serde_json::Value>(LEGACY_STATE).unwrap();
        value["rename_click_ms"] = serde_json::Value::from(777);
        let persisted: Persisted = serde_json::from_value(value).unwrap();
        assert_eq!(persisted.rename_click_ms, 777);
        let saved = serde_json::to_value(persisted).unwrap();
        assert_eq!(saved["rename_click_ms"], 777);

        assert_eq!(clamp_rename_click_ms(50), 200);
        assert_eq!(clamp_rename_click_ms(2000), 2000);
        assert_eq!(clamp_rename_click_ms(5000), 2000);
    }
}

#[cfg(test)]
mod up_navigation_settings_tests {
    use super::*;

    const LEGACY_STATE: &str = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    #[test]
    fn missing_up_navigation_settings_default_to_enabled() {
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        let saved = serde_json::to_value(persisted).unwrap();
        assert_eq!(saved["restore_up_scroll"], true);
        assert_eq!(saved["restore_up_selection"], true);
    }

    #[test]
    fn startup_fallback_enables_up_navigation_settings() {
        let persisted = fresh_persisted();
        assert!(persisted.restore_up_scroll);
        assert!(persisted.restore_up_selection);
    }

    #[test]
    fn up_navigation_settings_round_trip_independently() {
        for (scroll, selection) in [(false, true), (true, false), (false, false)] {
            let mut value = serde_json::from_str::<serde_json::Value>(LEGACY_STATE).unwrap();
            value["restore_up_scroll"] = serde_json::Value::Bool(scroll);
            value["restore_up_selection"] = serde_json::Value::Bool(selection);
            let persisted: Persisted = serde_json::from_value(value).unwrap();
            let saved = serde_json::to_value(persisted).unwrap();
            assert_eq!(saved["restore_up_scroll"], scroll);
            assert_eq!(saved["restore_up_selection"], selection);
        }
    }
}

#[cfg(test)]
mod special_file_visual_settings_tests {
    use super::*;

    const LEGACY_STATE: &str = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    #[test]
    fn special_file_visual_settings_default_to_enabled() {
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        let saved = serde_json::to_value(persisted).unwrap();
        assert_eq!(saved["visual_hidden"], true);
        assert_eq!(saved["visual_system"], true);
        assert_eq!(saved["visual_ntfs"], true);
        assert!(fresh_persisted().visual_hidden);
        assert!(fresh_persisted().visual_system);
        assert!(fresh_persisted().visual_ntfs);
        assert!(UiConfig::default().visual_hidden);
        assert!(UiConfig::default().visual_system);
        assert!(UiConfig::default().visual_ntfs);
    }

    #[test]
    fn special_file_visual_settings_round_trip_independently() {
        for (hidden, system, ntfs) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let mut value = serde_json::from_str::<serde_json::Value>(LEGACY_STATE).unwrap();
            value["visual_hidden"] = serde_json::Value::Bool(hidden);
            value["visual_system"] = serde_json::Value::Bool(system);
            value["visual_ntfs"] = serde_json::Value::Bool(ntfs);
            let persisted: Persisted = serde_json::from_value(value).unwrap();
            let saved = serde_json::to_value(persisted).unwrap();
            assert_eq!(saved["visual_hidden"], hidden);
            assert_eq!(saved["visual_system"], system);
            assert_eq!(saved["visual_ntfs"], ntfs);
        }
    }
}

#[cfg(test)]
mod icon_source_tests {
    use super::*;
    use crate::coloricons::ColorIcon;

    #[test]
    fn navigation_recycle_entry_uses_the_recycle_glyph() {
        let rp = recycle_path();
        let entry = nav_entries().into_iter()
            .find(|(_, label, path)| label == "回收站" && *path == rp)
            .expect("navigation must expose the recycle bin");
        assert_eq!(entry.0, ColorIcon::for_path(&rp));
        assert_eq!(entry.0, ColorIcon::Format(crate::format_icons::RECYCLE));
        assert_ne!(entry.0, ColorIcon::Disc);
    }

    #[test]
    fn navigation_cloud_entry_uses_cloud_glyph_and_root() {
        let entry = nav_entries().into_iter()
            .find(|(_, label, path)| label == "云盘" && *path == cloud_root())
            .expect("navigation must expose the cloud root");
        assert_eq!(entry.0, ColorIcon::Cloud);
    }
}

#[cfg(test)]
mod new_menu_state_tests {
    use super::*;

    /// 「新建」菜单条目必须能原样往返 state.json：顺序、自定义名、增删结果
    /// 都不能在下次启动时丢。`None` 表示从未编辑过（走默认菜单），空数组
    /// 表示用户真的清空了菜单，两者不能混淆。
    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn new_menu_round_trips_through_state() {
        let mut p = Persisted::default();
        assert!(p.new_menu.is_none(), "默认状态必须是「没编辑过」");
        p.new_menu = Some(vec![
            crate::newitem::MenuEntry { key: "md".into(), label: "笔记".into(), ..Default::default() },
            crate::newitem::MenuEntry { key: "txt".into(), label: String::new(), ..Default::default() },
        ]);
        let json = serde_json::to_string(&p).unwrap();
        let back: Persisted = serde_json::from_str(&json).unwrap();
        let items = back.new_menu.expect("must survive the round trip");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].key, "md");
        assert_eq!(items[0].label, "笔记");
        assert_eq!(items[1].key, "txt");
        assert!(items[1].label.is_empty());

        // 清空菜单也要留住，不能被当成「没编辑过」。
        let mut q = Persisted::default();
        q.new_menu = Some(Vec::new());
        let back: Persisted = serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
        assert_eq!(back.new_menu.map(|v| v.len()), Some(0));
    }

    /// 「新建」按钮主区的默认类型要跟着 state.json 走；没设过时必须是
    /// `None`（主区退回空白文件），不能默认成某个类型。
    #[test]
    fn default_new_round_trips_through_state() {
        let mut p = Persisted::default();
        assert!(p.default_new.is_none(), "默认状态是「没设过默认」");
        p.default_new = Some("md".into());
        let back: Persisted = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.default_new.as_deref(), Some("md"));

        // 老 state.json 里没有这个键时也必须能读出来。
        let legacy = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;
        let old: Persisted = serde_json::from_str(legacy).expect("老配置必须兼容");
        assert!(old.default_new.is_none());
    }
}

#[cfg(test)]
mod favorite_order_tests {
    use super::{move_favorite, pin_favorite};
    use std::path::{Path, PathBuf};

    fn v() -> Vec<PathBuf> {
        vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")]
    }

    #[test]
    fn pin_moves_an_item_to_the_front() {
        let mut f = v();
        assert!(pin_favorite(&mut f, Path::new("c")));
        assert_eq!(f, vec![PathBuf::from("c"), PathBuf::from("a"), PathBuf::from("b")]);
    }

    /// 已在最前 / 不存在时不动，避免每次点置顶都白白置脏。
    #[test]
    fn pin_at_front_or_missing_is_a_noop() {
        let mut f = v();
        assert!(!pin_favorite(&mut f, Path::new("a")));
        assert!(!pin_favorite(&mut f, Path::new("zzz")));
        assert_eq!(f, v());
    }

    #[test]
    fn move_swaps_adjacent_and_clamps_at_the_ends() {
        let mut f = v();
        assert!(move_favorite(&mut f, Path::new("b"), -1));
        assert_eq!(f, vec![PathBuf::from("b"), PathBuf::from("a"), PathBuf::from("c")]);
        // 首项上移：越界不动。
        assert!(!move_favorite(&mut f, Path::new("b"), -1));
        // 末项下移：越界不动。
        assert!(!move_favorite(&mut f, Path::new("c"), 1));
        assert_eq!(f, vec![PathBuf::from("b"), PathBuf::from("a"), PathBuf::from("c")]);
    }
}

#[cfg(test)]
mod direct_open_tests {
    use super::is_direct_open_ext;
    use std::path::Path;

    #[test]
    fn launchers_and_protocols_open_directly() {
        for name in ["a.lnk", "b.URL", "c.exe", "d.appref-ms", "f.msi", "g.msix"] {
            assert!(is_direct_open_ext(Path::new(name)), "{name} 应直接执行");
        }
    }

    #[test]
    fn plain_data_files_go_through_the_open_with_dialog() {
        // 脚本依赖系统关联：没关联时直接执行会静默失败，应弹框。
        for name in ["a.docx", "b.txt", "c.pdf", "d.png", "e.zip", "noext",
                     "x.bat", "y.cmd", "z.ps1", "w.vbs"] {
            assert!(!is_direct_open_ext(Path::new(name)), "{name} 应弹打开方式框");
        }
    }
}

#[cfg(test)]
mod cloud_path_dispatch_tests {
    use super::{
        archive_source, begin_confirmed_cloud_logout, cloud_logout_blocks_clicks,
        filesystem_watch_allowed, is_cloud_listing_path, persisted_startup_paths, persistable_path,
        reader_source, request_cloud_logout, restorable_path_with_probe, CloudLogoutGate,
    };
    use std::path::{Path, PathBuf};
    use zenfile_core::model::Action;

    #[test]
    fn cloud_actions_carry_provider_ids_without_paths_or_urls() {
        assert!(matches!(
            Action::OpenCloudBrowser { provider: "pan123".into() },
            Action::OpenCloudBrowser { provider } if provider == "pan123"
        ));
        assert!(matches!(Action::CloseCloudLogin, Action::CloseCloudLogin));
        assert!(matches!(
            Action::OpenCloudLogin { provider: "mock".into() },
            Action::OpenCloudLogin { provider } if provider == "mock"
        ));
        assert!(matches!(
            Action::CloudLoginSubmit,
            Action::CloudLoginSubmit
        ));
        assert!(matches!(
            Action::CloudLogout { provider: "mock".into() },
            Action::CloudLogout { provider } if provider == "mock"
        ));
    }

    #[test]
    fn cloud_logout_modal_blocks_underlying_clicks_until_cancelled() {
        let mut ui = crate::cloud::ui::CloudUiState::default();
        assert!(!cloud_logout_blocks_clicks(&ui));

        ui.request_logout("mock");
        assert!(cloud_logout_blocks_clicks(&ui));

        ui.cancel_logout();
        assert!(!cloud_logout_blocks_clicks(&ui));
    }

    #[test]
    fn app_logout_request_does_not_create_worker_until_confirmed() {
        use crate::cloud::creds::Vault;
        use crate::cloud::provider::Session;
        use crate::cloud::ui::{CloudSessionJob, CloudUiState};
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "zf-app-logout-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let manager = Arc::new(crate::cloud::CloudManager::with_vault(Vault::new(
            root.clone(),
        )));
        manager
            .store_session(
                "mock",
                Session {
                    provider: "mock".into(),
                    account: "demo".into(),
                    secret: "session=demo".into(),
                    expires_at: None,
                },
            )
            .unwrap();
        let mut ui = CloudUiState::default();
        let mut jobs: HashMap<String, CloudSessionJob> = HashMap::new();

        assert_eq!(
            request_cloud_logout(&mut ui, None, &jobs, "mock"),
            CloudLogoutGate::Open
        );
        assert_eq!(ui.logout_confirm.as_deref(), Some("mock"));
        assert!(jobs.is_empty(), "request must not create a logout worker");
        assert!(manager.load_session("mock").unwrap().is_some());

        ui.cancel_logout();
        assert!(jobs.is_empty(), "cancel must not create a logout worker");
        assert!(manager.load_session("mock").unwrap().is_some());

        assert_eq!(
            request_cloud_logout(&mut ui, None, &jobs, "mock"),
            CloudLogoutGate::Open
        );
        assert!(begin_confirmed_cloud_logout(
            Arc::clone(&manager),
            &mut ui,
            None,
            &mut jobs,
            "mock".into(),
        ));
        assert!(ui.logout_confirm.is_none());
        assert!(jobs.contains_key("mock"), "confirm must enter deletion flow");

        let job = jobs.remove("mock").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            if let Some(result) = job.slot.lock().unwrap().take() {
                break result;
            }
            assert!(Instant::now() < deadline, "logout worker did not finish");
            std::thread::sleep(Duration::from_millis(5));
        };
        result.unwrap();
        assert!(manager.load_session("mock").unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn startup_path_guard_rejects_malformed_namespaces_before_local_probe() {
        for path in [
            "::{ZENFILE-CLOUD}:../bad",
            "::{zenfile-cloud}:mock/docs",
            "::{ZENFILE-CLOUD}/mock/docs",
            r"::{ZENFILE-CLOUD}\mock\docs",
            "::{ZENFILE-CLOUD}-mock",
        ] {
            assert!(!restorable_path_with_probe(Path::new(path), |_| {
                panic!("malformed cloud namespace reached local is_dir: {path}")
            }));
        }
    }

    #[test]
    fn nested_virtual_cloud_sources_fail_before_dispatch_and_persistence() {
        let archive = r"::{ZENFILE-ARCHIVE}:::{ZENFILE-CLOUD}-bad\|";
        let reader = r"::{ZENFILE-READER}:::{ZENFILE-CLOUD}-bad";
        assert!(archive_source(Path::new(archive)).is_some());
        assert!(reader_source(Path::new(reader)).is_some());

        for path in [archive, reader] {
            assert!(crate::cloud::path::malformed_cloud_namespace(Path::new(path)), "{path}");
            assert!(!filesystem_watch_allowed(Path::new(path)), "{path}");
            assert!(!persistable_path(Path::new(path)), "{path}");
            assert!(!restorable_path_with_probe(Path::new(path), |_| {
                panic!("nested cloud source reached local is_dir: {path}")
            }));
        }

        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        let paths = persisted_startup_paths([archive, reader, cloud.to_string_lossy().as_ref()]);
        assert_eq!(paths, vec![cloud]);
    }

    #[test]
    fn startup_path_guard_allows_valid_cloud_paths_without_local_probe() {
        for path in [
            PathBuf::from("::{ZENFILE-CLOUD}"),
            PathBuf::from("::{ZENFILE-CLOUD}:mock/docs"),
        ] {
            assert!(restorable_path_with_probe(&path, |_| {
                panic!("valid cloud path reached local is_dir: {}", path.display())
            }));
        }
    }

    #[test]
    fn persisted_startup_paths_filter_malformed_and_keep_valid_cloud() {
        let local = std::env::temp_dir().join(format!("zf-startup-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local);
        std::fs::create_dir_all(&local).unwrap();
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        let inputs = [
            local.to_string_lossy().into_owned(),
            "::{ZENFILE-CLOUD}:../bad".into(),
            cloud.to_string_lossy().into_owned(),
            "::{zenfile-cloud}:mock/docs".into(),
        ];
        let paths = persisted_startup_paths(inputs.iter().map(String::as_str));

        assert_eq!(paths, vec![local.clone(), cloud]);
        assert!(persistable_path(&local));
        assert!(persistable_path(&PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")));
        assert!(!persistable_path(Path::new("::{ZENFILE-CLOUD}:../bad")));
        assert!(!persistable_path(Path::new("::{ZENFILE-CLOUD}-bad")));
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn cloud_paths_dispatch_before_filesystem_enumeration() {
        assert!(is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}")));
        assert!(is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}:mock")));
        assert!(is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")));
    }

    #[test]
    fn cloud_paths_are_excluded_from_filesystem_watch_probes() {
        assert!(!filesystem_watch_allowed(&PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")));
        assert!(filesystem_watch_allowed(&PathBuf::from(r"C:\Users\Administrator")));
    }

    #[test]
    fn ordinary_and_invalid_paths_keep_filesystem_dispatch() {
        assert!(!is_cloud_listing_path(&PathBuf::from(r"C:\Users\Administrator")));
        assert!(!is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}:../bad")));
        assert!(!is_cloud_listing_path(&PathBuf::from("cloud")));
    }
}

#[cfg(test)]
mod cloud_download_tests {
    use super::cloud_download_spec;
    use std::path::{Path, PathBuf};
    use zenfile_core::model::{classify, Entry};

    #[test]
    fn cloud_download_spec_uses_current_entry_and_default_provider_directory() {
        let entry = Entry {
            name: "readme.txt".into(),
            path: PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt"),
            is_dir: false,
            size: 4 * 1024 * 1024,
            modified: 0,
            kind: classify(Path::new("readme.txt"), false),
            attributes: 0,
        };

        let spec = cloud_download_spec(&entry).expect("valid cloud file has a download spec");

        assert_eq!(spec.provider, "mock");
        assert_eq!(spec.remote_path, "/readme.txt");
        assert_eq!(spec.size, 4 * 1024 * 1024);
        assert_eq!(spec.dest.file_name().and_then(|name| name.to_str()), Some("readme.txt"));
        assert_eq!(spec.dest.parent().and_then(|path| path.file_name()).and_then(|name| name.to_str()), Some("mock"));
        assert_eq!(spec.dest.parent().and_then(Path::parent).and_then(|path| path.file_name()).and_then(|name| name.to_str()), Some("ZenFile"));
    }

    #[test]
    fn cloud_download_spec_rejects_directories_and_unknown_remote_paths() {
        let mut entry = Entry {
            name: "docs".into(),
            path: PathBuf::from("::{ZENFILE-CLOUD}:mock/docs"),
            is_dir: true,
            size: 0,
            modified: 0,
            kind: classify(Path::new("docs"), true),
            attributes: 0,
        };
        assert!(cloud_download_spec(&entry).is_none());
        entry.is_dir = false;
        entry.path = PathBuf::from("::{ZENFILE-CLOUD}:mock/../escape");
        assert!(cloud_download_spec(&entry).is_none());
    }
}

#[cfg(test)]
mod navigation_watch_tests {
    use super::{is_direct_parent, watch_result_is_current};
    use std::path::Path;

    #[test]
    fn stale_directory_watch_result_is_ignored() {
        assert!(!watch_result_is_current(7, 6));
    }

    #[test]
    fn current_directory_watch_result_is_accepted() {
        assert!(watch_result_is_current(7, 7));
    }

    #[test]
    fn back_restores_only_when_target_is_direct_parent() {
        assert!(is_direct_parent(
            Path::new(r"C:\parent\child"),
            Path::new(r"C:\parent")
        ));
        assert!(!is_direct_parent(
            Path::new(r"C:\parent\child"),
            Path::new(r"C:\other")
        ));
    }
}

#[cfg(test)]
mod working_set_trim_tests {
    use super::trim_due;
    use std::time::Duration;

    #[test]
    fn suspended_window_waits_for_the_trim_interval() {
        assert!(!trim_due(true, false, Duration::ZERO, Duration::from_secs(44)));
        assert!(trim_due(true, false, Duration::ZERO, Duration::from_secs(45)));
    }

    #[test]
    fn visible_window_requires_idle_time_and_trim_interval() {
        assert!(!trim_due(false, false, Duration::from_secs(11), Duration::from_secs(45)));
        assert!(!trim_due(false, false, Duration::from_secs(12), Duration::from_secs(44)));
        assert!(trim_due(false, false, Duration::from_secs(12), Duration::from_secs(45)));
    }

    #[test]
    fn busy_window_never_trims() {
        assert!(!trim_due(true, true, Duration::from_secs(90), Duration::from_secs(90)));
        assert!(!trim_due(false, true, Duration::from_secs(90), Duration::from_secs(90)));
    }
}


#[cfg(test)]
mod startup_critical_path_tests {
    use super::{
        apply_watch_result, atomic_write_file, merge_hash_cache, reset_watch_baseline,
        startup_baseline_for_mode, startup_state, startup_tasks_due,
        startup_tasks_for_ownership, HashCacheEntry, HotOwnership, Persisted,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use std::path::PathBuf;

    fn cache_entry(size: u64, mtime: u64, md5: &str) -> HashCacheEntry {
        HashCacheEntry {
            size,
            mtime,
            md5: md5.to_string(),
            sha1: format!("sha1-{md5}"),
            sha256: format!("sha256-{md5}"),
        }
    }

    #[test]
    fn startup_state_uses_the_loaded_snapshot_without_a_second_read() {
        let persisted = Persisted {
            silent_start: true,
            window: Some([12.0, 34.0, 900.0, 700.0]),
            maximized: true,
            ..Default::default()
        };

        let state = startup_state(&persisted);

        assert!(state.silent_start);
        assert_eq!(state.window, Some([12.0, 34.0, 900.0, 700.0]));
        assert!(state.maximized);
    }

    #[test]
    fn startup_tasks_wait_until_the_post_first_frame_deadline() {
        let now = Instant::now();
        assert!(!startup_tasks_due(true, None, now), "first frame only schedules");
        assert!(!startup_tasks_due(true, Some(now + Duration::from_millis(99)), now));
        assert!(startup_tasks_due(true, Some(now), now));
        assert!(startup_tasks_due(true, Some(now - Duration::from_millis(1)), now));
    }

    #[test]
    fn startup_tasks_do_not_run_when_not_pending() {
        let now = Instant::now();
        assert!(!startup_tasks_due(false, None, now));
        assert!(!startup_tasks_due(false, Some(now - Duration::from_secs(1)), now));
    }

    #[test]
    fn hot_handoff_arms_startup_tasks_only_for_the_main_owner() {
        assert!(startup_tasks_for_ownership(true, HotOwnership::Main));
        assert!(!startup_tasks_for_ownership(true, HotOwnership::Detached));
        assert!(!startup_tasks_for_ownership(false, HotOwnership::Main));
    }

    #[test]
    fn cold_start_skips_startup_baseline_capture_but_hot_start_captures_it() {
        let baseline = serde_json::json!({ "dark": true });
        let captured = startup_baseline_for_mode(false, || {
            panic!("cold start must not serialize a startup baseline");
        });
        assert!(captured.is_none());

        let captured = startup_baseline_for_mode(true, || Some(baseline.clone()));
        assert_eq!(captured, Some(baseline));
    }

    #[test]
    fn watch_baseline_updates_stamp_without_scheduling_a_refresh() {
        let now = Instant::now();
        let mut stamps = HashMap::from([(1u64, (10u64, 20u64))]);
        let mut pending = HashMap::from([(1u64, now)]);

        apply_watch_result(
            1,
            (30, 40),
            true,
            true,
            &mut stamps,
            &mut pending,
            now,
        );

        assert_eq!(stamps.get(&1), Some(&(30, 40)));
        assert!(!pending.contains_key(&1));
    }

    #[test]
    fn ordinary_watch_result_still_schedules_a_changed_directory() {
        let now = Instant::now();
        let mut stamps = HashMap::from([(1u64, (10u64, 20u64))]);
        let mut pending = HashMap::new();

        apply_watch_result(
            1,
            (30, 40),
            true,
            false,
            &mut stamps,
            &mut pending,
            now,
        );

        assert_eq!(stamps.get(&1), Some(&(30, 40)));
        assert_eq!(pending.get(&1), Some(&now));
    }

    #[test]
    fn atomic_hash_cache_write_replaces_the_target_and_leaves_no_temp() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hash-cache-atomic-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("hash_cache.json");
        std::fs::write(&target, br#"{"old":true}"#).unwrap();

        atomic_write_file(&target, br#"{"new":true}"#).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), br#"{"new":true}"#);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("hash_cache.json")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_hash_cache_write_failure_cleans_its_temp_file() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hash-cache-failure-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("hash_cache.json");
        std::fs::create_dir(&target).unwrap();

        let result = atomic_write_file(&target, br#"{"new":true}"#);

        assert!(result.is_err(), "renaming over a directory must fail");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("hash_cache.json")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_hash_cache_write_is_safe_for_concurrent_readers_and_writers() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hash-cache-concurrent-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("hash_cache.json");
        std::fs::write(&target, br#"{"payload":""}"#).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let reader_done = Arc::clone(&done);
        let reader_target = target.clone();
        let reader = std::thread::spawn(move || {
            let mut failures = Vec::new();
            while !reader_done.load(Ordering::Acquire) {
                match std::fs::read_to_string(&reader_target)
                    .map_err(|error| error.to_string())
                    .and_then(|body| {
                        serde_json::from_str::<serde_json::Value>(&body)
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    }) {
                    Ok(()) => {}
                    Err(error) => failures.push(error),
                }
                std::thread::yield_now();
            }
            failures
        });

        let mut writers = Vec::new();
        for writer in 0..8u64 {
            let target = target.clone();
            writers.push(std::thread::spawn(move || {
                for iteration in 0..24u64 {
                    let body = format!(
                        "{{\"writer\":{writer},\"iteration\":{iteration},\"payload\":\"{}\"}}",
                        "x".repeat(257 + (writer * 31 + iteration) as usize)
                    );
                    atomic_write_file(&target, body.as_bytes())
                        .unwrap_or_else(|error| panic!("writer {writer} failed: {error}"));
                }
            }));
        }
        for writer in writers {
            writer.join().unwrap();
        }
        done.store(true, Ordering::Release);
        let failures = reader.join().unwrap();

        assert!(failures.is_empty(), "reader observed torn writes: {failures:?}");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert!(saved["writer"].is_u64());
        assert!(saved["payload"].is_string());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("hash_cache.json")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_hash_load_merges_old_entries_without_replacing_live_ones() {
        let live_path = PathBuf::from("live.txt");
        let old_path = PathBuf::from("old.txt");
        let cache = Arc::new(Mutex::new(HashMap::from([(
            live_path.clone(),
            cache_entry(20, 200, "live"),
        )])));
        let loaded = HashMap::from([
            (live_path, cache_entry(10, 100, "stale")),
            (old_path.clone(), cache_entry(30, 300, "old")),
        ]);

        merge_hash_cache(&cache, loaded);

        let guard = cache.lock().unwrap();
        assert_eq!(guard.len(), 2);
        assert_eq!(guard[&old_path].md5, "old");
        let live = guard.iter().find(|(path, _)| path.as_os_str() == "live.txt").unwrap().1;
        assert_eq!(live.size, 20);
        assert_eq!(live.mtime, 200);
        assert_eq!(live.md5, "live");
    }

    #[test]
    fn reset_watch_baseline_clears_only_the_requested_tab() {
        let mut stamps = HashMap::from([(1u64, (10u64, 20u64)), (2, (30, 40))]);
        let mut pending = HashMap::from([(1u64, Instant::now()), (2, Instant::now())]);
        let mut inflight = HashMap::from([(1u64, 7u64), (2, 8)]);

        reset_watch_baseline(1, &mut stamps, &mut pending, &mut inflight);

        assert!(!stamps.contains_key(&1));
        assert!(!pending.contains_key(&1));
        assert!(!inflight.contains_key(&1));
        assert_eq!(stamps.get(&2), Some(&(30, 40)));
        assert!(pending.contains_key(&2));
        assert_eq!(inflight.get(&2), Some(&8));
    }
}

#[cfg(test)]
mod state_persistence_tests {
    use super::{
        Persisted, StateSaveQueue, StateSaveTicket, StateWriteControl, StateWriter,
        complete_before_deadline, initialized_persisted_snapshot,
        merge_persisted_with_disk, should_persist_state, state_temp_path,
        wait_for_state_save, write_state_file_at,
    };
    #[cfg(windows)]
    use super::acquire_state_file_mutex;
    use std::collections::HashSet;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use std::path::PathBuf;

    fn test_dir(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "zf-state-{label}-{}-{nonce}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn test_ticket() -> StateSaveTicket {
        let (_completion, receiver) = mpsc::channel();
        StateSaveTicket {
            generation: 1,
            receiver,
            control: std::sync::Arc::new(StateWriteControl::new()),
        }
    }

    fn persisted_with_view_mode(view_mode: &str) -> Persisted {
        Persisted {
            dark: true,
            view_mode: view_mode.to_string(),
            paths: vec!["C:\\Temp".to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn legacy_seventy_percent_zoom_migrates_to_one_once() {
        let mut legacy = Persisted::default();
        legacy.zoom = 0.7;
        let migrated = initialized_persisted_snapshot(legacy);
        assert_eq!(migrated.zoom, 1.0, "an untouched 70% profile must start at 100%");
        assert!(migrated.zoom_migrated);

        let mut chosen = Persisted::default();
        chosen.zoom = 0.7;
        chosen.zoom_migrated = true;
        assert_eq!(
            initialized_persisted_snapshot(chosen).zoom,
            0.7,
            "a zoom the user picked after the migration must survive",
        );
    }

    #[test]
    fn state_writer_serializes_persisted_snapshot_on_the_worker_thread() {
        let dir = test_dir("writer-persisted");
        let target = dir.join("state.json");
        let writer = StateWriter::spawn(target.clone());
        let mut ticket = writer
            .enqueue(persisted_with_view_mode("Details"), 1)
            .unwrap();

        wait_for_state_save(&mut ticket.receiver, Instant::now() + Duration::from_secs(2))
            .expect("writer must complete")
            .expect("persisted snapshot must serialize and write");

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["dark"], true);
        assert_eq!(saved["view_mode"], "Details");
        assert_eq!(saved["paths"], serde_json::json!(["C:\\Temp"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_normalization_materializes_layout_and_defaults_for_baseline() {
        let persisted: Persisted = serde_json::from_str(
            r#"{
                "dark": true,
                "show_nav": false,
                "show_preview": true,
                "view_mode": "Details",
                "sort": "Name",
                "desc": false,
                "zoom": 9.0,
                "rename_click_ms": 1,
                "dialog_bar": false
            }"#,
        )
        .unwrap();

        let snapshot = serde_json::to_value(initialized_persisted_snapshot(persisted)).unwrap();

        assert_eq!(snapshot["layout"]["show_nav"], false);
        assert_eq!(snapshot["layout"]["show_preview"], true);
        assert_eq!(
            snapshot["layout"]["blueprint_version"],
            zenfile_core::model::LAYOUT_BLUEPRINT_VERSION,
        );
        assert!(snapshot["columns"].is_object(), "default columns must be explicit in the baseline");
        assert_eq!(snapshot["zoom"], 2.0);
        assert_eq!(snapshot["rename_click_ms"], 200);
        assert_eq!(snapshot["dialog_mode"], 0);
    }

    #[test]
    fn app_persistence_snapshot_is_a_cloneable_in_memory_value() {
        let _: fn(&super::App) -> Option<Persisted> = super::App::persisted_snapshot;
        let snapshot = Persisted {
            dark: false,
            view_mode: "Details".to_string(),
            paths: vec!["C:\\Temp".to_string()],
            ..Default::default()
        };

        let cloned = snapshot.clone();

        assert!(!cloned.dark);
        assert_eq!(cloned.view_mode, "Details");
        assert_eq!(cloned.paths, vec!["C:\\Temp"]);
    }

    #[test]
    fn expired_deadline_skips_the_in_memory_snapshot_closure() {
        let result: Option<Persisted> = complete_before_deadline(
            Instant::now() - Duration::from_millis(1),
            || panic!("an expired deadline must not start snapshot construction"),
        );

        assert!(result.is_none());
    }

    #[test]
    fn deadline_rejects_snapshot_construction_that_finishes_after_the_budget() {
        let result = complete_before_deadline(Instant::now() + Duration::from_millis(5), || {
            std::thread::sleep(Duration::from_millis(30));
            Some(Persisted::default())
        });

        assert!(result.is_none(), "late snapshot construction must not be enqueued");
    }

    #[test]
    fn handoff_merge_keeps_unchanged_fields_from_the_latest_disk_state() {
        let baseline = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": true, "width": 220.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let current = baseline.clone();
        let disk = serde_json::json!({
            "dark": false,
            "layout": { "show_nav": false, "width": 320.0 },
            "window": [40.0, 50.0, 1100.0, 800.0]
        });

        assert_eq!(
            merge_persisted_with_disk(current, &baseline, disk),
            serde_json::json!({
                "dark": false,
                "layout": { "show_nav": false, "width": 320.0 },
                "window": [40.0, 50.0, 1100.0, 800.0]
            }),
        );
    }

    #[test]
    fn handoff_merge_keeps_user_changes_from_the_current_snapshot() {
        let baseline = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": true, "width": 220.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let current = serde_json::json!({
            "dark": false,
            "layout": { "show_nav": true, "width": 360.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let disk = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": false, "width": 320.0 },
            "window": [40.0, 50.0, 1100.0, 800.0]
        });

        assert_eq!(
            merge_persisted_with_disk(current, &baseline, disk),
            serde_json::json!({
                "dark": false,
                "layout": { "show_nav": false, "width": 360.0 },
                "window": [40.0, 50.0, 1100.0, 800.0]
            }),
        );
    }

    #[test]
    fn handoff_merge_falls_back_to_current_for_fields_missing_on_disk() {
        let baseline = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": true, "width": 220.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let current = serde_json::json!({
            "dark": false,
            "layout": { "show_nav": true, "width": 360.0 },
            "window": [10.0, 20.0, 900.0, 700.0],
            "new_field": "current-only"
        });
        let disk = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": false }
        });

        assert_eq!(
            merge_persisted_with_disk(current, &baseline, disk),
            serde_json::json!({
                "dark": false,
                "layout": { "show_nav": false, "width": 360.0 },
                "window": [10.0, 20.0, 900.0, 700.0],
                "new_field": "current-only"
            }),
        );
    }

    #[test]
    fn only_the_main_non_hot_window_generates_a_persistence_snapshot() {
        assert!(should_persist_state(true, false));
        assert!(!should_persist_state(false, false));
        assert!(!should_persist_state(true, true));
        assert!(!should_persist_state(false, true));
    }

    #[test]
    fn temporary_paths_are_unique_across_concurrent_writers() {
        let target = test_dir("temp-paths").join("state.json");
        let mut paths = HashSet::new();
        let mut threads = Vec::new();
        for _ in 0..8 {
            let target = target.clone();
            threads.push(std::thread::spawn(move || {
                (0..32)
                    .map(|_| state_temp_path(&target))
                    .collect::<Vec<_>>()
            }));
        }
        for thread in threads {
            for path in thread.join().unwrap() {
                assert_eq!(path.parent(), target.parent());
                assert!(paths.insert(path), "temporary path was reused");
            }
        }
        assert_eq!(paths.len(), 8 * 32);
    }

    #[test]
    fn concurrent_writes_leave_one_complete_json_document_and_no_temp_files() {
        let dir = test_dir("concurrent-write");
        let target = dir.join("state.json");
        let mut threads = Vec::new();
        for writer in 0..6_u32 {
            let target = target.clone();
            threads.push(std::thread::spawn(move || {
                for seq in 0..12_u32 {
                    let body = format!(
                        r#"{{"writer":{writer},"seq":{seq},"payload":"{}"}}"#,
                        "x".repeat(2048)
                    );
                    write_state_file_at(&target, &body)
                        .unwrap_or_else(|error| panic!("writer {writer} seq {seq}: {error}"));
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }

        let text = std::fs::read_to_string(&target).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(value["writer"].is_u64());
        assert!(value["seq"].is_u64());
        assert_eq!(value["payload"].as_str().unwrap().len(), 2048);

        let entries = std::fs::read_dir(&dir).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "temporary files must not remain");
        assert_eq!(entries[0].file_name(), target.file_name().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_replace_cleans_its_temporary_file() {
        let dir = test_dir("failed-replace");
        let target = dir.join("state.json");
        std::fs::create_dir(&target).unwrap();

        assert!(write_state_file_at(&target, r#"{"ok":true}"#).is_err());
        let entries = std::fs::read_dir(&dir).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "failed write left a temporary file");
        assert_eq!(entries[0].file_name(), target.file_name().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_wait_uses_a_real_bounded_channel_receive() {
        let (sender, mut receiver) = mpsc::channel();
        let slow_sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let _ = sender.send(());
        });

        let deadline = Instant::now() + super::EXIT_SAVE_WAIT;
        let started = Instant::now();
        let completed = wait_for_state_save(&mut receiver, deadline);
        let elapsed = started.elapsed();

        assert!(completed.is_none(), "slow sender must not be awaited to completion");
        assert!(
            elapsed < Duration::from_millis(300),
            "exit wait must return well before the slow sender, took {elapsed:?}",
        );
        slow_sender.join().unwrap();
    }

    #[test]
    fn ordinary_save_queue_holds_only_one_unfinished_ticket() {
        let mut queue = StateSaveQueue::default();
        let first = test_ticket();

        assert!(queue.push(first));
        assert!(!queue.push(test_ticket()), "a pending ordinary save must block enqueue");
        assert!(!queue.is_empty());

        queue.take();
        assert!(queue.is_empty());
        assert!(queue.push(test_ticket()), "a completed ticket must admit the latest snapshot");
    }

    #[test]
    fn exit_cancels_pending_ticket_before_queueing_the_final_snapshot() {
        let dir = test_dir("exit-priority");
        let target = dir.join("state.json");
        let writer = StateWriter::spawn(target.clone());
        let mut queue = StateSaveQueue::default();
        // Hold the process writer lock so the ordinary request is definitely
        // still pending when exit cancels it and queues the final snapshot.
        let writer_lock = super::STATE_WRITE_LOCK.lock().unwrap();
        let old = writer
            .enqueue(persisted_with_view_mode("Old"), 1)
            .unwrap();
        assert!(queue.push(old));

        // Simulate on_exit's ordering: cancel first, clear, then enqueue final.
        queue.cancel_pending();
        assert!(queue.is_empty());
        let final_save = writer.enqueue(persisted_with_view_mode("Final"), 2).unwrap();
        assert!(queue.push(final_save));
        drop(writer_lock);

        let mut final_ticket = queue.take().unwrap();
        wait_for_state_save(&mut final_ticket.receiver, Instant::now() + Duration::from_secs(5))
            .expect("final save must complete")
            .unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["view_mode"], "Final");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_writer_preserves_fifo_order_and_final_snapshot_wins() {
        let dir = test_dir("writer-fifo");
        let target = dir.join("state.json");
        let writer = super::StateWriter::spawn(target.clone());

        let old = writer
            .enqueue(persisted_with_view_mode("Old"), 1)
            .unwrap();
        let final_save = writer
            .enqueue(persisted_with_view_mode("Final"), 2)
            .unwrap();

        let mut completion_order = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while completion_order.len() < 2 && Instant::now() < deadline {
            if let Ok(result) = old.receiver.try_recv() {
                result.unwrap();
                completion_order.push(1);
            }
            if let Ok(result) = final_save.receiver.try_recv() {
                result.unwrap();
                completion_order.push(2);
            }
            if completion_order.len() < 2 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        assert_eq!(completion_order, vec![1, 2], "completions must follow FIFO enqueue order");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(
            saved["view_mode"], "Final",
            "the final queued snapshot must be the last writer",
        );
        let entries = std::fs::read_dir(&dir).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "writer must clean temporary files");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_writer_returns_failure_to_the_requesting_app() {
        let dir = test_dir("writer-failure");
        let target = dir.join("state.json");
        std::fs::create_dir(&target).unwrap();
        let writer = super::StateWriter::spawn(target.clone());

        let ticket = writer.enqueue(Persisted::default(), 1).unwrap();
        let result = ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(result.is_err(), "failed state write must be returned to App");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_merge_read_failure_returns_error_without_creating_the_target() {
        let dir = test_dir("merge-missing-disk");
        let target = dir.join("state.json");
        let writer = super::StateWriter::spawn(target.clone());
        let baseline = serde_json::json!({ "dark": true });
        let ticket = writer
            .enqueue_with_options(
                Persisted { dark: false, ..Default::default() },
                1,
                Some(baseline),
                false,
            )
            .unwrap();

        let error = ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();

        assert!(error.contains("read"), "failure must identify the disk read: {error}");
        assert!(!target.exists(), "a failed merge must not create state.json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_merge_parse_failure_preserves_the_existing_target() {
        let dir = test_dir("merge-invalid-disk");
        let target = dir.join("state.json");
        let original = "{this is not valid json";
        std::fs::write(&target, original).unwrap();
        let writer = super::StateWriter::spawn(target.clone());
        let baseline = serde_json::json!({ "dark": true });
        let ticket = writer
            .enqueue_with_options(
                Persisted { dark: false, ..Default::default() },
                1,
                Some(baseline),
                false,
            )
            .unwrap();

        let error = ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();

        assert!(error.contains("parse"), "failure must identify JSON parsing: {error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_merge_reads_the_latest_disk_document_before_writing() {
        let dir = test_dir("merge-latest-disk");
        let target = dir.join("state.json");
        std::fs::write(
            &target,
            r#"{"dark":false,"layout":{"show_nav":false},"disk_only":7}"#,
        )
        .unwrap();
        let writer = super::StateWriter::spawn(target.clone());
        let baseline_persisted = Persisted {
            layout: Some(zenfile_core::model::LayoutConfig {
                show_nav: true,
                nav_width: 220.0,
                ..Default::default()
            }),
            ..persisted_with_view_mode("Details")
        };
        let baseline = serde_json::to_value(baseline_persisted).unwrap();
        let current = Persisted {
            layout: Some(zenfile_core::model::LayoutConfig {
                show_nav: true,
                nav_width: 360.0,
                ..Default::default()
            }),
            ..persisted_with_view_mode("Details")
        };
        let ticket = writer
            .enqueue_with_options(current, 1, Some(baseline), false)
            .unwrap();

        ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["dark"], false);
        assert_eq!(saved["layout"]["show_nav"], false);
        assert_eq!(saved["layout"]["nav_width"], 360.0);
        assert_eq!(saved["disk_only"], 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ordinary_save_without_merge_replaces_an_unreadable_old_document() {
        let dir = test_dir("ordinary-overwrite");
        let target = dir.join("state.json");
        std::fs::write(&target, "not json").unwrap();
        let writer = super::StateWriter::spawn(target.clone());
        let ticket = writer
            .enqueue_with_options(
                Persisted { dark: true, ..Default::default() },
                1,
                None,
                false,
            )
            .unwrap();

        ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["dark"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_cleanup_removes_only_stale_temps_from_dead_processes() {
        let dir = test_dir("stale-temp-cleanup");
        let target = dir.join("state.json");
        let old_dead = dir.join("state.json.0.1.tmp");
        let old_active = dir.join(format!("state.json.{}.2.tmp", std::process::id()));
        let fresh_dead = dir.join("state.json.0.3.tmp");
        for path in [&old_dead, &old_active, &fresh_dead] {
            std::fs::write(path, b"temp").unwrap();
        }

        let now = std::time::SystemTime::now();
        let old = now - Duration::from_secs(6 * 60);
        for (path, modified) in [(&old_dead, old), (&old_active, old), (&fresh_dead, now)] {
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            let times = std::fs::FileTimes::new().set_modified(modified);
            file.set_times(times).unwrap();
        }

        super::cleanup_stale_state_temps(&target, now);

        assert!(!old_dead.exists(), "old temp from a dead process must be removed");
        assert!(old_active.exists(), "temp owned by a live process must be preserved");
        assert!(fresh_dead.exists(), "recent temp may still be active and must be preserved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timed_out_write_cancellation_is_non_blocking_and_leaves_cleanup_to_raii() {
        let dir = test_dir("cancel-nonblocking");
        let temp = dir.join("state.json.123.1.tmp");
        std::fs::write(&temp, b"partial").unwrap();
        let control = StateWriteControl::new();

        let started = Instant::now();
        control.cancel();
        let elapsed = started.elapsed();

        assert!(control.cancelled.load(std::sync::atomic::Ordering::Acquire));
        assert!(temp.exists(), "cancel must not synchronously remove the writer's temp file");
        assert!(elapsed < Duration::from_millis(50), "cancel must only publish an atomic flag");
        std::fs::remove_file(&temp).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hot_handoff_claims_persistence_and_tray_only_when_it_owns_the_main_slot() {
        use super::HotOwnership;

        assert_eq!(HotOwnership::from_claim(Some(true)), HotOwnership::Main);
        assert!(HotOwnership::Main.persist_paths());
        assert!(HotOwnership::Main.owns_tray());

        assert_eq!(HotOwnership::from_claim(Some(false)), HotOwnership::Detached);
        assert_eq!(HotOwnership::from_claim(None), HotOwnership::Detached);
        assert!(!HotOwnership::Detached.persist_paths());
        assert!(!HotOwnership::Detached.owns_tray());
    }

    #[test]
    fn state_retry_backoff_grows_and_is_bounded() {
        use super::next_state_retry_delay;

        assert_eq!(next_state_retry_delay(Duration::ZERO), Duration::from_millis(500));
        assert_eq!(
            next_state_retry_delay(Duration::from_millis(500)),
            Duration::from_secs(1),
        );
        assert_eq!(
            next_state_retry_delay(Duration::from_secs(8)),
            Duration::from_secs(8),
        );
    }

    #[test]
    fn exit_wait_budget_starts_before_serialization_not_after_enqueue() {
        let (sender, mut receiver) = mpsc::channel();
        let slow_sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let _ = sender.send(());
        });

        // Serialization consumed 100ms of the same 120ms exit budget.
        let deadline = Instant::now() + super::EXIT_SAVE_WAIT;
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        let completed = wait_for_state_save(&mut receiver, deadline);
        let elapsed = started.elapsed();

        assert!(completed.is_none(), "the remaining 20ms budget must time out");
        assert!(
            elapsed < Duration::from_millis(80),
            "exit wait restarted a fresh 120ms budget after serialization: {elapsed:?}",
        );
        slow_sender.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn named_mutex_is_released_when_guard_drops_while_thread_stays_alive() {
        use std::os::windows::ffi::OsStrExt;
        use std::sync::mpsc;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::CreateMutexW;

        // Keep the named object alive across thread A's Drop, as another
        // process with an open handle would. Otherwise CloseHandle destroys the
        // last handle and thread B silently creates a fresh mutex.
        let name = std::ffi::OsStr::new("Local\\ZenFile_StateJson_Write")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let keeper = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
        assert!(!keeper.is_null(), "failed to create keeper mutex handle");

        let (acquired_tx, acquired_rx) = mpsc::channel();
        let (drop_tx, drop_rx) = mpsc::channel();
        let (dropped_tx, dropped_rx) = mpsc::channel();
        let (keepalive_tx, keepalive_rx) = mpsc::channel();

        let thread_a = std::thread::spawn(move || {
            let guard = acquire_state_file_mutex()
                .expect("thread A must acquire the state mutex")
                .expect("thread A must not time out");
            acquired_tx.send(()).unwrap();
            drop_rx.recv().unwrap();
            drop(guard);
            dropped_tx.send(()).unwrap();
            // Keep the owning thread alive after Drop. Closing the handle alone
            // does not release ownership while this thread remains alive.
            keepalive_rx.recv().unwrap();
        });

        acquired_rx.recv().unwrap();
        drop_tx.send(()).unwrap();
        dropped_rx.recv().unwrap();

        let started = Instant::now();
        let guard_b = acquire_state_file_mutex().expect("thread B must acquire the state mutex");
        assert!(
            guard_b.is_some(),
            "thread B was blocked after thread A dropped its guard; Drop must call ReleaseMutex",
        );
        assert!(
            started.elapsed() < Duration::from_millis(80),
            "thread B did not acquire the mutex immediately after Drop",
        );
        drop(guard_b);

        keepalive_tx.send(()).unwrap();
        thread_a.join().unwrap();
        unsafe { CloseHandle(keeper) };
    }
}








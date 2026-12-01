#[cfg(test)]
mod archive_breadcrumb_tests {
    use super::*;

    #[test]
    fn archive_crumbs_are_human_readable() {
        let src = PathBuf::from(r"D:\mods\demo.zip");
        let root = archive_root(&src);
        let c = crumbs(&root);
        assert_eq!(c.first().map(|x| x.0.as_str()), Some("此电脑"));
        assert_eq!(c.last().map(|x| x.0.as_str()), Some("demo.zip"));
        assert!(!c.iter().any(|(l, _)| l.contains("ZENFILE-ARCHIVE")),
                "地址栏不能再出现虚拟路径原文: {c:?}");
        let inner = archive_child(&root, "assets/textures/a");
        let c2 = crumbs(&inner);
        let labels: Vec<&str> = c2.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels.last().copied(), Some("a"));
        assert!(labels.contains(&"assets") && labels.contains(&"textures"));
        // 每一段都能解析回同一个压缩包
        for (_, p) in &c2 {
            if let Some((s, _)) = archive_source(p) { assert_eq!(s, src); }
        }
    }
}

#[cfg(test)]
mod archive_view_tests {
    use super::*;

    fn sample() -> Vec<String> {
        // 典型的 Windows / 7-Zip 包：显式目录条目 + 子文件 + 多层 + 根文件。
        [
            "目录一/", "目录一/文件A.txt", "目录一/子目录A/",
            "目录一/子目录A/深层文件.txt", "目录一/子目录A/更深层/",
            "目录一/子目录A/更深层/最深层.txt", "目录二/",
            "目录二/数据.bin", "根目录说明.txt",
        ].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn explicit_directory_entries_do_not_duplicate() {
        let v = archive_view(&sample(), "", false, 1000);
        let names: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["目录一", "目录二", "根目录说明.txt"], "{names:?}");
        assert!(v[0].is_dir && v[1].is_dir && !v[2].is_dir);
        // 目录项的 rel 必须是可继续进入的包内路径，不能是空的或临时目录。
        assert_eq!(v[0].rel, "目录一");
    }

    #[test]
    fn every_level_is_reachable_and_shows_both_files_and_folders() {
        let names = sample();
        let l1 = archive_view(&names, "目录一", false, 1000);
        let n1: Vec<&str> = l1.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(n1, vec!["子目录A", "文件A.txt"], "{n1:?}");
        assert!(l1[0].is_dir && !l1[1].is_dir);

        let l2 = archive_view(&names, "目录一/子目录A", false, 1000);
        let n2: Vec<&str> = l2.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(n2, vec!["更深层", "深层文件.txt"], "{n2:?}");

        let l3 = archive_view(&names, "目录一/子目录A/更深层", false, 1000);
        assert_eq!(l3.len(), 1);
        assert_eq!(l3[0].name, "最深层.txt");
        assert!(!l3[0].is_dir);
        assert_eq!(l3[0].rel, "目录一/子目录A/更深层/最深层.txt");
    }

    #[test]
    fn flat_view_lists_all_levels_recursively() {
        let v = archive_view(&sample(), "", true, 1000);
        let rels: Vec<&str> = v.iter().map(|x| x.rel.as_str()).collect();
        assert!(rels.contains(&"目录一/子目录A/更深层/最深层.txt"), "{rels:?}");
        assert!(rels.contains(&"目录一/子目录A/更深层"));
        assert!(rels.contains(&"根目录说明.txt"));
        // 平铺下每行都带完整相对路径，可直接双击进入或打开。
        assert_eq!(v.iter().find(|x| x.rel == "目录一/子目录A/更深层/最深层.txt")
                   .unwrap().name, "目录一/子目录A/更深层/最深层.txt");
        assert!(v.iter().find(|x| x.rel == "目录一/子目录A/更深层").unwrap().is_dir);
        // 无重复
        let mut uniq = std::collections::HashSet::new();
        assert!(v.iter().all(|x| uniq.insert(x.rel.as_str())));
    }

    #[test]
    fn flat_view_can_start_from_a_subfolder() {
        let v = archive_view(&sample(), "目录一", true, 1000);
        assert!(v.iter().any(|x| x.name == "子目录A/更深层/最深层.txt"));
        assert!(v.iter().all(|x| !x.rel.starts_with("目录二")));
    }

    #[test]
    fn backslashes_dot_segments_and_traversal_are_normalized() {
        let names: Vec<String> = [
            "a\\b\\c.txt", "./a/b/d.txt", "../evil.txt",
            "a/b/../../escape.txt", "空目录/",
        ].iter().map(|s| s.to_string()).collect();
        let v = archive_view(&names, "", false, 1000);
        let n: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(n, vec!["a", "空目录"], "{n:?}");
        let flat = archive_view(&names, "", true, 1000);
        assert!(flat.iter().any(|x| x.rel == "a/b/c.txt"));
        assert!(flat.iter().any(|x| x.rel == "空目录" && x.is_dir));
        assert!(flat.iter().all(|x| !x.rel.contains("..")));
    }

    #[test]
    fn single_root_folder_expands_to_all_members_in_flat_mode() {
        // GitHub zip / 交付包：整包只有一个根目录，逐层模式顶层只有一行，
        // 宿主据此自动切到平铺，用户才能直接看到「一大堆」内容。
        let names: Vec<String> = [
            "repo/", "repo/.gitignore", "repo/README.md",
            "repo/src/", "repo/src/main.rs", "repo/src/lib.rs",
        ].iter().map(|s| s.to_string()).collect();
        let layered = archive_view(&names, "", false, 1000);
        assert_eq!(layered.len(), 1);
        assert!(layered[0].is_dir);
        let flat = archive_view(&names, "", true, 1000);
        assert_eq!(flat.len(), 6);
        assert!(flat.iter().all(|x| !x.rel.is_empty()));
        assert!(flat.iter().any(|x| x.rel == "repo/src/main.rs"));
    }

    #[test]
    fn limit_is_respected() {
        assert_eq!(archive_view(&sample(), "", true, 3).len(), 3);
    }
}

#[cfg(test)]
mod reader_path_tests {
    use super::*;

    #[test]
    fn reader_virtual_path_round_trips() {
        let src = PathBuf::from(r"D:\docs\notes.md");
        let v = reader_root(&src);
        assert_eq!(reader_source(&v), Some(src));
        assert!(is_virtual(&v));
        let c = crumbs(&v);
        assert_eq!(c.last().map(|x| x.0.as_str()), Some("notes.md"));
        assert!(!c.iter().any(|(l, _)| l.contains("ZENFILE-READER")));
    }

    #[test]
    fn ordinary_paths_are_not_reader_pages() {
        assert!(reader_source(Path::new(r"D:\docs\notes.md")).is_none());
    }
}

// ---------------------------------------------------------------------------
#[cfg(test)]
mod drive_name_tests {
    use super::*;

    #[test]
    fn caption_keeps_custom_label_and_letter() {
        assert_eq!(compose_drive_name("MyUSB", 'E'), "MyUSB (E:)");
        assert_eq!(compose_drive_name("移动硬盘", 'F'), "移动硬盘 (F:)");
        assert_eq!(compose_drive_name("备份盘", 'G'), "备份盘 (G:)");
    }

    #[test]
    fn display_name_never_loses_the_letter() {
        // No resolver is registered in the core crate's own test binary, so
        // the Win32 fallback is used. Only the shape is guaranteed here.
        let n = drive_display_name(Path::new("Q:\\"));
        assert!(n.ends_with("(Q:)"), "{n}");
        assert!(!n.is_empty());
    }

    #[test]
    fn invalidate_does_not_panic() { invalidate_volume_labels(); }
}

#[cfg(test)]
mod device_path_tests {
    use super::*;

    // 真实 WPD 设备 ID 含反斜杠、冒号、#、花括号，虚拟路径必须原样往返。
    const ID: &str = r"\?\usb#vid_04e8&pid_6860#123456#{6ac27878-a6fa-4155-ba85-f98f491d4f33}";

    #[test]
    fn device_root_round_trips_with_a_realistic_wpd_id() {
        let p = device_at("幻羽的手机", ID, "");
        let (name, id, inner) = device_source(&p).expect("must parse");
        assert_eq!(name, "幻羽的手机");
        assert_eq!(id, ID);
        assert_eq!(inner, "");
        assert!(is_virtual(&p));
        assert_eq!(folder_name(&p), "幻羽的手机");
    }

    #[test]
    fn device_child_appends_and_up_uses_the_same_encoding() {
        let root = device_at("Phone", ID, "");
        let dcim = device_child(&root, "DCIM");
        let cam = device_child(&dcim, "Camera");
        let (_, id, inner) = device_source(&cam).unwrap();
        assert_eq!(id, ID, "device id must survive navigation");
        assert_eq!(inner, "DCIM/Camera");
        assert_eq!(folder_name(&cam), "Camera");
        assert!(is_virtual(&cam));
    }

    #[test]
    fn device_crumbs_never_split_the_wpd_id_into_fake_levels() {
        let cam = device_at("Xiaomi 17", ID, "DCIM/Camera");
        let c = crumbs(&cam);
        let labels: Vec<&str> = c.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(labels, vec!["此电脑", "Xiaomi 17", "DCIM", "Camera"]);
        // Clicking any level must land on a path that still parses as a device.
        for (_, p) in &c[1..] {
            let (_, id, _) = device_source(p).expect("crumb target must be a device page");
            assert_eq!(id, ID);
        }
        assert_eq!(c[2].1, device_at("Xiaomi 17", ID, "DCIM"));
    }

    #[test]
    fn device_source_rejects_unrelated_paths() {
        assert!(device_source(Path::new(r"C:\Users\a.txt")).is_none());
        assert!(device_source(&this_pc_path()).is_none());
        assert!(device_source(Path::new("")).is_none());
        // 缺设备 ID 的残损虚拟路径不能当成有效页。
        let broken = PathBuf::from(format!("{VIRTUAL_DEVICE}:Phone||DCIM"));
        assert!(device_source(&broken).is_none());
    }

    #[test]
    fn device_names_with_pipe_are_normalised() {
        // 名称里的 `|` 会破坏 splitn，构造时统一替换成分隔符之外的字符。
        let p = device_at("A|B", ID, "");
        let (name, id, inner) = device_source(&p).expect("must still parse");
        assert_eq!(name, "A｜B");
        assert_eq!(id, ID, "device id must survive the pipe in the name");
        assert_eq!(inner, "");
    }
}

#[cfg(test)]
mod tasks_breadcrumb_tests {
    use super::*;

    #[test]
    fn task_manager_has_a_single_crumb_without_this_pc_prefix() {
        let c = crumbs(&tasks_path());
        assert_eq!(c.len(), 1, "任务管理器是独立工具页，不应挂此电脑前缀");
        assert_eq!(c[0].0, "任务管理器");
        assert_eq!(c[0].1, tasks_path());
    }
}

#[cfg(test)]
mod column_serde_tests {
    use super::*;
    #[test]
    fn widths_round_trip_in_json() {
        let c = ColumnConfig::default().set_width(ColumnId::Modified, 200.0);
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("widths"), "序列化必须含 widths: {s}");
        let back: ColumnConfig = serde_json::from_str(&s).unwrap();
        assert!((back.widths[1] - 200.0).abs() < 0.01);
        // 老配置无 widths 也能读，走默认宽度。
        let old = r#"{"order":["Name","Modified","Type","Size","Extension","Location"],"visible":[true,true,true,true,false,false]}"#;
        let migrated: ColumnConfig = serde_json::from_str(old).unwrap();
        assert!((migrated.widths[1] - 152.0).abs() < 0.01);
    }
}

#[cfg(test)]
mod split_tree_tests {
    use super::*;

    fn leaf(id: u64) -> Node {
        Node::Leaf(Pane { id, tabs: vec![Tab::new(id * 10, PathBuf::from(format!("C:/p{id}")))], active: 0 })
    }

    fn two_panes() -> Node {
        Node::Split { axis: Axis::Vertical, ratio: 0.5,
                      a: Box::new(leaf(1)), b: Box::new(leaf(2)) }
    }

    fn order(n: &Node) -> Vec<u64> {
        let mut v = Vec::new();
        n.leaf_ids(&mut v);
        v
    }

    #[test]
    fn swap_flips_the_two_halves() {
        let mut n = two_panes();
        assert_eq!(order(&n), vec![1, 2]);
        // 从任一半发起都能换
        assert!(n.swap_children_containing(1));
        assert_eq!(order(&n), vec![2, 1]);
        assert!(n.swap_children_containing(2));
        assert_eq!(order(&n), vec![1, 2]);
        // 单窗格没有可换的
        assert!(!leaf(9).swap_children_containing(9));
    }

    #[test]
    fn contains_leaf_walks_the_tree() {
        let n = two_panes();
        assert!(n.contains_leaf(1) && n.contains_leaf(2));
        assert!(!n.contains_leaf(3));
    }

    #[test]
    fn either_side_can_be_closed() {
        // 右边（b）关掉 → 剩左
        let mut n = two_panes();
        assert_eq!(n.close_leaf(2), Some(1));
        assert_eq!(order(&n), vec![1]);
        // 左边（a）关掉 → 剩右
        let mut n = two_panes();
        assert_eq!(n.close_leaf(1), Some(2));
        assert_eq!(order(&n), vec![2]);
        // 只剩一个窗格时不能再关
        let mut single = leaf(1);
        assert_eq!(single.close_leaf(1), None);
    }
}

#[cfg(test)]
mod reveal_tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> Entry {
        Entry {
            name: Path::new(path).file_name()
                .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            path: PathBuf::from(path),
            is_dir,
            size: 0,
            modified: 0,
            kind: FileKind::Other,
            attributes: 0,
        }
    }

    #[test]
    fn apply_reveal_selects_the_target_and_sets_scroll() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.push_batch(vec![
            entry("C:/d/a.txt", false),
            entry("C:/d/b.txt", false),
            entry("C:/d/c.txt", false),
        ]);
        v.reindex();
        v.reveal = Some(PathBuf::from("C:/d/b.txt"));
        assert!(v.apply_reveal(20.0, 1));
        assert!(v.selection.contains(&PathBuf::from("C:/d/b.txt")));
        assert_eq!(v.reveal_offset, Some(20.0));
        assert!(v.reveal.is_none(), "命中后必须消费掉目标");
    }

    #[test]
    fn apply_reveal_keeps_waiting_when_target_absent_then_hits() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.push_batch(vec![entry("C:/d/a.txt", false)]);
        v.reindex();
        v.reveal = Some(PathBuf::from("C:/d/late.txt"));
        assert!(!v.apply_reveal(20.0, 1), "目标还没到，不能消费");
        assert!(v.reveal.is_some());
        // 流式枚举补上目标之后应命中
        v.push_batch(vec![entry("C:/d/late.txt", false)]);
        v.reindex();
        assert!(v.apply_reveal(20.0, 1));
        assert!(v.selection.contains(&PathBuf::from("C:/d/late.txt")));
        assert_eq!(v.reveal_offset, Some(20.0));
    }

    #[test]
    fn begin_load_keeps_reveal_for_the_async_result() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.reveal = Some(PathBuf::from("C:/d/x.txt"));
        v.begin_load(7);
        assert_eq!(v.reveal, Some(PathBuf::from("C:/d/x.txt")),
                   "异步枚举前设置的 reveal 不能被 begin_load 清掉");
    }

    #[test]
    fn restore_selection_waits_for_complete_listing_without_moving_scroll() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.begin_load(7);
        v.restore_selection = Some(PathBuf::from("C:/d/child"));
        v.restore_scroll_offset = Some(180.0);
        v.push_batch(vec![entry("C:/d/a.txt", false)]);
        v.reindex();
        assert!(!v.apply_restore_selection());
        assert_eq!(v.restore_scroll_offset, Some(180.0));

        v.push_batch(vec![entry("C:/d/child", true)]);
        v.reindex();
        assert!(!v.apply_restore_selection(), "首批出现不能提前固定选择锚点");
        assert!(v.restore_selection.is_some());
        v.complete = true;
        assert!(v.apply_restore_selection());
        assert_eq!(v.selection, HashSet::from([PathBuf::from("C:/d/child")]));
        assert_eq!(v.anchor, Some(0));
        assert!(v.restore_selection.is_none());
        assert_eq!(v.restore_scroll_offset, Some(180.0));
    }

    #[test]
    fn restore_selection_drops_a_missing_source_after_load() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.begin_load(7);
        v.restore_selection = Some(PathBuf::from("C:/d/deleted"));
        v.complete = true;
        assert!(!v.apply_restore_selection());
        assert!(v.restore_selection.is_none());
        assert!(v.selection.is_empty());
    }

    #[test]
    fn restore_requests_do_not_leak_into_the_next_navigation() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.restore_selection = Some(PathBuf::from("C:/d/child"));
        v.restore_scroll_offset = Some(180.0);
        v.begin_load(8);
        assert!(v.restore_selection.is_none());
        assert!(v.restore_scroll_offset.is_none());
    }

    #[test]
    fn restore_scroll_waits_until_the_listing_is_complete() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.restore_scroll_offset = Some(180.0);
        assert_eq!(v.take_restore_scroll_offset(), None);
        assert_eq!(v.restore_scroll_offset, Some(180.0));
        v.complete = true;
        assert_eq!(v.take_restore_scroll_offset(), Some(180.0));
        assert!(v.restore_scroll_offset.is_none());
    }

    #[test]
    fn only_restore_actions_advance_the_navigation_animation_token() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.restart_restore_animation();
        assert_eq!(v.restore_animation, 1);
        v.begin_load(8);
        assert_eq!(v.restore_animation, 1);
        v.restart_restore_animation();
        assert_eq!(v.restore_animation, 2);
    }
}

#[cfg(test)]
mod bar_button_edit_tests {
    use super::*;

    /// 「按钮清单」页的 ▲▼✕ 与按钮库都走这三个方法，顺序语义必须对得上：
    /// 上移一格 = move 到 gap(i-1)，下移一格 = move 到 gap(i+2)（源移除后
    /// 目标下标前移一位），追加 = insert 到 usize::MAX（夹到末尾）。
    #[test]
    fn move_and_remove_keep_the_expected_order() {
        let mut c = LayoutConfig::default();
        // 文件操作栏默认有 10 个按钮。
        let bar = c.blocks(LayoutDock::Top).into_iter()
            .find(|b| b.kind == LayoutKind::CommandBar).map(|b| b.id).expect("命令栏");
        let orig: Vec<LayoutButton> = c.bar_buttons(bar).iter().map(|x| x.btn).collect();
        assert!(orig.len() >= 3);

        // 上移第二个按钮到第一位。
        let second_id = c.bar_buttons(bar)[1].id;
        assert!(c.move_bar_button(second_id, bar, 0));
        let after_up: Vec<LayoutButton> = c.bar_buttons(bar).iter().map(|x| x.btn).collect();
        assert_eq!(after_up[0], orig[1], "第二个应上移到首位");
        assert_eq!(after_up[1], orig[0], "原来的第一个后移");

        // 下移：现在第一位（是原第二个）下移一格，回到原位。
        let first_id = c.bar_buttons(bar)[0].id;
        assert!(c.move_bar_button(first_id, bar, 2));
        let back: Vec<LayoutButton> = c.bar_buttons(bar).iter().map(|x| x.btn).collect();
        assert_eq!(back, orig, "上移再下移应回到原顺序");

        // 删除一项。
        let del_id = c.bar_buttons(bar)[0].id;
        let removed = c.remove_bar_button(del_id);
        assert!(removed.is_some());
        assert_eq!(c.bar_buttons(bar).len(), orig.len() - 1);
        assert!(!c.bar_buttons(bar).iter().any(|x| x.id == del_id));
    }

    #[test]
    fn palette_add_appends_to_the_end() {
        let mut c = LayoutConfig::default();
        let bar = c.blocks(LayoutDock::Top).into_iter()
            .find(|b| b.kind == LayoutKind::CommandBar).map(|b| b.id).expect("命令栏");
        let n = c.bar_buttons(bar).len();
        let id = c.insert_bar_button(bar, usize::MAX, LayoutButton::Search).expect("追加");
        let list = c.bar_buttons(bar);
        assert_eq!(list.len(), n + 1);
        assert_eq!(list.last().unwrap().id, id, "新按钮落在末尾");
        assert_eq!(list.last().unwrap().btn, LayoutButton::Search);
    }
}

#[test]
fn cloud_paths_round_trip_without_allowing_traversal() {
    use std::path::Path;
    let root = cloud_provider_root("pan123").unwrap();
    assert_eq!(root, PathBuf::from("::{ZENFILE-CLOUD}:pan123"));
    assert_eq!(cloud_source(&root), Some(("pan123".into(), String::new())));

    let child = cloud_child(&root, "照片 2026").unwrap();
    assert_eq!(cloud_source(&child), Some(("pan123".into(), "照片 2026".into())));
    let nested = cloud_child(&child, "旅行#1").unwrap();
    assert_eq!(cloud_source(&nested), Some(("pan123".into(), "照片 2026/旅行#1".into())));
    assert!(is_cloud(&nested));

    for bad in ["", ".", "..", "../x", "a/b", "a\\b", "C:", "a|b"] {
        assert!(cloud_child(&root, bad).is_none(), "must reject {bad:?}");
    }
    assert!(cloud_provider_root("").is_none());
    assert!(cloud_provider_root("pan/123").is_none());
    assert!(!is_cloud(Path::new("C:\\cloud")));
}

#[cfg(test)]
mod special_file_tests {
    use super::{special_file_flags, NtfsMarker};

    #[test]
    fn classifies_hidden_system_and_ntfs_special_attributes() {
        let flags = special_file_flags(
            ".protected",
            0x2 | 0x4 | 0x200 | 0x400 | 0x800 | 0x4000,
        );
        assert!(flags.hidden);
        assert!(flags.system);
        assert_eq!(flags.ntfs, [
            Some(NtfsMarker::Compressed),
            Some(NtfsMarker::Encrypted),
            Some(NtfsMarker::Sparse),
            Some(NtfsMarker::Reparse),
        ]);
    }

    #[test]
    fn ordinary_and_archive_only_files_have_no_special_markers() {
        let ordinary = special_file_flags("readme.txt", 0x80);
        assert!(!ordinary.hidden);
        assert!(!ordinary.system);
        assert_eq!(ordinary.ntfs, [None; 4]);

        let dotfile = special_file_flags(".gitignore", 0);
        assert!(dotfile.hidden);
        assert!(!dotfile.system);
        assert_eq!(dotfile.ntfs, [None; 4]);
    }
}


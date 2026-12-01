#[cfg(test)]
mod crumb_tests {
    use super::*;

    #[test]
    fn crumbs_do_not_ellipsize_while_they_fit() {
        // 8 段、每段 60px：总宽 8*60 + 7*14 = 578，远小于 900。
        // 旧实现只要「段数 > 5」就折叠，这里必须全部显示。
        let widths = vec![60.0; 8];
        let (shown, hidden) = collapse_crumbs(&widths, 900.0);
        assert_eq!(shown, (0..8).collect::<Vec<_>>());
        assert!(hidden.is_empty());
    }

    #[test]
    fn crumbs_collapse_only_the_middle_when_too_wide() {
        let widths = vec![60.0; 12];
        let (shown, hidden) = collapse_crumbs(&widths, 400.0);
        assert_eq!(shown.first().copied(), Some(0));
        assert_eq!(shown.last().copied(), Some(11));
        assert!(!hidden.is_empty());
        // 折叠后必须真的放得下，且保留至少三段
        assert!(shown.len() >= 3);
        let w: f32 = shown.iter().map(|&i| widths[i]).sum::<f32>()
            + 18.0 + 14.0 * (shown.len() + 1) as f32;
        assert!(w <= 400.0, "折叠后仍超宽: {w}");
        // 被折叠的下标连续且不含首尾
        assert_eq!(hidden.len() + shown.len(), 12);
        assert!(!hidden.contains(&0) && !hidden.contains(&11));
    }

    #[test]
    fn folder_dropdown_lists_only_folders_with_icons() {
        let dir = std::env::temp_dir().join(format!("zf_crumb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Alpha")).unwrap();
        std::fs::create_dir_all(dir.join("Beta")).unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let spec = CrumbSpec { label: "dir".into(), target: CrumbTarget::Path(dir.clone()) };
        let items = crumb_choices(&spec, false, false);
        // 目录栏只列文件夹，文件不出现在层级导航里。
        assert!(items.iter().any(|c| c.label == "Alpha"));
        assert!(!items.iter().any(|c| c.label == "notes.txt"));
        let alpha = items.iter().find(|c| c.label == "Alpha").unwrap();
        assert!(matches!(alpha.icon, CrumbIcon::Color(ColorIcon::Folder)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_dropdown_lists_every_section() {
        let spec = CrumbSpec { label: "设置".into(), target: CrumbTarget::Section(0) };
        let items = crumb_choices(&spec, false, false);
        assert_eq!(items.len(), SETTINGS_SECTIONS.len());
        assert!(matches!(items[2].target, CrumbTarget::Section(2)));
    }

    #[test]
    fn cloud_provider_crumb_uses_display_name_without_changing_model() {
        let root = cloud_provider_root("pan123").unwrap();
        assert_eq!(cloud_crumb_label("pan123".into(), &root), "123 云盘");
        assert_eq!(cloud_crumb_label("文档".into(), &root.join("文档")), "文档");
    }

    #[test]
    fn address_routes_cloud_before_local_parser_and_preserves_local_paths() {
        let local = std::env::temp_dir().join(format!("zf-address-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local);
        std::fs::create_dir_all(&local).unwrap();

        assert_eq!(address_target("云盘", &local), Some(cloud_root()));
        assert_eq!(
            address_target("::{ZENFILE-CLOUD}", &local),
            Some(cloud_root())
        );
        let provider = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert_eq!(address_target(provider.to_str().unwrap(), &local), Some(provider.clone()));
        assert_eq!(
            address_target("child", &provider),
            Some(PathBuf::from("::{ZENFILE-CLOUD}:mock/docs/child"))
        );
        assert_eq!(address_target("../bad", &provider), None);
        assert_eq!(address_target(local.to_str().unwrap(), &provider), Some(local.clone()));
        assert_eq!(address_target(local.to_str().unwrap(), &local), Some(local.clone()));
        assert_eq!(address_target("::{ZENFILE-CLOUD}:../bad", &local), None);

        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn cloud_crumb_dropdown_returns_empty_without_local_enumeration() {
        for path in [cloud_root(), PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")] {
            let spec = CrumbSpec {
                label: "cloud".into(),
                target: CrumbTarget::Path(path),
            };
            assert!(crumb_choices(&spec, false, false).is_empty());
        }
    }

    #[test]
    fn address_env_expansion_rechecks_cloud_namespace_before_local_probes() {
        let local = std::env::temp_dir().join(format!("zf-address-env-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local);
        std::fs::create_dir_all(local.join("existing")).unwrap();
        let key = "ZF_TASK5_FIX2_ADDRESS_CLOUD";
        let previous = std::env::var_os(key);

        std::env::set_var(key, "::{ZENFILE-CLOUD}:mock/docs");
        assert_eq!(
            address_target(&format!("%{key}%"), &local),
            Some(PathBuf::from("::{ZENFILE-CLOUD}:mock/docs"))
        );

        // Normalizing this malformed expansion used to produce the existing
        // local directory and therefore prove that a local probe happened.
        std::env::set_var(key, "::{ZENFILE-CLOUD}/../existing");
        assert_eq!(address_target(&format!("%{key}%"), &local), None);

        match previous {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn local_properties_fallback_uses_injected_enumeration_order_not_entries_first() {
        let dir = PathBuf::from(r"C:\Temp\zf-properties-order");
        let enumerated_first = dir.join("z-first.txt");
        let entries_first = dir.join("a.txt");

        assert_eq!(
            properties_fallback_target_with_local(
                &dir,
                None,
                Some(&entries_first),
                Some(&enumerated_first),
            ),
            Some(enumerated_first.clone())
        );
        let selected = dir.join("selected.txt");
        assert_eq!(
            properties_fallback_target_with_local(
                &dir,
                Some(&selected),
                Some(&entries_first),
                Some(&enumerated_first),
            ),
            Some(selected)
        );
        assert_eq!(
            properties_fallback_target_with_local(&dir, None, None, None),
            Some(dir)
        );
    }

    #[test]
    fn cloud_properties_fallback_uses_entries_or_virtual_path_only() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        let child = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs/child");
        let injected_local = PathBuf::from(r"C:\Temp\must-not-be-used");
        assert_eq!(
            properties_fallback_target_with_local(
                &cloud,
                None,
                Some(&child),
                Some(&injected_local),
            ),
            Some(child.clone())
        );
        assert_eq!(
            properties_fallback_target_with_local(&cloud, None, None, Some(&injected_local)),
            Some(cloud.clone())
        );
        assert_eq!(
            properties_fallback_target_with_local(
                Path::new("::{ZENFILE-CLOUD}-bad"),
                None,
                Some(&child),
                Some(&injected_local),
            ),
            None
        );
        assert_eq!(
            properties_fallback_target(&cloud, None, Some(&child)),
            Some(child.clone())
        );
        assert_eq!(
            properties_fallback_target(&cloud, None, None),
            Some(cloud.clone())
        );
        assert_eq!(
            properties_fallback_target(Path::new("::{ZENFILE-CLOUD}-bad"), None, Some(&child)),
            None
        );
    }

    #[test]
    fn cloud_properties_fallback_never_probes_local_directory() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert!(!properties_probe_allowed(&cloud));
        assert!(properties_probe_allowed(Path::new(r"C:\Temp")));
        for malformed in [
            "::{zenfile-cloud}:mock/docs",
            "::{ZENFILE-CLOUD}/mock/docs",
            r"::{ZENFILE-CLOUD}\mock\docs",
            "::{ZENFILE-CLOUD}-mock",
        ] {
            assert!(!properties_probe_allowed(Path::new(malformed)), "{malformed}");
        }
    }

    #[test]
    fn cloud_folder_preview_is_blocked_before_local_listing() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert!(!folder_listing_allowed(&cloud));
        assert!(folder_listing_allowed(Path::new(r"C:\Temp")));
    }

    #[test]
    fn cloud_entry_preview_is_blocked_before_decoder_or_shell_thumbnail() {
        let entry = Entry {
            name: "readme.txt".into(),
            path: PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt"),
            is_dir: false,
            size: 1,
            modified: 0,
            kind: zenfile_core::model::FileKind::Text,
            attributes: 0,
        };
        assert!(!preview_local_allowed(&entry));
    }

    #[test]
    fn cloud_drag_is_blocked_before_ole_or_local_metadata() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt");
        assert!(!crate::cloud::path::local_paths_allowed(std::slice::from_ref(&cloud)));
        assert!(crate::cloud::path::local_paths_allowed(&[PathBuf::from(r"C:\Temp\local.txt")]));
        assert!(build_drag_icon(&[cloud]).is_none());
    }

    #[test]
    fn cloud_current_directory_remains_a_pure_split_navigation_target() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert_eq!(split_fallback_target(&cloud), Some(cloud));
    }
}

#[cfg(test)]
mod crumb_item_tests {
    use super::*;

    #[test]
    fn ellipsis_sits_where_the_hidden_segments_were() {
        let shown = vec![0, 1, 2, 7, 13, 14];
        let hidden = vec![3, 4, 5, 6, 8, 9, 10, 11, 12];
        let items = crumb_items(&shown, &hidden);
        let ell = items.iter().position(|x| x.is_none()).unwrap();
        assert_eq!(items[ell - 1], Some(2));
        assert_eq!(items[ell + 1], Some(7));
        assert_eq!(items.last(), Some(&Some(14)));
    }

    #[test]
    fn no_ellipsis_when_nothing_is_hidden() {
        assert_eq!(crumb_items(&[0, 1, 2], &[]), vec![Some(0), Some(1), Some(2)]);
    }
}

#[cfg(test)]
mod crumb_fade_tests {
    use super::*;

    fn at() -> Pos2 { egui::pos2(10.0, 20.0) }

    #[test]
    fn live_crumb_menu_keeps_its_directory_data() {
        assert_eq!(active_crumb_menu(Some((MenuId::Crumbs(2), at())), None, 0.0), Some(2));
        assert_eq!(active_crumb_menu(Some((MenuId::TabBar, at())), None, 0.0), None);
    }

    #[test]
    fn closing_fade_keeps_directory_data_until_alpha_reaches_zero() {
        let exit = Some((MenuId::Crumbs(3), at()));
        assert_eq!(active_crumb_menu(None, exit, 1.0), Some(3));
        assert_eq!(active_crumb_menu(None, exit, 0.25), Some(3));
        assert_eq!(active_crumb_menu(None, exit, 0.0005), None);
        assert_eq!(active_crumb_menu(None, exit, 0.0), None);
    }

    #[test]
    fn other_menus_never_request_crumb_data_during_fade() {
        assert_eq!(active_crumb_menu(None, Some((MenuId::TabBar, at())), 1.0), None);
        assert_eq!(active_crumb_menu(None, None, 1.0), None);
    }
}

#[cfg(test)]
mod shell_settings_tests {
    use super::*;

    #[test]
    fn visible_sections_are_pinyin_sorted_and_reclassified() {
        assert_eq!(SETTINGS_SECTIONS.len(), NAV_COUNT);
        let labels: Vec<&str> = SETTINGS_SECTIONS.iter().map(|s| s.0).collect();
        assert_eq!(labels, ["插件", "任务栏", "系统", "右键菜单", "资源管理器"]);
        let mut sorted = labels.clone();
        sorted.sort_by(|a, b| settings_sort_key(a).cmp(&settings_sort_key(b)));
        assert_eq!(labels, sorted);
        assert_eq!(NAV_INTERNAL[NAV_PLUGINS], {
            #[cfg(feature = "plugins")] { SEC_PLUGINS }
            #[cfg(not(feature = "plugins"))] { usize::MAX }
        });
        assert_eq!(NAV_INTERNAL[NAV_SYSTEM], SEC_SYSTEM);
        assert_eq!(NAV_INTERNAL[NAV_MENU], SEC_MENU);
        assert_eq!(NAV_INTERNAL[NAV_EXPLORER], SEC_GENERAL);
    }

    #[test]
    fn hidden_pages_stay_in_their_visible_category() {
        assert_eq!(settings_nav_for(SEC_LOOK), NAV_EXPLORER);
        assert_eq!(settings_nav_for(SEC_LAYOUT), NAV_EXPLORER);
        assert_eq!(settings_nav_for(SEC_CLOUD), NAV_PLUGINS);
        assert_eq!(settings_nav_for(SEC_INDEX), NAV_PLUGINS);
        assert_eq!(settings_nav_for(SEC_MENU), NAV_MENU);
        let explorer = nav_children(NAV_EXPLORER);
        assert!(explorer.iter().any(|c| c.label == "常规" && c.section == SEC_GENERAL));
        assert!(explorer.iter().any(|c| c.label == "快捷键" && c.section == SEC_SHORTCUTS));
        let system = nav_children(NAV_SYSTEM);
        assert_eq!(system.len(), SYSTEM_PAGE_COUNT);
        assert_eq!(system[0].label, "系统");
        assert_eq!(system[1].label, "个性化");
        assert!(system.iter().all(|c| c.system_page.is_some()));
    }

    #[test]
    fn pinyin_initial_covers_visible_and_group_names() {
        assert_eq!(pinyin_initial("插件"), b'C');
        assert_eq!(pinyin_initial("任务栏"), b'R');
        assert_eq!(pinyin_initial("系统"), b'X');
        assert_eq!(pinyin_initial("右键菜单"), b'Y');
        assert_eq!(pinyin_initial("资源管理器"), b'Z');
        assert_eq!(pinyin_initial("关于 ZenFile"), b'G');
    }

    /// 分区下标重排过一次，`sec == 2` 从「插件」静默变成「曲线」：插件面包屑
    /// 挂到了曲线页，插件页反而丢了面包屑和标题。常量表救不了裸数字，所以这里
    /// 直接扫源码把它焊死——任何按分区号做的比较/取表都必须走 `SEC_*`。
    #[test]
    fn section_offsets_are_never_compared_as_bare_numbers() {
        let sep = format!("{}{}", " ==", " ");
        let mut bad: Vec<String> = Vec::new();
        for (file, src) in [("ui.rs", include_str!("../../ui.rs")), ("app.rs", include_str!("../../app.rs"))] {
            for (i, line) in src.lines().enumerate() {
                // 注释里的举例不算（`// 使 sec == SEC_PLUGINS 恒 false`）。
                let code = line.split("//").next().unwrap_or(line);
                let needles = [format!("sec{sep}"), format!("settings_section{sep}")];
                for needle in needles {
                    if let Some(pos) = code.find(&needle) {
                        let tail = code[pos + needle.len()..].trim_start();
                        if tail.starts_with(|c: char| c.is_ascii_digit()) {
                            bad.push(format!("{file}:{}: {}", i + 1, line.trim()));
                        }
                    }
                }
                if let Some(pos) = code.find("SETTINGS_SECTIONS[") {
                    let tail = &code[pos + "SETTINGS_SECTIONS[".len()..];
                    if tail.starts_with(|c: char| c.is_ascii_digit()) {
                        bad.push(format!("{file}:{}: {}", i + 1, line.trim()));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "分区下标必须走 SEC_* 常量，禁止裸数字：{bad:#?}");
    }

    #[test]
    fn shell_toggle_indices_cover_seven_plus_five() {
        // 七个接管项 0..7（含 Win+E、打开文件夹）、五个扩展名分组 8..12。
        for i in 0..13u8 {
            let a = Action::ToggleShellBit(i);
            assert!(matches!(a, Action::ToggleShellBit(_)));
        }
        assert_eq!(crate::loader::ASSOC_GROUPS.len(), 5);
    }
}

#[cfg(test)]
mod inline_edit_tests {
    use super::*;

    #[test]
    fn edit_box_follows_the_text_length() {
        let nr = Rect::from_min_max(egui::pos2(60.0, 100.0), egui::pos2(500.0, 126.0));
        let short = inline_edit_rect(ViewMode::Details, nr, 30.0, 12.0);
        let long = inline_edit_rect(ViewMode::Details, nr, 260.0, 12.0);
        assert!(long.width() > short.width(), "{} vs {}", long.width(), short.width());
        // 文本宽 + 左右内边距 + 4 的余量。
        assert!((short.width() - (30.0 + RENAME_PAD * 2.0 + 4.0)).abs() < 0.01);
        // 框向左右各扩 RENAME_PAD，文字仍从原名称位置起笔，不会压住描边。
        assert_eq!(short.left(), nr.left() - RENAME_PAD);
        assert!((short.center().y - nr.center().y).abs() < 0.01);
        assert!(short.height() <= nr.height());
    }

    #[test]
    fn edit_box_never_exceeds_the_name_column() {
        let nr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(150.0, 24.0));
        let r = inline_edit_rect(ViewMode::List, nr, 9999.0, 12.0);
        // 框左移了 RENAME_PAD，右缘必须仍在名称列内。
        assert!(r.right() <= nr.right() + 0.01, "右缘越界：{} > {}", r.right(), nr.right());
    }

    #[test]
    fn icons_view_keeps_the_two_line_label_rect() {
        let nr = Rect::from_min_max(egui::pos2(10.0, 60.0), egui::pos2(110.0, 100.0));
        assert_eq!(inline_edit_rect(ViewMode::Large, nr, 20.0, 12.0), nr);
    }

    #[test]
    fn edit_box_tolerates_a_collapsed_row() {
        let nr = Rect::from_min_max(egui::pos2(0.0, 100.0), egui::pos2(150.0, 104.0));
        let r = inline_edit_rect(ViewMode::Details, nr, 40.0, 12.0);
        assert!(r.height() >= 20.0 && r.height().is_finite());
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn details_name_text_clears_the_icon_inset() {
        // 图标画在名称单元格左缘会压住列分隔线（用户反馈的「贴太近」）：
        // 文字起点必须留出内缩 + 图标宽 + 净空，而不是从单元格边缘起算。
        let cell_x = 200.0;
        let (nr, _c) = name_geometry(ViewMode::Details,
            Rect::from_min_max(egui::pos2(cell_x, 100.0), egui::pos2(900.0, 130.0)),
            1.0, 600.0, cell_x);
        let icon_s = 18.0;
        assert!((nr.left() - (cell_x + ROW_ICON_INSET + icon_s + ROW_ICON_GAP)).abs() < 0.01);
        assert!(ROW_ICON_INSET >= 8.0, "图标离列分隔线只剩 {ROW_ICON_INSET}pt");
    }
}

#[cfg(test)]
mod settings_rect_tests {
    use super::*;

    #[test]
    fn degenerate_viewport_rect_is_not_drawn() {
        // Reproduced from a crash: a viewport being created reported
        // [[0,84] - [160,84]] and panicked in clamp(30.0, 20.0).
        let zero = Rect::from_min_max(egui::pos2(0.0, 84.0), egui::pos2(160.0, 84.0));
        assert!(!settings_rect_usable(zero));
        assert!(!settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(275.0, 600.0))));
        assert!(!settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(1200.0, 139.0))));
    }

    #[test]
    fn normal_pane_rect_is_drawn() {
        assert!(settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(1200.0, 700.0))));
        assert!(settings_rect_usable(Rect::from_min_size(
            egui::pos2(0.0, 0.0), egui::vec2(276.0, 140.0))));
    }
}

#[cfg(test)]
mod this_pc_icon_tests {
    use super::*;

    #[test]
    fn recycle_tile_uses_the_recycle_glyph() {
        let rp = zenfile_core::model::recycle_path();
        let entry = pc_folder_entries().into_iter()
            .find(|(_, label, path)| *label == "回收站" && *path == rp)
            .expect("this PC must expose the recycle bin tile");
        assert_eq!(entry.0, ColorIcon::for_path(&rp));
        assert_eq!(entry.0, ColorIcon::Format(crate::format_icons::RECYCLE));
        assert_ne!(entry.0, ColorIcon::Disc);
    }
}

#[cfg(test)]
mod address_hover_tests {
    use super::*;

    fn rgb_delta(a: Color32, b: Color32) -> i32 {
        (a.r() as i32 - b.r() as i32).abs()
            + (a.g() as i32 - b.g() as i32).abs()
            + (a.b() as i32 - b.b() as i32).abs()
    }

    /// 类型列徽标必须和它所在的行底色拉得开：浅色主题曾经是「分类色混白」
    /// 的白字压在近白底上，整列类型名都糊掉。深色主题也一并锁住。
    #[test]
    fn type_badge_text_is_readable_on_both_themes() {
        for dark in [false, true] {
            let t = if dark { Theme::dark() } else { Theme::light() };
            for ext in ["txt", "png", "csv", "bmp", "html", "docx", "pptx",
                        "msix", "zip", "iso", "rs", "json"] {
                let col = crate::format_icons::badge_color(ext);
                let fg = badge_text_color(col, dark);
                let plate = badge_plate_color(col, dark);
                // 徽标底色本身是半透明的，与行底混合后再比。
                let bg = anim::mix(t.list_bg, plate, plate.a() as f32 / 255.0);
                let d = rgb_delta(fg, bg);
                assert!(d >= 200, "{ext} badge is unreadable (dark={dark}): delta {d}");
            }
        }
    }

    /// 旧配色把 `control_hover` 直接叠在输入框底色上：深色主题 #363636
    /// 对 #333333，只差 3/255，肉眼完全看不见。回归锁住可辨性。
    #[test]
    fn crumb_hover_is_visible_in_both_themes() {
        for t in [Theme::dark(), Theme::light()] {
            let field = address_field_bg(&t);
            let hover = crumb_hover_bg(&t);
            let old = rgb_delta(t.control_hover, field);
            let now = rgb_delta(hover, field);
            assert!(now >= 25, "hover block is nearly invisible: delta {now}");
            assert!(now >= old + 15,
                    "must be much stronger than the old control_hover: {now} vs {old}");
            assert!(rgb_delta(address_hover_bg(&t), field) >= 20,
                    "the whole address field must also react");
        }
    }

    /// 覆盖整框的「空白区进入编辑」矩形会独占 egui 的 hit test，让内层
    /// `Response::hovered()` 恒为 false。几何判定必须不受它影响。
    #[test]
    fn hover_hit_test_survives_the_full_width_blank_widget() {
        let frame = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 30.0));
        let chip = Rect::from_min_size(egui::pos2(40.0, 0.0), egui::vec2(70.0, 30.0));
        let arrow = Rect::from_min_size(egui::pos2(108.0, 5.0), egui::vec2(14.0, 20.0));
        assert!(frame.contains(egui::pos2(60.0, 15.0)));
        assert!(crumb_hover_at(Some(egui::pos2(60.0, 15.0)), Some(chip), arrow).0);
        assert!(crumb_hover_at(Some(egui::pos2(115.0, 15.0)), Some(chip), arrow).1);
        assert!(!crumb_hover_at(Some(egui::pos2(115.0, 15.0)), Some(chip), arrow).0);
        assert_eq!(crumb_hover_at(None, Some(chip), arrow), (false, false));
    }

    /// 箭头矩形与前一个面包屑尾部有 2px 重叠，重叠区归面包屑。
    #[test]
    fn overlap_belongs_to_the_crumb_not_the_arrow() {
        let chip = Rect::from_min_size(egui::pos2(40.0, 0.0), egui::vec2(70.0, 30.0));
        let arrow = Rect::from_min_size(egui::pos2(108.0, 5.0), egui::vec2(14.0, 20.0));
        let q = egui::pos2(109.0, 15.0);
        assert!(chip.contains(q) && arrow.contains(q));
        assert_eq!(crumb_hover_at(Some(q), Some(chip), arrow), (true, false));
        assert_eq!(crumb_hover_at(Some(q), None, arrow), (false, true));
    }
}

#[cfg(test)]
mod dropdown_anim_tests {
    use super::*;

    fn ph() -> Rect {
        Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(160.0, 28.0))
    }
    fn full_h() -> f32 { 3.0 * POPUP_ITEM_H + POPUP_MARGIN * 2.0 }

    #[test]
    fn settled_popup_is_centred_on_its_button() {
        let menu = dropdown_menu_rect(ph(), full_h());
        assert!((menu.center() - ph().center()).length() < 0.01);
        assert!((menu.top() - ph().center().y).abs()
                - (ph().center().y - menu.bottom()).abs() < 0.01);
        assert!((menu.width() - ph().width()).abs() < 0.01);
        assert!((menu.height() - full_h()).abs() < 0.01);
    }

    #[test]
    fn popup_width_always_matches_its_button() {
        for w in [96.0, 112.0, 160.0, 186.0] {
            let button = Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(w, 28.0));
            let menu = dropdown_menu_rect(button, full_h());
            assert!((menu.width() - button.width()).abs() < 0.01,
                    "button {w}: popup width {}", menu.width());
            assert!((menu.left() - button.left()).abs() < 0.01);
            assert!((menu.right() - button.right()).abs() < 0.01);
        }
    }

    #[test]
    fn shell_expands_up_and_down_from_the_button_center() {
        let menu = dropdown_menu_rect(ph(), full_h());
        let mut last_h = 0.0;
        for a in [0.0, 0.15, 0.35, 0.6, 0.9, 1.0] {
            let card = dropdown_expand_rect(menu, ph().center(), a);
            assert!((card.center() - ph().center()).length() < 0.01,
                    "a={a}: card must stay centred on the button");
            let up = ph().center().y - card.top();
            let down = card.bottom() - ph().center().y;
            assert!((up - down).abs() < 0.01, "a={a}: asymmetric {up} vs {down}");
            assert!((card.width() - menu.width()).abs() < 0.01);
            assert!(card.height() >= last_h - 0.001, "a={a}: height must not shrink");
            last_h = card.height();
        }
        assert!(last_h <= full_h() + 0.01);
        assert!((dropdown_expand_rect(menu, ph().center(), 1.0).height() - full_h()).abs() < 0.01);
    }

    #[test]
    fn text_waits_for_some_shell_before_fading_in() {
        assert_eq!(dropdown_content_alpha(0.0), 0.0);
        assert_eq!(dropdown_content_alpha(0.28), 0.0);
        assert!(dropdown_content_alpha(0.5) > 0.0);
        assert!((dropdown_content_alpha(0.8) - 1.0).abs() < 0.001);
    }

    #[test]
    fn closing_keeps_items_painted_but_drops_input() {
        assert!(dropdown_items_visible(0.8));
        assert!(dropdown_items_visible(0.02));
        assert!(!dropdown_items_visible(0.0));
        assert!(!dropdown_interactive(false, 0.8), "ghost must be inert");
        assert!(dropdown_interactive(true, 0.9));
        assert!(!dropdown_interactive(true, 0.6), "no clicks before content is legible");
        assert!(!dropdown_interactive(true, 0.1), "no clicks mid fade-in");
    }

    #[test]
    fn dropdown_reuses_context_menu_metrics() {
        assert_eq!(POPUP_CORNER, 10);
        assert_eq!(POPUP_MARGIN, 7.0);
        assert_eq!(POPUP_ITEM_H, 30.0);
    }

    /// 菜单要贴着点击点向有空位的一侧展开，而不是一律向右下。
    #[test]
    fn menu_height_cap_follows_the_window_edge() {
        // 窗口底边在 800；锚点 600 且向下展开 ⇒ 余量约 200 - PAD。
        let sr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1200.0, 800.0));
        let down = menu_scroll_max_h_in(sr, egui::pos2(400.0, 600.0), Align2::LEFT_TOP);
        assert!((down - 192.0).abs() < 0.01, "向下展开余量 {down}");
        // 向上展开时余量从锚点往上算，而不是永远用窗口高度。
        let up = menu_scroll_max_h_in(sr, egui::pos2(400.0, 600.0), Align2::LEFT_BOTTOM);
        assert!((up - 592.0).abs() < 0.01, "向上展开余量 {up}");
        // 锚点贴着顶边、又要向上展开：留最小三行，不能压成 0。
        let tight = menu_scroll_max_h_in(sr, egui::pos2(400.0, 10.0), Align2::LEFT_BOTTOM);
        assert!(tight >= POPUP_ITEM_H * 3.0, "至少留三行：{tight}");
    }

    /// 菜单要贴着点击点向有空位的一侧展开，而不是一律向右下。
    #[test]
    fn menu_flips_at_window_edges() {
        let sr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1200.0, 800.0));
        let (w, h) = (240.0, 300.0);

        // 中间：正常向右下，pivot 左上。
        let (p, piv) = menu_place_in(sr, w, h, egui::pos2(400.0, 200.0));
        assert_eq!(piv, Align2::LEFT_TOP);
        assert_eq!(p, egui::pos2(400.0, 200.0));

        // 贴右缘：向左展开（pivot 右上），菜单右缘仍在锚点上。
        let (p, piv) = menu_place_in(sr, w, h, egui::pos2(1150.0, 200.0));
        assert_eq!(piv, Align2::RIGHT_TOP);
        assert_eq!(p.x, 1150.0, "翻转后右缘应贴着点击点");

        // 贴底边：向上展开（pivot 左下）。
        let (p, piv) = menu_place_in(sr, w, h, egui::pos2(400.0, 760.0));
        assert_eq!(piv, Align2::LEFT_BOTTOM);
        assert_eq!(p.y, 760.0, "翻转后下缘应贴着点击点");

        // 右下角：两个方向都翻。
        let (_, piv) = menu_place_in(sr, w, h, egui::pos2(1180.0, 780.0));
        assert_eq!(piv, Align2::RIGHT_BOTTOM);
    }

    /// 翻转后不得越过窗口左/上缘（否则会被裁掉一半）。
    #[test]
    fn flipped_menu_stays_inside_the_window() {
        let sr = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(300.0, 300.0));
        let (p, piv) = menu_place_in(sr, 260.0, 280.0, egui::pos2(290.0, 290.0));
        assert_eq!(piv, Align2::RIGHT_BOTTOM);
        assert!(p.x >= 260.0 && p.y >= 280.0, "越界了：{p:?}");
    }

    /// 入场/退场必须朝菜单生长的那条边滑动，不能一律向下。
    #[test]
    fn menu_slide_follows_the_expansion_edge() {
        // 向下展开（pivot 左上）：从上方滑入 = 负 y。
        assert_eq!(menu_slide(Align2::LEFT_TOP, 1.0).y, -8.0);
        assert_eq!(menu_slide(Align2::LEFT_TOP, 0.0).y, 0.0);
        // 向上展开：从下方滑入 = 正 y。
        assert_eq!(menu_slide(Align2::LEFT_BOTTOM, 1.0).y, 8.0);
        // 向左展开：从右侧滑入 = 正 x。
        assert_eq!(menu_slide(Align2::RIGHT_TOP, 1.0).x, 8.0);
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn dropdown_animation_is_quicker_than_a_context_menu() {
        // 下拉多一段内容延迟淡入，总时长必须比右键菜单 NORMAL 更短才不显拖沓。
        assert!(DROPDOWN_ANIM < anim::NORMAL,
                "下拉 {DROPDOWN_ANIM}s 应快于右键菜单 {}s", anim::NORMAL);
        assert!((DROPDOWN_ANIM - 0.13).abs() < 0.001);
    }
}

#[cfg(test)]
mod shortcut_key_block_tests {
    use super::*;
    use egui::LayerId;

    fn painter() -> Painter {
        let ctx = Context::default();
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        Painter::new(ctx, LayerId::background(),
                     Rect::from_min_max(Pos2::ZERO, egui::pos2(2000.0, 1000.0)))
    }

    #[test]
    fn shortcut_header_rows_and_scrollbar_are_mutually_exclusive() {
        let l = shortcut_layout(220.0, 838.0, 155.0, 596.0);
        assert!(l.reset.bottom() + 4.0 <= l.list.top(),
                "恢复默认按钮不能被列表首行覆盖");
        assert!(l.list.right() + 3.9 <= l.track.left(),
                "行卡片不能盖住滚动条轨道");
        assert!((l.col_w * 2.0 + 12.0 - l.list.width()).abs() < 0.01,
                "两列必须刚好填满列表区，不能侵入滚动条槽位");
        assert!(l.list.height() > 200.0);
    }

    #[test]
    fn key_blocks_are_separate_and_right_aligned() {
        let p = painter();
        let parts = vec!["Ctrl".to_owned(), "Shift".to_owned(), "T".to_owned()];
        let rects = shortcut_key_rects(&p, &parts, 400.0, 100.0, 180.0);
        assert_eq!(rects.len(), 3);
        for i in 1..rects.len() {
            assert!(rects[i].left() >= rects[i - 1].right() + 3.9,
                    "block {i} overlaps the previous one");
            assert!((rects[i].top() - rects[i - 1].top()).abs() < 0.01);
        }
        assert!((rects.last().unwrap().right() - 400.0).abs() < 0.01);
        assert!(rects.first().unwrap().left() >= 220.0);
    }

    #[test]
    fn long_chord_shrinks_to_the_available_width() {
        let p = painter();
        let parts = vec!["Ctrl".to_owned(), "Shift".to_owned(),
                         "Alt".to_owned(), "Backspace".to_owned()];
        let rects = shortcut_key_rects(&p, &parts, 400.0, 100.0, 160.0);
        assert_eq!(rects.len(), 4);
        assert!(rects.first().unwrap().left() >= 240.0);
        assert!((rects.last().unwrap().right() - 400.0).abs() < 0.01);
        for r in &rects { assert!(r.width() >= 16.0); }
    }
}

#[cfg(test)]
mod crumb_menu_tests {
    use super::*;

    fn rgb_delta(a: Color32, b: Color32) -> i32 {
        (a.r() as i32 - b.r() as i32).abs()
            + (a.g() as i32 - b.g() as i32).abs()
            + (a.b() as i32 - b.b() as i32).abs()
    }

    #[test]
    fn list_viewport_is_a_fixed_15pct_shorter_max_height() {
        let h = crumb_list_height();
        assert!((h - 300.0).abs() < 0.01);
        // 整个弹框：初版列表 360 + 固定 chrome 48 ≈ 408，现在 300 + 48 = 348。
        let old = 360.0 + 48.0;
        let now = h + 48.0;
        assert!((now / old - 0.85).abs() < 0.02, "ratio {}", now / old);
        // 高度是常量，与条目数无关：5 项和 200 项共用同一视口，超出滚动。
        assert_eq!(crumb_list_height(), h);
        assert!(h < 360.0);
    }

    #[test]
    fn stripes_reach_the_bottom_of_the_fixed_viewport() {
        let pitch = crumb_stripe_pitch(1.0);
        let bands = crumb_stripe_bands(crumb_list_height(), pitch);
        assert!(bands.len() >= 4);
        let last = bands.last().unwrap();
        assert!(last.0 > 5.0 * pitch, "stripes must continue past row 5");
        assert!((last.0 + last.1 - crumb_list_height()).abs() < 0.01,
                "last band must reach the viewport bottom");
    }

    #[test]
    fn stripes_cover_empty_rows_too_and_stay_continuous() {
        let pitch = crumb_stripe_pitch(1.0);
        let bands = crumb_stripe_bands(10.0 * pitch, pitch);
        assert_eq!(bands.len(), 5);
        for (i, (top, h)) in bands.iter().enumerate() {
            assert!((*top - (2 * i + 1) as f32 * pitch).abs() < 0.01);
            assert!((*h - pitch).abs() < 0.01, "band {i} must span a full row");
        }
        // 5 行内容 + 5 行空白时，最后一条纹必须落在空白区。
        assert!(bands.last().unwrap().0 > 5.0 * pitch);
        assert!(crumb_stripe_bands(0.0, pitch).is_empty());
    }

    #[test]
    fn zebra_stripes_are_visible_but_weaker_than_hover() {
        for t in [Theme::dark(), Theme::light()] {
            let stripe = rgb_delta(crumb_stripe_color(&t), t.popup);
            let hover = rgb_delta(t.popup_hover, t.popup);
            assert!(stripe >= 18, "stripes must be visible: delta {stripe}");
            assert!(stripe < hover,
                    "hover must stay on top of stripes: {stripe} vs {hover}");
        }
    }

    #[test]
    fn stripe_pitch_includes_item_spacing() {
        assert_eq!(crumb_stripe_pitch(1.0), 31.0);
        assert_eq!(crumb_stripe_pitch(0.0), 30.0);
    }
}

#[cfg(all(test, windows))]
mod status_memory_tests {
    use super::*;

    #[test]
    fn memory_readout_reports_a_real_working_set() {
        let ws = process_working_set();
        assert!(ws > 1024 * 1024,
                "working set must be a real process value, not a texture estimate: {ws}");
        let label = crate::loader::format_size(ws);
        assert!(label.ends_with("MB") || label.ends_with("GB"),
                "readout must use a memory-scale unit: {label}");
    }
}

#[cfg(test)]
mod marquee_start_tests {
    use super::{marquee_menu_blocks, marquee_may_start};
    use egui::Rect;

    fn body() -> Rect {
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0))
    }

    #[test]
    fn blank_space_inside_body_starts_a_marquee() {
        assert!(marquee_may_start(
            egui::pos2(400.0, 300.0), body(), false, false, false));
    }

    /// 分界条上按下是「调整尺寸」，不能再起一个选择框——两套手势都读 raw input。
    #[test]
    fn sash_blocks_the_marquee() {
        assert!(!marquee_may_start(
            egui::pos2(400.0, 300.0), body(), false, true, false));
    }

    #[test]
    fn item_and_menu_also_block_it() {
        assert!(!marquee_may_start(
            egui::pos2(400.0, 300.0), body(), true, false, false));
        assert!(!marquee_may_start(
            egui::pos2(400.0, 300.0), body(), false, false, true));
        assert!(!marquee_may_start(
            egui::pos2(900.0, 300.0), body(), false, false, false));
    }

    #[test]
    fn click_outside_open_menu_can_clear_selection() {
        let menu = Rect::from_min_size(egui::pos2(500.0, 100.0), egui::vec2(200.0, 300.0));
        assert!(!marquee_menu_blocks(true, Some(menu), None, None,
                                     egui::pos2(400.0, 300.0)));
        assert!(marquee_menu_blocks(true, Some(menu), None, None,
                                    egui::pos2(550.0, 150.0)));
        assert!(!marquee_menu_blocks(false, Some(menu), None, None,
                                     egui::pos2(550.0, 150.0)));
    }

    #[test]
    fn submenu_and_picker_also_block_the_gesture() {
        let sub = Rect::from_min_size(egui::pos2(700.0, 100.0), egui::vec2(180.0, 200.0));
        let picker = Rect::from_min_size(egui::pos2(100.0, 400.0), egui::vec2(250.0, 150.0));
        assert!(marquee_menu_blocks(true, None, Some(sub), None,
                                    egui::pos2(720.0, 120.0)));
        assert!(marquee_menu_blocks(true, None, None, Some(picker),
                                    egui::pos2(120.0, 420.0)));
    }

    /// 手速快时按下与松开同帧：那一帧 `primary_down()` 已是 false，
    /// 只认 down 会让「点空白取消选中」失效（用户实测）。
    #[test]
    fn release_frame_alone_arms_the_gesture() {
        assert!(super::marquee_frame_armed(false, true), "松开帧必须能建立会话");
        assert!(super::marquee_frame_armed(true, false), "按住帧照常");
        assert!(super::marquee_frame_armed(true, true));
        assert!(!super::marquee_frame_armed(false, false), "空闲帧不建立");
    }
}

#[cfg(test)]
mod split_side_tests {
    use super::{split_drag_step, split_side_at, SplitStep};
    use egui::Rect;

    fn body() -> Rect {
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0))
    }

    /// 光标靠近哪条边就判哪一侧（四边都覆盖）。
    #[test]
    fn nearest_edge_picks_the_side() {
        let b = body();
        assert_eq!(split_side_at(b, egui::pos2(10.0, 300.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(790.0, 300.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 10.0)), Some(2));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 590.0)), Some(3));
    }

    /// 关键直觉：窗口又宽又矮时，鼠标拖到**右半边**必须判左右，不能被
    /// 纵向比例抢走（真机曾把「拖到右边」判成「拖到下边」）。
    #[test]
    fn wide_window_right_half_is_horizontal() {
        // 真机窗格内容区约 1055×680。
        let b = Rect::from_min_max(egui::pos2(217.0, 130.0), egui::pos2(1272.0, 810.0));
        // 拖到右侧偏中下的位置（这正是之前误判成下半屏的那个点）。
        assert_eq!(split_side_at(b, egui::pos2(1150.0, 470.0)), Some(1), "右边应判右");
        assert_eq!(split_side_at(b, egui::pos2(250.0, 470.0)), Some(0), "左边应判左");
        // 紧贴上/下缘仍然判上下。
        assert_eq!(split_side_at(b, egui::pos2(700.0, 140.0)), Some(2), "上缘判上");
        assert_eq!(split_side_at(b, egui::pos2(700.0, 800.0)), Some(3), "下缘判下");
    }

    /// 中央死区：横竖都离中心很近时没有侧——那里松手不分屏。
    /// 这是「右键拖拽太敏感、容易误触」的核心防线。
    #[test]
    fn centre_is_a_dead_zone() {
        let b = body(); // 800x600，死区 x∈(280,520)、y∈(210,390)
        assert_eq!(split_side_at(b, egui::pos2(400.0, 300.0)), None, "正中");
        assert_eq!(split_side_at(b, egui::pos2(300.0, 220.0)), None, "死区内偏角");
        // 刚出死区就有侧。
        assert_eq!(split_side_at(b, egui::pos2(200.0, 300.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(600.0, 300.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 100.0)), Some(2));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 500.0)), Some(3));
        // 贴着边的斜角（离中心远）正常给侧；正角上横竖相等时按左右优先。
        assert_eq!(split_side_at(b, egui::pos2(60.0, 60.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(740.0, 540.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(60.0, 500.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(740.0, 60.0)), Some(1));
    }

    /// 拖到窗口外 / 屏幕边缘仍能定边。
    #[test]
    fn pointer_past_the_body_edge_still_picks_a_side() {
        let b = body();
        assert_eq!(split_side_at(b, egui::pos2(1200.0, 300.0)), Some(1));
        assert_eq!(split_side_at(b, egui::pos2(-300.0, 300.0)), Some(0));
        assert_eq!(split_side_at(b, egui::pos2(400.0, -200.0)), Some(2));
        assert_eq!(split_side_at(b, egui::pos2(400.0, 900.0)), Some(3));
        // 斜向越出时按越出更多的那一维定边。
        assert_eq!(split_side_at(b, egui::pos2(2000.0, 700.0)), Some(1));
    }

    /// 完整手势：按下 → 右半边 → 松手 = 提交右侧分屏。
    #[test]
    fn drag_to_the_right_half_commits_the_right_side() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(700.0, 300.0)),
                                   Some(o), b), SplitStep::Start);
        assert_eq!(split_drag_step(true, Some(1), true, Some(egui::pos2(650.0, 300.0)),
                                   Some(o), b), SplitStep::Track(Some(1)));
        assert_eq!(split_drag_step(true, Some(1), false, Some(egui::pos2(650.0, 300.0)),
                                   Some(o), b), SplitStep::Commit(1));
    }

    /// 在中央死区松手 = 取消，绝不能分屏（误触防线）。
    #[test]
    fn releasing_inside_the_dead_zone_never_splits() {
        let b = body();
        // 从死区外（上方）拖进中央：位移远超阈值，但落点在死区里。
        let o = egui::pos2(400.0, 190.0);
        assert_eq!(split_drag_step(true, Some(2), true, Some(egui::pos2(400.0, 300.0)),
                                   Some(o), b), SplitStep::Track(None));
        assert_eq!(split_drag_step(true, None, false, Some(egui::pos2(400.0, 300.0)),
                                   Some(o), b), SplitStep::Cancel);
        // 回到边缘圈松手才提交（提交用的是最后一帧 Track 出来的侧）。
        assert_eq!(split_drag_step(true, None, true, Some(egui::pos2(400.0, 560.0)),
                                   Some(o), b), SplitStep::Track(Some(3)));
        assert_eq!(split_drag_step(true, Some(3), false, Some(egui::pos2(400.0, 560.0)),
                                   Some(o), b), SplitStep::Commit(3));
    }

    /// 起手阈值从 9px 放宽到 26px：右键点菜单时的手抖不再起手。
    #[test]
    fn tiny_jitter_no_longer_arms_the_gesture() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(412.0, 304.0)),
                                   Some(o), b), SplitStep::Idle, "12px 抖动不起手");
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(430.0, 300.0)),
                                   Some(o), b), SplitStep::Start, "30px 才算拖拽");
    }

    /// 拖到上半屏就给上侧，拖到左半屏就给左侧。
    #[test]
    fn realtime_side_follows_the_cursor() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(true, Some(1), true, Some(egui::pos2(400.0, 80.0)),
                                   Some(o), b), SplitStep::Track(Some(2)));
        assert_eq!(split_drag_step(true, Some(1), true, Some(egui::pos2(120.0, 300.0)),
                                   Some(o), b), SplitStep::Track(Some(0)));
    }

    /// 预览的落点半屏：四个方向分别占左/右/上/下半块。
    #[test]
    fn preview_half_matches_the_side() {
        let b = body();
        let l = super::split_half_rect(b, 0);
        let r = super::split_half_rect(b, 1);
        let u = super::split_half_rect(b, 2);
        let d = super::split_half_rect(b, 3);
        assert!(l.right() <= b.center().x + 0.01 && l.left() == b.left());
        assert!(r.left() >= b.center().x - 0.01 && r.right() == b.right());
        assert!(u.bottom() <= b.center().y + 0.01 && u.top() == b.top());
        assert!(d.top() >= b.center().y - 0.01 && d.bottom() == b.bottom());
        // 每一半的面积都应是整块的一半。
        let half = b.width() * b.height() * 0.5;
        for q in [l, r, u, d] {
            assert!((q.width() * q.height() - half).abs() < 1.0, "{q:?}");
        }
    }

    /// 起手点两个来源都为空时（输入被控件先吃），只要 `down` 且位移够，
    /// 用「按住后第一次看到的光标」也能起手——这就是真机上
    /// 「[origin=None, down=true] 永远起不来」那条日志对应的修复。
    #[test]
    fn missing_origin_still_arms_once_seen_is_filled() {
        let b = body();
        let seen = egui::pos2(400.0, 300.0);
        // 第一次看到光标那一帧：不移动，不起手。
        assert_eq!(split_drag_step(false, None, true, Some(seen), Some(seen), b),
                   SplitStep::Idle);
        // 之后移动超过阈值：用 seen 当起点，正常起手。
        assert_eq!(split_drag_step(false, None, true, Some(egui::pos2(520.0, 300.0)),
                                   Some(seen), b), SplitStep::Start);
    }

    /// 单击右键（不移动）永远不提交，菜单才能正常弹出。
    #[test]
    fn a_click_release_never_commits() {
        let b = body();
        let o = egui::pos2(400.0, 300.0);
        assert_eq!(split_drag_step(false, None, true, Some(o), Some(o), b), SplitStep::Idle);
        assert_eq!(split_drag_step(true, None, false, Some(o), Some(o), b), SplitStep::Cancel);
    }
}

#[cfg(test)]
mod rename_seed_tests {
    use super::rename_seed_len;

    /// 新建文件后默认只选中文件名主体，扩展名和那个点不选。
    #[test]
    fn selects_stem_only() {
        assert_eq!(rename_seed_len("文本文档.txt", false), 4);
        assert_eq!(rename_seed_len("res(2).csv", false), 6);
        // 多段扩展名只剥最后一段，与资源管理器一致。
        assert_eq!(rename_seed_len("a.tar.gz", false), 5);
        // 没有扩展名：整名选中。
        assert_eq!(rename_seed_len("README", false), 6);
        // 前导点不是扩展名分隔符。
        assert_eq!(rename_seed_len(".gitignore", false), 10);
        // 目录名没有扩展名语义，整名选中。
        assert_eq!(rename_seed_len("my.folder", true), 9);
    }
}

#[cfg(test)]
mod radial_menu_tests {
    use super::{radial_layout, RADIAL_PER_SIDE};
    use crate::newitem::Group;

    /// 左右交替：第 1 圈左 = 第 1 组、右 = 第 2 组。
    #[test]
    fn rings_alternate_left_right_by_group() {
        let groups = vec![(Group::Text, 3), (Group::Office, 2)];
        let rings = radial_layout(&groups);
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0].left.0, Group::Text);
        assert_eq!(rings[0].left.1.len(), 3);
        assert_eq!(rings[0].right.0, Group::Office);
        assert_eq!(rings[0].right.1.len(), 2);
    }

    /// 类型多的分组会拆到下一圈（槽位按左右轮流填）。
    #[test]
    fn oversized_group_wraps_to_next_ring() {
        let groups = vec![(Group::Code, RADIAL_PER_SIDE + 2), (Group::Text, 1)];
        let rings = radial_layout(&groups);
        assert_eq!(rings.len(), 2, "超过一屏要开第二圈");
        assert_eq!(rings[0].left.0, Group::Code);
        assert_eq!(rings[0].left.1.len(), RADIAL_PER_SIDE);
        // 溢出的 2 个同类占第 1 圈右侧，第 2 圈左侧留给下一个分组。
        assert_eq!(rings[0].right.0, Group::Code);
        assert_eq!(rings[0].right.1.len(), 2);
        assert_eq!(rings[1].left.0, Group::Text);
    }

    /// 左侧在中心左边、右侧在中心右边，且都在上方（y < 0）。
    /// 左侧格子全在中心左边、右侧全在右边；每侧半圆要覆盖上下两个方向
    /// （否则卡片全挤在上半圈，下半窗口一片空白）。
    #[test]
    fn sides_sit_on_the_correct_half() {
        let rings = radial_layout(&[(Group::Text, 3), (Group::Office, 3)]);
        for p in &rings[0].left.1 {
            assert!(p.x < 0.0, "左侧格子必须在中心左边: {p:?}");
        }
        for p in &rings[0].right.1 {
            assert!(p.x > 0.0, "右侧格子必须在中心右边: {p:?}");
        }
        let ys: Vec<f32> = rings[0].left.1.iter().chain(rings[0].right.1.iter())
            .map(|p| p.y).collect();
        assert!(ys.iter().any(|y| *y < -10.0), "要有上方的格子: {ys:?}");
        assert!(ys.iter().any(|y| *y > 10.0), "要有下方的格子: {ys:?}");
    }

    /// 同一圈里任何两张卡片都不能重叠——早期版本左右两侧各铺满 160°，
    /// 靠近正上/正下方的两张会压在一起（用户截图里的 Markdown/PowerPoint）。
    #[test]
    fn cards_in_a_ring_never_overlap() {
        use super::RADIAL_CARD;
        let rings = radial_layout(&[(Group::Text, 3), (Group::Office, 3)]);
        let pts: Vec<egui::Pos2> = rings[0].left.1.iter().chain(rings[0].right.1.iter())
            .copied().collect();
        for i in 0..pts.len() {
            for j in i + 1..pts.len() {
                let dx = (pts[i].x - pts[j].x).abs();
                let dy = (pts[i].y - pts[j].y).abs();
                assert!(dx >= RADIAL_CARD.x - 1.0 || dy >= RADIAL_CARD.y - 1.0,
                        "卡片 {i} 与 {j} 重叠: {:?} / {:?}", pts[i], pts[j]);
            }
        }
    }
}


#[cfg(test)]
mod split_egui_input_probe {
    /// 验证 egui 在收到右键 Pressed/Moved 后，`secondary_down()` 与
    /// `press_origin()` 的真实取值——整个手势建立依赖这两个行为。
    #[test]
    fn egui_tracks_secondary_drag() {
        use egui::{Context, Event, PointerButton, Pos2, RawInput, Vec2};
        let ctx = Context::default();
        let mk = |events: Vec<Event>| RawInput { events, screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))), ..Default::default() };
        // 帧1：右键在 (400,300) 按下。
        let _ = ctx.run(mk(vec![
            Event::PointerMoved(Pos2::new(400.0, 300.0)),
            Event::PointerButton { pos: Pos2::new(400.0, 300.0), button: PointerButton::Secondary, pressed: true, modifiers: Default::default() },
        ]), |_| {});
        let (down1, origin1) = ctx.input(|i| (i.pointer.secondary_down(), i.pointer.press_origin()));
        assert!(down1, "右键按下后 secondary_down 必须为真");
        assert_eq!(origin1, Some(Pos2::new(400.0, 300.0)), "press_origin 必须记录右键按下点");
        // 帧2：指针移到右侧。
        let _ = ctx.run(mk(vec![Event::PointerMoved(Pos2::new(650.0, 300.0))]), |_| {});
        let (down2, latest2) = ctx.input(|i| (i.pointer.secondary_down(), i.pointer.latest_pos()));
        assert!(down2, "拖动中 secondary_down 必须持续为真");
        assert_eq!(latest2, Some(Pos2::new(650.0, 300.0)));
        // 帧3：松开。
        let _ = ctx.run(mk(vec![Event::PointerButton { pos: Pos2::new(650.0, 300.0), button: PointerButton::Secondary, pressed: false, modifiers: Default::default() }]), |_| {});
        let down3 = ctx.input(|i| i.pointer.secondary_down());
        assert!(!down3, "松开后 secondary_down 必须为假");
    }
}

#[cfg(test)]
mod menu_window_tests {
    /// 菜单渲染方式缺省必须是「整合」（0），否则老配置升级后会莫名切到独立窗口。
    #[test]
    fn menu_window_defaults_to_integrated() {
        assert_eq!(crate::app::UiConfig::default().menu_window, 0);
        assert_eq!(crate::app::UiConfig::default().menu_max_height, 55);
    }
}

#[cfg(test)]
mod drop_target_tests {
    use super::*;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h))
    }

    #[test]
    fn stage_wins_over_every_other_target() {
        let stage = r(0.0, 0.0, 40.0, 40.0);
        let panes = vec![(r(0.0, 0.0, 400.0, 400.0), PathBuf::from(r"D:\src"), 1)];
        let got = resolve_drop_target(egui::pos2(10.0, 10.0), Some(stage),
                                      &[], &panes, &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Stage);
    }

    #[test]
    fn folder_row_beats_pane_body() {
        let body = r(0.0, 0.0, 400.0, 400.0);
        let row = r(10.0, 10.0, 200.0, 20.0);
        let panes = vec![(body, PathBuf::from(r"D:\src"), 1)];
        let rows = vec![(row, PathBuf::from(r"D:\src\sub"), true)];
        let got = resolve_drop_target(egui::pos2(20.0, 20.0), None, &rows, &panes,
                                      &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"D:\src\sub")));
    }

    #[test]
    fn file_row_is_not_a_drop_target() {
        let body = r(0.0, 0.0, 400.0, 400.0);
        let row = r(10.0, 10.0, 200.0, 20.0);
        let panes = vec![(body, PathBuf::from(r"D:\src"), 1)];
        let rows = vec![(row, PathBuf::from(r"D:\src\b.txt"), false)];
        let got = resolve_drop_target(egui::pos2(20.0, 20.0), None, &rows, &panes,
                                      &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"D:\src")));
    }

    #[test]
    fn other_pane_body_resolves_to_its_own_folder() {
        let left = r(0.0, 0.0, 400.0, 400.0);
        let right = r(410.0, 0.0, 400.0, 400.0);
        let panes = vec![(left, PathBuf::from(r"D:\src"), 1),
                         (right, PathBuf::from(r"E:\dst"), 2)];
        let got = resolve_drop_target(egui::pos2(600.0, 200.0), None, &[], &panes,
                                      &[], &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"E:\dst")));
    }

    #[test]
    fn virtual_pane_is_skipped_and_nav_still_works() {
        let pc = r(410.0, 0.0, 400.0, 400.0);
        let nav = r(560.0, 100.0, 100.0, 20.0);
        let panes = vec![(pc, this_pc_path(), 2)];
        let navs = vec![(nav, PathBuf::from(r"F:\music"))];
        let got = resolve_drop_target(egui::pos2(580.0, 105.0), None, &[], &panes,
                                      &navs, &[PathBuf::from(r"D:\src\a.txt")]);
        assert_eq!(got, DropTarget::Folder(PathBuf::from(r"F:\music")));
    }

    #[test]
    fn dragging_a_folder_onto_itself_is_not_a_target() {
        let body = r(0.0, 0.0, 400.0, 400.0);
        let src = PathBuf::from(r"D:\src\sub");
        let panes = vec![(body, src.clone(), 1)];
        let got = resolve_drop_target(egui::pos2(50.0, 50.0), None, &[], &panes,
                                      &[], std::slice::from_ref(&src));
        assert_eq!(got, DropTarget::None);
    }

    #[test]
    fn drive_root_is_not_usable_but_regular_dir_is() {
        assert!(!drop_dest_usable(Path::new(r"C:\")));
        assert!(!drop_dest_usable(&this_pc_path()));
        assert!(drop_dest_usable(Path::new(r"D:\src")));
    }
}

#[cfg(test)]
mod status_hint_tests {
    use super::{hint_scene, HintScene};

    #[test]
    fn editing_beats_everything() {
        // 改名时 Enter 是「确认」，绝不能再提示「打开选中项」。
        assert_eq!(hint_scene(true, true, true, true, true), HintScene::Rename);
        assert_eq!(hint_scene(false, true, true, true, true), HintScene::AddressEdit);
        assert_eq!(hint_scene(false, false, true, true, true), HintScene::SearchFocus);
    }

    #[test]
    fn gestures_beat_the_list() {
        assert_eq!(hint_scene(false, false, false, true, true), HintScene::SplitDrag);
        assert_eq!(hint_scene(false, false, false, false, true), HintScene::FileDrag);
        assert_eq!(hint_scene(false, false, false, false, false), HintScene::List);
    }
}

#[cfg(test)]
mod status_disk_tests {
    use super::status_disk_text;

    fn info(speed: Option<u32>) -> crate::diskinfo::DiskInfo {
        crate::diskinfo::DiskInfo {
            media: "SSD", channel: "PCIe 3.0 ×4 · NVMe".into(), form: None,
            link: "直连".into(), seq_read_mbps: speed,
            capacity: 954 * 1024 * 1024 * 1024, evidence: vec![],
        }
    }

    #[test]
    fn status_disk_text_is_compact() {
        let info = info(Some(1650));
        let s = status_disk_text(&info);
        assert!(s.contains("PCIe 3.0 ×4 · NVMe"), "{s}");
        assert!(s.contains("实测 1650 MB/s"), "{s}");
        assert!(!s.contains("无法自动识别"), "status bar must stay compact");
        // 形态与连接方式不进状态栏：属性页才是全量。
        assert!(!s.contains("直连"), "{s}");
        // 容量走全局 format_size，单位不能自己算。
        assert!(s.starts_with(&crate::loader::format_size(info.capacity)), "{s}");
    }

    /// 速度还没测出来时只留「容量 · 通道」，不写「—」占位。
    #[test]
    fn status_disk_text_drops_speed_when_unknown() {
        let s = status_disk_text(&info(None));
        assert!(!s.contains("实测"), "{s}");
        assert!(!s.contains('—'), "{s}");
        assert!(s.contains("PCIe 3.0 ×4 · NVMe"), "{s}");
    }

    /// 窄窗口：空隙不够就返回负预算，调用方据此整段不画（不是硬画上去）。
    #[test]
    fn status_disk_budget_shrinks_and_can_go_negative() {
        // 宽窗口：空隙远大于自身间隔，预算充裕。
        let wide = super::status_disk_avail(200.0, 900.0, false);
        assert!(wide > super::STATUS_DISK_MIN_W, "{wide}");
        // 窄窗口：空隙只剩 40，扣掉 18 + 14 后连一个字都放不下。
        let narrow = super::status_disk_avail(300.0, 340.0, false);
        assert!(narrow < super::STATUS_DISK_MIN_W, "{narrow}");
        // 更窄：预算必须是负数，调用方绝不能拿它去 fit。
        assert!(super::status_disk_avail(300.0, 310.0, false) < 0.0);
    }

    /// 有通知待显示时要额外让出通知槽宽度，且让位后只会更小。
    #[test]
    fn status_disk_yields_to_pending_notification() {
        let quiet = super::status_disk_avail(200.0, 700.0, false);
        let busy = super::status_disk_avail(200.0, 700.0, true);
        assert!(busy < quiet, "通知待显示时必须让位：{busy} vs {quiet}");
        // 让出的正是通知槽最小宽度（92 + 间隔 12）。
        assert!((quiet - busy - 104.0).abs() < 0.01, "{}", quiet - busy);
        // 让位后预算低于门槛 → 硬盘信息整段隐藏，而不是压到通知上。
        assert!(super::status_disk_avail(200.0, 400.0, true) < super::STATUS_DISK_MIN_W);
    }
}

#[cfg(test)]
mod context_menu_preview_tests {
    use crate::contextmenu;

    /// 设置 › 菜单 的预览行依赖 `contextmenu::label` 取文字。曾经只查主表，
    /// 收藏项 / 回收站 / 标签栏等 key 查不到而整列空白。这条把「每个 key 都
    /// 有非空标签」钉死，任何新增菜单项忘了登记都会在这里失败。
    #[test]
    fn every_menu_key_renders_a_label() {
        for (menu, reg) in contextmenu::MENUS {
            for (key, _) in reg.iter() {
                let l = contextmenu::label(key);
                assert!(!l.trim().is_empty(),
                        "菜单「{menu}」的项「{key}」没有展示名，预览会空白");
            }
        }
    }

    /// 每套菜单都要能映射到运行时 MenuId，否则宽度退化成固定 232，
    /// 长菜单会被截断。
    #[test]
    fn every_menu_maps_to_a_width_source() {
        for (menu, _) in contextmenu::MENUS {
            assert!(super::menu_id_for(menu).is_some(),
                    "菜单「{menu}」没有对应 MenuId，宽度只能靠兜底值");
        }
    }
}

#[cfg(test)]
mod alt_double_tests {
    use super::*;

    #[test]
    fn both_presses_must_hold_alt() {
        let alt = Modifiers { alt: true, ..Default::default() };
        let plain = Modifiers::default();
        assert!(alt_double_modifiers(Some(alt), Some(alt), true));
        assert!(!alt_double_modifiers(Some(plain), Some(alt), true));
        assert!(!alt_double_modifiers(Some(alt), Some(plain), true));
        assert!(!alt_double_modifiers(None, Some(alt), true));
        assert!(!alt_double_modifiers(Some(alt), Some(alt), false));
    }
}

#[cfg(test)]
mod command_bar_right_cluster_tests {
    /// 回归：自定义按钮分支（用户改过命令栏顺序）曾经只画那排按钮就返回，
    /// 右侧簇（排序/查看/更多）与 AI 按钮整段丢失，表现为「右边一大块空白 +
    /// AI 键消失」。这条断言两个分支都必须调用右侧簇绘制。
    #[test]
    fn both_branches_draw_the_right_cluster() {
        let src = include_str!("ui_04.rs");
        let custom = src.find("native_chip_row(d, ui, rect.left() + 8.0, Some(rect.right() - right_reserved),")
            .expect("自定义按钮分支存在");
        let tail = &src[custom..];
        let cluster_calls = tail.matches("draw_command_right_cluster(").count();
        assert!(cluster_calls >= 2,
                "自定义分支与内置分支都要画右侧簇+AI 按钮，当前只找到 {cluster_calls} 处调用");
    }
}


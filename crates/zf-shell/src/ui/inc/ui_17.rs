#[cfg(test)]
mod command_row_fit_tests {
    use super::*;

    /// 用户实测：窗口 1200pt、命令栏 10 个带文字按钮，右侧簇（排序/查看/
    /// 更多 + AI）也带文字，两组直接叠成一坨。这条锁住「放不下就整排退化成
    /// 纯图标」的判定。
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn command_row_compacts_when_chips_would_collide() {
        // 10 个带文字按钮 + 完整右侧簇：990（用户那张截图的实际宽度）放不下。
        assert!(!command_row_fits_labelled(10, 990.0, true));
        // 1200 就够放下完整簇。
        assert!(command_row_fits_labelled(10, 1200.0, true));
        // 自定义排自带排序/查看/更多时右侧只剩 AI，990 也够放带文字。
        assert!(command_row_fits_labelled(10, 990.0, false));
        // 很窄的窗口即使只需 AI 也要收紧。
        assert!(!command_row_fits_labelled(10, 860.0, false));
        // 紧凑态每个按钮只有图标宽（30），带文字是 78；这是"自动变小图标"
        // 的实际宽度来源，两条常量不能相等。
        assert!(CHIP_W_ICON < CHIP_W_LABEL);
    }

    /// 紧凑模式下「新建」仍是带文字宽度（78），其余按钮才是 30：
    /// 用户明确要求「除了新建按钮外」才变成纯图标。
    #[test]
    fn compact_row_keeps_newfolder_labelled() {
        // 10 个按钮：新建 78 + 9 个 30 + 10 个间隙。
        let expect = (CHIP_W_LABEL + CHIP_GAP) + 9.0 * (CHIP_W_ICON + CHIP_GAP);
        assert!((command_row_compact_width(10) - expect).abs() < 0.01);
        // 只有新建一个时，宽度就是带文字那一格。
        assert!((command_row_compact_width(1) - (CHIP_W_LABEL + CHIP_GAP)).abs() < 0.01);
        // 紧凑宽度必须明显小于「全带文字」的宽度。
        assert!(command_row_compact_width(10) < 10.0 * (CHIP_W_LABEL + CHIP_GAP));
    }
}





#[cfg(test)]
mod index_size_bar_tests {
    use super::*;

    fn file(name: &str, size: u64) -> Entry {
        let path = PathBuf::from(format!("C:/d/{name}"));
        Entry {
            name: name.to_owned(),
            path,
            is_dir: false,
            size,
            modified: 0,
            kind: FileKind::Other,
            attributes: 0,
        }
    }

    fn dir(name: &str) -> Entry {
        let path = PathBuf::from(format!("C:/d/{name}"));
        Entry {
            name: name.to_owned(),
            path,
            is_dir: true,
            size: 0,
            modified: 0,
            kind: FileKind::Other,
            attributes: 0,
        }
    }

    fn child(size: u64, state: u8) -> IndexChild {
        IndexChild { size, state }
    }

    /// 索引未启用 / 旧快照：分母必须还是「只算文件」，行为不能回退。
    #[test]
    fn folder_total_without_snapshot_counts_files_only() {
        let entries = vec![file("a.bin", 100), file("b.bin", 40), dir("sub")];
        assert_eq!(folder_total_of(&entries, None), 140);
    }

    /// 有快照时把「已完整索引」目录的子树字节算进分母，扫光中的目录不算
    /// （它的大小还没定，算进去所有条会一起跳），未收录的也不算。
    #[test]
    fn folder_total_adds_only_fully_indexed_subtrees() {
        let entries = vec![file("a.bin", 100), dir("done"), dir("busy"), dir("absent")];
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert("done".into(), child(900, 0));
        m.insert("busy".into(), child(5_000, 1));
        m.insert("absent".into(), child(4_000, 2));
        assert_eq!(folder_total_of(&entries, Some(&m)), 1000);
    }

    /// 文件永远用真实字节数（和大小列显示一致），不跟着索引里的 `s` 跑；
    /// 目录没有名字命中时贡献 0。
    #[test]
    fn folder_total_uses_real_file_sizes_and_ignores_unknown_dirs() {
        let entries = vec![file("a.bin", 10), dir("nodata")];
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert("a.bin".into(), child(999, 0));
        assert_eq!(folder_total_of(&entries, Some(&m)), 10);
    }

    /// 三种状态各自的画法：0 = 实心霓虹，1 = 扫光，2 = 未收录
    /// （文件用宿主自己的 size 补回普通蓝条，目录只剩轨道）。
    #[test]
    fn size_bar_model_maps_every_index_state() {
        let total = 1000;
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert("idx.bin".into(), child(250, 0));
        m.insert("scan.bin".into(), child(0, 1));
        m.insert("gone.bin".into(), child(0, 2));
        let c = Some(&m);
        assert_eq!(size_bar_model(&file("idx.bin", 250), total, c, 2), SizeBar::Solid(0.25));
        assert_eq!(size_bar_model(&file("scan.bin", 250), total, c, 2), SizeBar::Busy);
        // k=2 的文件：目录已在索引里，但这个文件被 exclude / 刚新建挡住。
        // 不能退化成空轨道 —— 用宿主手里的 size 画和旧实现一样的普通蓝条。
        assert_eq!(size_bar_model(&file("gone.bin", 250), total, c, 2), SizeBar::Plain(0.25));
        // 表里没有这个名字：扫描中 = 索引中（扫光），已完整 = 未收录。
        assert_eq!(size_bar_model(&file("new.bin", 250), total, c, 1), SizeBar::Busy);
        assert_eq!(size_bar_model(&file("new.bin", 250), total, c, 2), SizeBar::Plain(0.25));
    }

    /// 未收录的文件条不能是回退：k=2 且不是目录时，条宽必须按真实 size 走；
    /// 目录在 k=2 时仍然只有轨道（没有可信的子树字节和）。
    #[test]
    fn unindexed_file_keeps_its_proportional_bar() {
        let total = 400;
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert("old.bin".into(), child(100, 0));
        // 目录已在快照里（exclude 挡住了这个文件），文件自己不在表里。
        m.insert("sub".into(), child(300, 0));
        let c = Some(&m);
        let fresh = file("fresh.bin", 100);
        assert_eq!(size_bar_model(&fresh, total, c, 2), SizeBar::Plain(0.25));
        // 明确 k=2 的文件也一样（有的插件会给未收录条目也留一条记录）。
        let mut m2: HashMap<String, IndexChild> = HashMap::new();
        m2.insert("fresh.bin".into(), child(0, 2));
        m2.insert("sub".into(), child(300, 2));
        let c2 = Some(&m2);
        assert_eq!(size_bar_model(&fresh, total, c2, 2), SizeBar::Plain(0.25));
        assert_eq!(size_bar_model(&dir("sub"), total, c2, 2), SizeBar::Track);
        // 分母为 0 时文件也没比例可画：保持「不画」而不是画一条空轨道。
        assert_eq!(size_bar_model(&fresh, 0, c2, 2), SizeBar::Hidden);
    }

    /// 首次建库：索引开着、快照里一条子项都没有、插件 state = scanning。
    /// 这时**必须**当「有表」交出去，让每行拿到 `Busy`，否则最该有缓冲动画的
    /// 场景反而一条扫光都没有。
    #[test]
    fn empty_snapshot_while_scanning_still_shows_busy_rows() {
        let empty: HashMap<String, IndexChild> = HashMap::new();
        assert!(index_children_view(true, &empty, 1).is_some(),
                "空表 + 扫描中不能退回旧画法");
        let c = index_children_view(true, &empty, 1);
        // 每行都是扫光：文件、文件夹都一样，分母为 0 也照画（那是「正在量」）。
        assert_eq!(size_bar_model(&file("a.bin", 0), 0, c, 1), SizeBar::Busy);
        assert_eq!(size_bar_model(&dir("sub"), 0, c, 1), SizeBar::Busy);
        assert_eq!(size_bar_model(&file("a.bin", 10), 10, c, 1), SizeBar::Busy);
    }

    /// 空表 + 不在扫描（ready / idle）：这一帧没有任何数据，别凭空画条 ——
    /// 交 `None` 退回旧画法。
    #[test]
    fn empty_snapshot_when_ready_keeps_the_old_painting() {
        let empty: HashMap<String, IndexChild> = HashMap::new();
        assert!(index_children_view(true, &empty, 2).is_none());
        assert!(index_children_view(true, &empty, 0).is_none());
        // 索引关了也一样，哪怕表里有东西。
        assert!(index_children_view(false, &empty, 1).is_none());
    }

    /// 非空快照 + 扫描中：仍然按名字查表 —— 命中就用命中那条的状态
    /// （已完整的继续画霓虹），缺失才走 `missing_state = 1`（扫光）。
    #[test]
    fn non_empty_snapshot_while_scanning_looks_names_up() {
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert("done.bin".into(), child(400, 0));
        m.insert("half.bin".into(), child(0, 1));
        let c = index_children_view(true, &m, 1);
        assert!(c.is_some());
        assert_eq!(size_bar_model(&file("done.bin", 400), 1000, c, 1), SizeBar::Solid(0.4));
        assert_eq!(size_bar_model(&file("half.bin", 400), 1000, c, 1), SizeBar::Busy);
        // 表里没有的名字：扫描中 → 扫光。
        assert_eq!(size_bar_model(&file("unseen.bin", 100), 1000, c, 1), SizeBar::Busy);
        assert_eq!(size_bar_model(&dir("unseen"), 1000, c, 1), SizeBar::Busy);
    }

    /// 文件夹：没有快照就一条都不画（旧行为）；有快照且已索引就按子树占比画；
    /// 索引中同样是扫光。
    #[test]
    fn directory_bars_need_a_snapshot_and_a_complete_state() {
        let total = 1000;
        assert_eq!(size_bar_model(&dir("sub"), total, None, 2), SizeBar::Hidden);

        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert("sub".into(), child(400, 0));
        m.insert("busy".into(), child(0, 1));
        let c = Some(&m);
        assert_eq!(size_bar_model(&dir("sub"), total, c, 2), SizeBar::Solid(0.4));
        assert_eq!(size_bar_model(&dir("busy"), total, c, 2), SizeBar::Busy);
        // 未收录的目录：只剩极淡的轨道（文件才会补普通蓝条）。
        assert_eq!(size_bar_model(&dir("gone"), total, c, 2), SizeBar::Track);
    }

    /// 索引关闭时文件仍是原来的纯蓝色条；总数为 0 时整行不画。
    #[test]
    fn plain_bar_is_kept_when_the_index_is_off() {
        assert_eq!(size_bar_model(&file("a.bin", 300), 1000, None, 2), SizeBar::Plain(0.3));
        assert_eq!(size_bar_model(&file("a.bin", 0), 0, None, 2), SizeBar::Hidden);
        // 占比夹在 0..1，坏数据也不会画出轨道的条。
        assert_eq!(size_bar_model(&file("a.bin", 5_000), 1000, None, 2), SizeBar::Plain(1.0));
    }

    /// 扫光相位：0..1 之间来回（三角波），并且真的扫到轨道两端。
    #[test]
    fn shimmer_phase_ping_pongs_inside_the_track() {
        let mut prev = shimmer_pos(0.0);
        assert!(prev.abs() < 1e-6);
        let mut max = 0.0f32;
        for i in 0..=200 {
            let t = i as f64 * 0.02;
            let p = shimmer_pos(t);
            assert!((0.0..=1.0).contains(&p), "phase out of range at t={t}");
            // 相邻两帧的位移很小：高光带是滑过去的，不会跳。
            assert!((p - prev).abs() < 0.05, "phase jumped at t={t}");
            max = max.max(p);
            prev = p;
        }
        assert!(max > 0.98, "扫光必须扫到轨道末端");
        // 半个周期到另一端，一个整周期回到起点（来回，不是一路往前）。
        assert!(shimmer_pos(SHIMMER_PERIOD) > 0.98);
        assert!(shimmer_pos(SHIMMER_PERIOD * 2.0).abs() < 1e-3);
    }

    /// 分屏用错表（major）的回归：两栏两个标签、两个目录，**行模型必须各自
    /// 取自己那张表**。
    ///
    /// 旧实现只有一个（活动标签的）`index_children`，另一栏的行会拿自己目录的
    /// 名字去查对面目录的表：名字撞上就画出错位的比例，撞不上就把有索引的文件
    /// 画成「未收录」（普通蓝条）。这里用同一批行名分别走两栏的 `PaneIndex`，
    /// 断言结果互不相同且各自正确。
    #[test]
    fn split_view_rows_use_their_own_pane_table() {
        fn stats(entries: &[(&str, u64)]) -> crate::app::IndexPaneStats {
            let mut m: HashMap<String, IndexChild> = HashMap::new();
            for (name, size) in entries { m.insert((*name).to_owned(), child(*size, 0)); }
            crate::app::IndexPaneStats {
                children: std::sync::Arc::new(m),
                missing_state: 2,
                truncated: false,
            }
        }
        let mut by_tab: HashMap<u64, crate::app::IndexPaneStats> = HashMap::new();
        by_tab.insert(7, stats(&[("报告.docx", 250)]));
        by_tab.insert(9, stats(&[("音乐.mp3", 900)]));

        let left = pane_index_of(&by_tab, true, 7);
        let right = pane_index_of(&by_tab, true, 9);
        let total = 1000;
        // 左栏：自己的名字命中 → 实心霓虹；右栏同名的行是「未收录」→ 普通蓝条
        // （文件用宿主自己的 size，而不是 0 或错位的 900/1000）。
        assert_eq!(size_bar_model(&file("报告.docx", 250), total,
                                   left.children, left.missing_state), SizeBar::Solid(0.25));
        assert_eq!(size_bar_model(&file("报告.docx", 250), total,
                                   right.children, right.missing_state), SizeBar::Plain(0.25));
        // 右栏反过来，且条宽按**自己目录**的子树字节算（900/1000）。
        assert_eq!(size_bar_model(&file("音乐.mp3", 900), total,
                                   right.children, right.missing_state), SizeBar::Solid(0.9));
        assert_eq!(size_bar_model(&file("音乐.mp3", 900), total,
                                   left.children, left.missing_state), SizeBar::Plain(0.9));

        // 不在表里的标签（虚拟页 / 枚举未完成）：旧画法，不借用别人的表。
        let none = pane_index_of(&by_tab, true, 42);
        assert!(none.children.is_none());
        assert_eq!(none.missing_state, 2);
        assert_eq!(size_bar_model(&file("报告.docx", 250), total,
                                   none.children, none.missing_state), SizeBar::Plain(0.25));
        // 索引关掉时即使有表也一律退回旧画法。
        assert!(pane_index_of(&by_tab, false, 7).children.is_none());
    }

    /// 截断的目录**照常**用它已有的条目画条：`truncated` 只是状态栏的一句
    /// 说明，绝不能因此把整列降级成「未收录」。
    #[test]
    fn truncated_directory_still_paints_its_known_rows() {
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert("a.bin".to_owned(), child(400, 0));
        let mut by_tab: HashMap<u64, crate::app::IndexPaneStats> = HashMap::new();
        by_tab.insert(1, crate::app::IndexPaneStats {
            children: std::sync::Arc::new(m),
            missing_state: 2,
            truncated: true,
        });
        let idx = pane_index_of(&by_tab, true, 1);
        // 表里有的条目：实心霓虹，和没被截断时一模一样。
        assert_eq!(size_bar_model(&file("a.bin", 400), 1000, idx.children, idx.missing_state),
                   SizeBar::Solid(0.4));
        // 被砍掉的尾巴按「未收录」处理（普通蓝条），不是整页退化。
        assert_eq!(size_bar_model(&file("tail.bin", 100), 1000, idx.children, idx.missing_state),
                   SizeBar::Plain(0.1));
    }
}

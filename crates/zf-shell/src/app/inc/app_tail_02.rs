/// 曲线配置是后加的持久化字段：这里锁的是「旧状态文件缺字段时仍然得到默认
/// 三条曲线」，以及越界值不会把界面带进一条曲线都没有的状态。
#[cfg(test)]
mod opchart_persist_tests {
    use super::*;
    use crate::opchart::{OpChartCfg, Series, PALETTE};

    const LEGACY_STATE: &str =
        r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    fn assert_copy<T: Copy>() {}

    #[test]
    fn legacy_state_defaults_op_chart_to_speed_read_and_write() {
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        let snapshot = initialized_persisted_snapshot(persisted);
        let default = OpChartCfg::default();
        assert_eq!(snapshot.op_chart_active, default.active);
        assert_eq!(snapshot.op_chart_colors, default.colors);
        let cfg = normalized_op_chart(snapshot.op_chart_active, snapshot.op_chart_colors);
        assert_eq!(cfg, default);
        assert_eq!(cfg.active_count(), 3);
        assert!(cfg.on(Series::Speed) && cfg.on(Series::DiskRead) && cfg.on(Series::DiskWrite));
    }

    #[test]
    fn op_chart_settings_round_trip_through_state_json() {
        let mut p = Persisted::default();
        p.op_chart_active = Series::Speed.bit() | Series::Cpu.bit();
        p.op_chart_colors = [5, 4, 3, 2, 1, 0];
        let json = serde_json::to_string(&p).unwrap();
        // 字段名保持现有风格（snake_case），与前面的开关一致。
        assert!(json.contains("\"op_chart_active\"") && json.contains("\"op_chart_colors\""));
        let back: Persisted = serde_json::from_str(&json).unwrap();
        let back = initialized_persisted_snapshot(back);
        assert_eq!(back.op_chart_active, p.op_chart_active);
        assert_eq!(back.op_chart_colors, p.op_chart_colors);
    }

    #[test]
    fn broken_op_chart_values_fall_back_instead_of_blanking_the_chart() {
        // 位越界：没有任何一条已知曲线，必须回落到默认三条。
        let cfg = normalized_op_chart(0b1000_0000, [0, 1, 2, 3, 4, 5]);
        assert_eq!(cfg.active, OpChartCfg::default().active);
        // 全 0 的启用位：旧文件缺字段的形态。
        let cfg = normalized_op_chart(0, [0, 1, 2, 3, 4, 5]);
        assert_eq!(cfg.active_count(), 3);
        // 颜色槽越界：逐个回落到序列自身下标，永远指向真实颜色。
        let cfg = normalized_op_chart(Series::Speed.bit(), [200, 9, 3, 4, 5, 6]);
        for s in Series::ALL {
            assert!((cfg.slot(s) as usize) < PALETTE.len());
        }
        assert_eq!(cfg.slot(Series::Speed), Series::Speed.index() as u8);
    }

    #[test]
    fn ui_config_carries_the_chart_settings_and_stays_copy() {
        assert_copy::<UiConfig>();
        assert_eq!(UiConfig::default().op_chart, OpChartCfg::default());
        let persisted = fresh_persisted();
        let snapshot = initialized_persisted_snapshot(persisted);
        let cfg = normalized_op_chart(snapshot.op_chart_active, snapshot.op_chart_colors);
        assert_eq!(cfg, UiConfig::default().op_chart);
    }

    // ---- 「曲线」页的三个 Action（App::apply_one 就调这三个函数）----------

    #[test]
    fn toggle_action_never_turns_the_last_curve_off() {
        // 只剩一条时必须点不动：全关之后图上只剩坐标轴，而且图例随曲线一起
        // 消失，用户再没有入口把它打开。设置页另有一条状态行说明这条规则。
        let mut cfg = OpChartCfg::default();
        // 默认三条：关掉两条都正常生效。
        assert!(opchart_toggle(&mut cfg, Series::Speed.index() as u8));
        assert!(opchart_toggle(&mut cfg, Series::DiskRead.index() as u8));
        assert_eq!(cfg.active_count(), 1);
        assert!(!opchart_toggle(&mut cfg, Series::DiskWrite.index() as u8), "最后一条不该被关掉");
        assert_eq!(cfg.active_count(), 1);
        assert!(cfg.on(Series::DiskWrite));
        // 再打开一条就恢复正常：开、关都生效。
        assert!(opchart_toggle(&mut cfg, Series::Cpu.index() as u8));
        assert_eq!(cfg.active_count(), 2);
        assert!(opchart_toggle(&mut cfg, Series::Cpu.index() as u8));
        assert_eq!(cfg.active_count(), 1);
        // 越界下标（历史 / 手改坏的状态文件）忽略，并且报告「没改」。
        assert!(!opchart_toggle(&mut cfg, 200));
        assert_eq!(cfg.active_count(), 1);
    }

    #[test]
    fn cycle_action_never_paints_two_curves_the_same_colour() {
        let mut cfg = OpChartCfg::default();
        let start = cfg.slot(Series::Speed);
        let mut back = false;
        for _ in 0..PALETTE.len() {
            assert!(opchart_cycle_color(&mut cfg, Series::Speed.index() as u8));
            let slot = cfg.slot(Series::Speed);
            assert!((slot as usize) < PALETTE.len(), "槽位必须落在调色板内");
            for other in Series::ALL {
                if other != Series::Speed {
                    assert_ne!(slot, cfg.slot(other),
                               "速度曲线撞上了「{}」的颜色", other.label());
                }
            }
            if slot == start { back = true; break; }
        }
        assert!(back, "只在空闲槽之间循环，一圈之内必须回到初始槽位");
        assert!(!opchart_cycle_color(&mut cfg, 99), "越界下标不该改配置");
    }

    #[test]
    fn reset_action_restores_the_factory_three_curves_and_palette() {
        let mut cfg = OpChartCfg { active: Series::Cpu.bit(), colors: [7, 7, 7, 7, 7, 7] };
        assert!(opchart_reset(&mut cfg));
        assert_eq!(cfg, OpChartCfg::default());
        // 默认就是用户要求的「速度 + 硬盘读取 + 硬盘写入」三条。
        assert_eq!(cfg.active_count(), 3);
        assert!(cfg.on(Series::Speed) && cfg.on(Series::DiskRead) && cfg.on(Series::DiskWrite));
        assert!(!cfg.on(Series::Cpu) && !cfg.on(Series::Ops) && !cfg.on(Series::DiskIo));
        // 本来就是默认值：不该再报「改过了」，否则每点一次就白写一次状态文件。
        assert!(!opchart_reset(&mut cfg), "无变化时不应标脏");
    }

    /// 坏状态文件可能把两个序列指到同一格：越界槽回落到「序列自身下标」，
    /// 而那一格正好被别的序列占着。归一化必须顺延到空槽，不能放过撞色。
    #[test]
    fn normalizing_op_chart_breaks_colliding_colour_slots() {
        let cfg = normalized_op_chart(Series::Speed.bit(), [3, 200, 0, 1, 2, 4]);
        let slots: Vec<u8> = Series::ALL.iter().map(|s| cfg.slot(*s)).collect();
        let mut uniq = slots.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), slots.len(), "归一化后仍有两条曲线同色: {slots:?}");
        for slot in &slots {
            assert!((*slot as usize) < PALETTE.len(), "槽位越界: {slots:?}");
        }
        // 第一个序列的合法且空闲的槽位必须原样保留：用户挑的颜色不能被顺手换掉。
        assert_eq!(cfg.slot(Series::Speed), 3);
    }
}

/// 「索引」页自动重建门控的纯函数契约。
///
/// 这一组测试**不碰 DLL、不碰 App、不碰时间**：门控判定全部由入参决定，所以
/// 跨午夜、边界包含、非法时间这些最容易写错的点可以逐条固定下来。
#[cfg(test)]
mod index_gate_tests {
    use super::*;

    /// 用例里的 `"HH:MM"` → 分钟数；写错时间格式会在这里直接炸，而不是悄悄通过。
    fn hm(s: &str) -> u32 {
        parse_hhmm(s).unwrap_or_else(|| panic!("用例里的 {s} 必须是合法 HH:MM"))
    }

    fn mins(n: u64) -> Duration { Duration::from_secs(n * 60) }

    #[test]
    fn parse_hhmm_only_accepts_strict_five_byte_times() {
        assert_eq!(parse_hhmm("00:00"), Some(0));
        assert_eq!(parse_hhmm("02:00"), Some(120));
        assert_eq!(parse_hhmm("23:59"), Some(23 * 60 + 59));
        // 首尾空白允许：用户从记事本粘过来常带空格。
        assert_eq!(parse_hhmm(" 07:30 "), Some(7 * 60 + 30));
        // 与 DLL 的 parse_hhmm 同一套严格规则：不补零、越界、全角冒号一律非法。
        for bad in ["", "7:30", "2:00", "07:3", "07:300", "24:00", "02:60",
                    "02：00", "aa:bb", "-1:00", "07-30"] {
            assert_eq!(parse_hhmm(bad), None, "「{bad}」不该被当成合法时间");
        }
    }

    #[test]
    fn schedule_window_same_day_is_start_inclusive_end_exclusive() {
        let (s, e) = (Some(hm("02:00")), Some(hm("06:00")));
        assert!(!schedule_window_open(true, s, e, 0), "00:00 在窗口之前");
        assert!(!schedule_window_open(true, s, e, hm("01:59")), "01:59 还没到");
        assert!(schedule_window_open(true, s, e, hm("02:00")), "起点包含");
        assert!(schedule_window_open(true, s, e, hm("03:30")), "窗口内部");
        assert!(schedule_window_open(true, s, e, hm("05:59")), "最后一分钟仍在内");
        assert!(!schedule_window_open(true, s, e, hm("06:00")), "终点不含");
        assert!(!schedule_window_open(true, s, e, hm("23:00")), "同天窗口不跨到夜里");
    }

    #[test]
    fn schedule_window_spans_midnight() {
        // 22:00–03:00：跨午夜是最容易写错的一档（写成 start<now<end 就永远不成立）。
        let (s, e) = (Some(hm("22:00")), Some(hm("03:00")));
        assert!(!schedule_window_open(true, s, e, hm("12:00")), "中午不在窗口内");
        assert!(!schedule_window_open(true, s, e, hm("21:59")), "21:59 还没开始");
        assert!(schedule_window_open(true, s, e, hm("22:00")), "起点包含");
        assert!(schedule_window_open(true, s, e, hm("23:59")), "午夜之前");
        assert!(schedule_window_open(true, s, e, hm("00:00")), "跨过午夜仍在窗口内");
        assert!(schedule_window_open(true, s, e, hm("02:59")), "凌晨仍未结束");
        assert!(!schedule_window_open(true, s, e, hm("03:00")), "终点不含");
    }

    #[test]
    fn equal_start_and_end_means_all_day() {
        let t = Some(hm("00:00"));
        for now in [0, 1, 12 * 60, 23 * 60 + 59] {
            assert!(schedule_window_open(true, t, t, now), "起止相等应视为全天");
        }
        let nine = Some(hm("09:00"));
        assert!(schedule_window_open(true, nine, nine, hm("08:59")));
    }

    #[test]
    fn schedule_gate_off_or_invalid_never_blocks() {
        let (s, e) = (Some(hm("02:00")), Some(hm("06:00")));
        assert!(!schedule_window_open(true, s, e, hm("12:00")));
        assert!(schedule_window_open(false, s, e, hm("12:00")), "关掉门控就该放行");
        // 解析失败按「不限制」处理：打错一个字不该让自动索引永久失效。
        assert!(schedule_window_open(true, None, e, hm("12:00")));
        assert!(schedule_window_open(true, s, None, hm("12:00")));
    }

    #[test]
    fn idle_gate_needs_enough_idle_time() {
        assert!(idle_gate_open(true, mins(5), 5, false), "正好到点即放行");
        assert!(idle_gate_open(true, mins(9), 5, false));
        assert!(!idle_gate_open(true, mins(4), 5, false), "差一秒都不行");
        assert!(!idle_gate_open(true, Duration::ZERO, 5, false));
    }

    #[test]
    fn idle_gate_is_closed_while_file_ops_run() {
        // 复制 / 移动 / 删除正在跑：即使已经空闲 30 分钟也不扫。
        assert!(!idle_gate_open(true, mins(30), 5, true));
        // 门控关掉时文件操作也不再是理由（用户明确要「按周期扫」）。
        assert!(idle_gate_open(false, Duration::ZERO, 5, true));
        assert!(idle_gate_open(false, Duration::ZERO, 5, false));
    }

    #[test]
    fn interval_gate_zero_means_manual_only() {
        assert!(!interval_gate_open(0, mins(10_000)), "0 = 只手动重建");
        assert!(!interval_gate_open(15, mins(14)), "还没到 15 分钟");
        assert!(interval_gate_open(15, mins(15)), "到点");
        assert!(interval_gate_open(60, mins(90)));
    }

    #[test]
    fn auto_due_requires_every_gate() {
        // 全开 → 到点。
        assert!(index_auto_due(true, false, true, true, true));
        // 任一条不满足都不许扫（与关系，逐个翻转验证）。
        assert!(!index_auto_due(false, false, true, true, true), "插件/自动关闭");
        assert!(!index_auto_due(true, true, true, true, true), "正在扫描");
        assert!(!index_auto_due(true, false, false, true, true), "周期未到");
        assert!(!index_auto_due(true, false, true, false, true), "输入不空闲");
        assert!(!index_auto_due(true, false, true, true, false), "不在时间段内");
    }

    #[test]
    fn frame_has_user_input_ignores_repaint_only_frames() {
        // 纯重绘帧：没有事件、指针没动、按钮没按下 —— 空闲计时必须继续走。
        assert!(!frame_has_user_input(InputProbe {
            events: 0,
            pointer_delta: egui::Vec2::ZERO,
            pointer_down: false,
        }));
        assert!(frame_has_user_input(InputProbe {
            events: 1,
            pointer_delta: egui::Vec2::ZERO,
            pointer_down: false,
        }));
        assert!(frame_has_user_input(InputProbe {
            events: 0,
            pointer_delta: egui::Vec2::new(0.0, 3.0),
            pointer_down: false,
        }));
        assert!(frame_has_user_input(InputProbe {
            events: 0,
            pointer_delta: egui::Vec2::ZERO,
            pointer_down: true,
        }));
    }

    #[test]
    fn cross_midnight_window_covers_a_full_night_of_idle_rebuilds() {
        // 组合用例：22:30–05:00 的窗口里，凌晨 01:00 必须允许自动扫描，
        // 而白天 10:00 必须不允许 —— 这是「夜里自动索引」的原始需求。
        let (s, e) = (Some(hm("22:30")), Some(hm("05:00")));
        assert!(schedule_window_open(true, s, e, hm("01:00")));
        assert!(!schedule_window_open(true, s, e, hm("10:00")));
        assert!(index_auto_due(
            true, false, interval_gate_open(60, mins(60)), 
            idle_gate_open(true, mins(6), 5, false),
            schedule_window_open(true, s, e, hm("01:00")),
        ));
        assert!(!index_auto_due(
            true, false, interval_gate_open(60, mins(60)),
            idle_gate_open(true, mins(6), 5, true),
            schedule_window_open(true, s, e, hm("01:00")),
        ), "夜里但文件操作还在跑，仍然不扫");
    }

    #[test]
    fn idle_origin_takes_the_later_of_input_and_gate_change() {
        let now = Instant::now();
        let long_ago = now - Duration::from_secs(3600);
        // 门控参数比输入晚 → 起点是门控时刻。
        assert_eq!(index_idle_origin(now - Duration::from_secs(600), now), now);
        // 输入比门控晚 → 起点是输入时刻。
        assert_eq!(index_idle_origin(now, long_ago), now);
        // 两者相同也无所谓，返回同一个即可。
        assert_eq!(index_idle_origin(now, now), now);
    }

    #[test]
    fn gate_param_change_blocks_the_first_tick_after_change() {
        // 场景：一小时没动过（`index_last_input` 很旧），用户在设置页刚把
        // idle_minutes / 启用开关改掉。旧实现拿那个旧戳去比空闲门，第一次 tick
        // 就直接通过 → 立刻全盘重建。
        let now = Instant::now();
        let stale = now - Duration::from_secs(3600);
        let before = IndexGateSig {
            auto_idle: true, idle_minutes: 5, auto_schedule: false,
            start: Some(hm("02:00")), end: Some(hm("06:00")),
        };
        let after = IndexGateSig { idle_minutes: 1, ..before };
        assert!(after.changed_from(Some(before)), "改 idle_minutes 必须算「参数变了」");
        assert!(!after.changed_from(Some(after)), "参数没变就不该反复重置");
        assert!(after.changed_from(None), "第一帧（还没记过签名）视为变化");

        // 参数刚变的那一帧：起点被抬到现在 → 空闲门关闭 → 不重建。
        let gate_at = now;
        let idle_ok = idle_gate_open(
            after.auto_idle, index_idle_origin(stale, gate_at).elapsed(),
            after.idle_minutes, false);
        assert!(!idle_ok, "参数刚变就立刻算空闲是 bug");
        assert!(!index_auto_due(true, false, true, idle_ok, true),
                "门控参数变化后的第一次 tick 不许自动重建");

        // 对照：参数没变、一小时没输入 → 该重建。
        let idle_ok = idle_gate_open(
            before.auto_idle, index_idle_origin(stale, stale).elapsed(),
            before.idle_minutes, false);
        assert!(idle_ok);
        assert!(index_auto_due(true, false, true, idle_ok, true));
    }

    #[test]
    fn gate_signature_tracks_every_gating_setting() {
        // 签名必须覆盖空闲门与时间段门的全部输入：漏一个就会回到「刚改完设置
        // 就立刻全盘重建」。
        let base = IndexGateSig {
            auto_idle: true, idle_minutes: 5, auto_schedule: true,
            start: Some(hm("02:00")), end: Some(hm("06:00")),
        };
        for changed in [
            IndexGateSig { auto_idle: false, ..base },
            IndexGateSig { idle_minutes: 30, ..base },
            IndexGateSig { auto_schedule: false, ..base },
            IndexGateSig { start: Some(hm("03:00")), ..base },
            IndexGateSig { end: Some(hm("07:00")), ..base },
        ] {
            assert!(changed.changed_from(Some(base)), "{changed:?} 没被签名捕捉到");
        }
        assert!(!base.changed_from(Some(base)));
    }
}
#[cfg(test)]
mod index_dir_stats_tests {
    use super::*;

    /// ready 快照：`s` 对目录是子树和，`k` 0/1/2 原样映射到 `IndexChild.state`。
    #[test]
    fn parses_ready_snapshot_with_subtree_sizes() {
        let js = r#"{"state":"ready","complete":true,"items":{
            "a.txt":{"s":10,"k":0,"d":0},"sub":{"s":900,"k":0,"d":1}}}"#;
        let s = parse_index_dir_stats(js);
        assert_eq!(s.missing_state, 2);
        assert_eq!(s.children.len(), 2);
        assert_eq!(s.children.get("a.txt").copied(), Some(IndexChild { size: 10, state: 0 }));
        assert_eq!(s.children.get("sub").copied(), Some(IndexChild { size: 900, state: 0 }));
    }

    /// 「表里没有这个名字」的状态必须由插件 state 推导：
    /// 扫描中 = 1（画扫光），其余 = 2（只剩轨道）。idle 尤其不能当成扫描中，
    /// 否则没建过索引的机器上整页文件会永远在扫光。
    #[test]
    fn unknown_names_are_busy_only_while_scanning() {
        let scanning = parse_index_dir_stats(
            r#"{"state":"scanning","complete":false,"items":{"a.txt":{"s":3,"k":1,"d":0}}}"#);
        assert_eq!(scanning.missing_state, 1);
        assert_eq!(scanning.children.get("a.txt").map(|c| c.state), Some(1));

        let ready = parse_index_dir_stats(r#"{"state":"ready","complete":true,"items":{}}"#);
        assert_eq!(ready.missing_state, 2);

        let idle = parse_index_dir_stats(r#"{"state":"idle","complete":false,"items":{}}"#);
        assert_eq!(idle.missing_state, 2);

        let error = parse_index_dir_stats(r#"{"state":"error","complete":false,"items":{}}"#);
        assert_eq!(error.missing_state, 2);
    }

    /// 坏 JSON / 缺字段一律退化成「空表 + 未收录」，绝不 panic，也绝不把
    /// 未知字段当成「已完整索引」（那会画出假的实心霓虹条）。
    #[test]
    fn malformed_json_degrades_to_an_empty_absent_snapshot() {
        for bad in ["", "not json", "{}", r#"{"items":[]}"#, r#"{"state":"ready"}"#] {
            let s = parse_index_dir_stats(bad);
            assert!(s.children.is_empty(), "bad input must not invent children: {bad}");
            assert_eq!(s.missing_state, 2);
        }
    }

    /// `k` 超出 0..2 时夹到 2（未收录），不会被当成已索引。
    #[test]
    fn out_of_range_state_clamps_to_absent() {
        let s = parse_index_dir_stats(r#"{"state":"ready","complete":true,
            "items":{"a":{"s":1,"k":9,"d":0}}}"#);
        assert_eq!(s.children.get("a").map(|c| c.state), Some(2));
    }

    /// 状态串只做子串查找，不反序列化整份 JSON。
    #[test]
    fn index_state_is_read_without_a_full_parse() {
        assert_eq!(index_status_state(r#"{"state":"scanning","entries":1}"#), "scanning");
        assert_eq!(index_status_state(r#"{"state":"ready","entries":1}"#), "ready");
        assert_eq!(index_status_state(r#"{"entries":1}"#), "");
        assert_eq!(index_status_state(""), "");
    }

    /// 新 ABI 的顶层 `truncated`：`items` 被截断只是「少画几行」，**不是错误**。
    /// 解析器必须忽略未知 / 新增的顶层字段，照常交出状态和已有的子项，
    /// 这条目录的缓存也照常用；`truncated` 本身要**显式**读出来（缺省 false），
    /// 供状态栏的「只覆盖前 N 项」提示使用。
    #[test]
    fn truncated_flag_is_read_without_degrading_the_snapshot() {
        let full = parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"items":{"a.txt":{"s":10,"k":0,"d":0}}}"#);
        let cut = parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"truncated":true,
                "items":{"a.txt":{"s":10,"k":0,"d":0}}}"#);
        assert_eq!(cut.missing_state, full.missing_state);
        assert_eq!(cut.children.len(), 1);
        assert_eq!(cut.children.get("a.txt").copied(),
                   Some(IndexChild { size: 10, state: 0 }));
        // 截断标记被显式读到；缺字段 / 类型不对一律当 false（不能猜）。
        assert!(!full.truncated, "没有 truncated 字段时必须当 false");
        assert!(cut.truncated, "truncated:true 必须被读到");
        assert!(!parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"truncated":"yes","items":{}}"#).truncated,
            "非布尔的 truncated 不能当真");
        // 截断不能把「扫描中」变成「已完整」，也不能反过来。
        let cut_scanning = parse_index_dir_stats(
            r#"{"state":"scanning","complete":false,"truncated":true,"items":{}}"#);
        assert_eq!(cut_scanning.missing_state, 1);
        assert!(cut_scanning.truncated);
        // 全是未知字段的响应也一样（未来插件加字段不该让整列退化）。
        let unknown = parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"v":2,"note":"x","items":{}}"#);
        assert_eq!(unknown.missing_state, 2);
        assert!(unknown.children.is_empty());
        assert!(!unknown.truncated);
    }

    /// 缓存预算：只按目录数封顶不够（一个 20,000 条的大目录能吃掉几 MB），
    /// 必须再按估算字节淘汰。
    #[test]
    fn cache_is_bounded_by_bytes_not_only_by_directory_count() {
        fn snapshot(items: usize, used: u64) -> IndexDirStats {
            let mut m: HashMap<String, IndexChild> = HashMap::new();
            for i in 0..items {
                m.insert(format!("item-file-{i:06}.txt"), IndexChild { size: 1, state: 0 });
            }
            IndexDirStats {
                used,
                missing_state: 2,
                children: std::sync::Arc::new(m),
                ..Default::default()
            }
        }
        // 一个 20,000 条的目录：单条 ≈ (20+64)×1.5 = 126 B → ≈ 2.5 MB。
        let big = snapshot(20_000, 1);
        assert!(index_dir_stats_cost(Path::new("C:/big"), &big) > 2 * 1024 * 1024,
                "20,000 条的目录必须记成 MB 级，否则预算形同虚设");
        let mut cache: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        for i in 0..8u64 {
            cache.insert(PathBuf::from(format!("C:/big{i}")), snapshot(20_000, i + 1));
            trim_index_dir_cache(&mut cache);
            assert!(index_dir_cache_bytes(&cache) <= INDEX_DIR_CACHE_BYTES,
                    "第 {i} 次写入后仍超预算：{}", index_dir_cache_bytes(&cache));
        }
        // 最久未用的先走，最近写入的必须还在。
        assert!(cache.contains_key(Path::new("C:/big7")));
        assert!(!cache.contains_key(Path::new("C:/big0")));
        assert!(cache.len() < 8);

        // 预算装得下**两个**满额大目录：分屏两栏都逛大目录时不能互相挤掉。
        let mut two: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        two.insert(PathBuf::from("C:/b0"), snapshot(20_000, 1));
        two.insert(PathBuf::from("C:/b1"), snapshot(20_000, 2));
        trim_index_dir_cache(&mut two);
        assert_eq!(two.len(), 2, "两个满额目录必须同时留下（分屏场景）");

        // 目录数上限仍然生效。
        let mut many: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        for i in 0..20u64 {
            many.insert(PathBuf::from(format!("C:/small{i}")), snapshot(2, i + 1));
            trim_index_dir_cache(&mut many);
        }
        assert_eq!(many.len(), INDEX_DIR_CACHE_MAX);
        assert!(many.contains_key(Path::new("C:/small19")));

        // 单个超预算的目录不能把自己挤掉（否则列表一条都没有）。
        let mut one: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        one.insert(PathBuf::from("C:/huge"), snapshot(400_000, 1));
        assert!(index_dir_stats_cost(Path::new("C:/huge"), one.get(Path::new("C:/huge")).unwrap())
                > INDEX_DIR_CACHE_BYTES);
        trim_index_dir_cache(&mut one);
        assert_eq!(one.len(), 1, "最后一项必须留下");
    }

    /// 记账口径必须覆盖 `HashMap<String, IndexChild>` 的真实开销，不能只算
    /// 「名字长度 + 一点固定开销」：`String` 头 24 B、值 16 B、桶控制字节与
    /// 装载因子折算都要算进去，否则大目录会被严重低估（预算形同虚设）。
    #[test]
    fn child_cost_accounts_for_string_header_and_load_factor() {
        let name = "a.txt";
        let per_name = name.len().saturating_add(INDEX_CHILD_OVERHEAD);
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert(name.to_string(), IndexChild { size: 1, state: 0 });
        let stats = IndexDirStats {
            missing_state: 2,
            children: std::sync::Arc::new(m),
            ..Default::default()
        };
        let cost = index_dir_stats_cost(Path::new("C:/x"), &stats);
        let expected_min = per_name * INDEX_LOAD_NUM / INDEX_LOAD_DEN;
        assert!(cost >= expected_min,
                "单条子项的记账 {cost} 必须 ≥ 装载因子折算后的 {expected_min}");
        // 名字每多 10 B，记账至少多 10 B（不能因为除整而吞掉增长）。
        let mut m2: HashMap<String, IndexChild> = HashMap::new();
        m2.insert(format!("{name}0123456789"), IndexChild { size: 1, state: 0 });
        let stats2 = IndexDirStats {
            missing_state: 2,
            children: std::sync::Arc::new(m2),
            ..Default::default()
        };
        assert!(index_dir_stats_cost(Path::new("C:/x"), &stats2) >= cost + 10);
    }

    /// 分屏用错表（major）：两个标签、两个目录，各栏必须拿到自己那张表。
    ///
    /// 旧实现在 `Draw` 里只放一张「当前活动标签」的表，于是另一栏的行会拿自己
    /// 目录的名字去查对面目录的表 —— 名字撞上就画错位的霓虹条，撞不上就把有
    /// 索引的文件画成「未收录」。
    #[test]
    fn split_view_tabs_get_their_own_directory_tables() {
        fn snap(name: &str, size: u64) -> IndexDirStats {
            let mut m: HashMap<String, IndexChild> = HashMap::new();
            m.insert(name.to_string(), IndexChild { size, state: 0 });
            IndexDirStats {
                missing_state: 2,
                children: std::sync::Arc::new(m),
                ..Default::default()
            }
        }
        let left = Path::new("C:/left");
        let right = Path::new("C:/right");
        let mut cache: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        cache.insert(left.to_path_buf(), snap("报告.docx", 250));
        cache.insert(right.to_path_buf(), snap("音乐.mp3", 900));
        let by_tab = index_pane_stats([(7u64, left), (9u64, right)], &cache);
        assert_eq!(by_tab.len(), 2);
        // 左栏只认自己的表：有「报告.docx」、没有「音乐.mp3」。
        assert_eq!(by_tab[&7].children.get("报告.docx").map(|c| c.size), Some(250));
        assert!(by_tab[&7].children.get("音乐.mp3").is_none(),
                "左栏拿到了右栏目录的表 = 分屏用错表");
        // 右栏反过来。
        assert_eq!(by_tab[&9].children.get("音乐.mp3").map(|c| c.size), Some(900));
        assert!(by_tab[&9].children.get("报告.docx").is_none());

        // 目录欠着表（被淘汰 / 还没取过）：空表 + 未收录，且**共用**同一份空表。
        let by_tab = index_pane_stats(
            [(7u64, left), (9u64, right), (11u64, Path::new("C:/gone"))], &cache);
        assert!(by_tab[&11].children.is_empty());
        assert_eq!(by_tab[&11].missing_state, 2);
        assert!(std::sync::Arc::ptr_eq(&by_tab[&11].children, &empty_index_children()),
                "缺数据的栏位必须共用同一份空表（逐帧零分配）");
        assert_eq!(by_tab[&7].children.len(), 1, "左栏不受第三个标签影响");
    }

    /// 缓存淘汰后必须能补取回来，而且**补取频率有上界**：
    /// 同一目录 400 ms 内最多一次，一次调用只放一个目录出闸。
    #[test]
    fn evicted_directories_are_refetched_at_most_once_per_400ms() {
        let a = PathBuf::from("C:/a");
        let b = PathBuf::from("C:/b");
        let t0 = Instant::now();
        let mut last: HashMap<PathBuf, Instant> = HashMap::new();

        // 第一次：立刻允许（a 被选中），b 被「每帧最多一个」挡住。
        assert_eq!(pick_index_dir_retry(&[a.clone(), b.clone()], &mut last, t0), Some(a.clone()));
        assert_eq!(last.len(), 1, "一次调用只能放一个目录出闸");

        // 同一帧再问一次：a 被 400 ms 窗口挡住，于是轮到 b —— 但一帧只调一次。
        let t1 = t0 + Duration::from_millis(16);
        assert_eq!(pick_index_dir_retry(&[a.clone(), b.clone()], &mut last, t1), Some(b.clone()));

        // 400 ms 内再来：两个都在窗口里，不发起任何 FFI。
        let t2 = t0 + Duration::from_millis(399);
        assert_eq!(pick_index_dir_retry(&[a.clone(), b.clone()], &mut last, t2), None);
        assert_eq!(last.len(), 2);

        // 过了窗口：老记录被清掉，允许补取。
        let t3 = t0 + Duration::from_millis(400);
        assert_eq!(pick_index_dir_retry(&[a.clone()], &mut last, t3), Some(a.clone()));
        // b 的时间戳（t0+16）到 t3 只过了 384 ms，还在窗口里。
        assert_eq!(pick_index_dir_retry(&[b.clone()], &mut last, t3), None);
        let t4 = t0 + Duration::from_millis(416);
        assert_eq!(pick_index_dir_retry(&[b.clone()], &mut last, t4), Some(b.clone()));
        let t5 = t4 + Duration::from_millis(100);
        assert_eq!(pick_index_dir_retry(&[b.clone()], &mut last, t5), None);

        // 空候选：什么都不做，也不会 panic。
        assert_eq!(pick_index_dir_retry(&[], &mut last, t5), None);
    }
}

/// 索引页两个「一次性操作」的状态机：清空判定 + 范围追加去重。
///
/// 真机缺陷（点「清空索引」/「添加文件夹」各自把主窗口冻死）的修法都是
/// 「UI 只发起、工作线程完成、每帧非阻塞轮询」，因此这里覆盖的是轮询侧
/// 真正做判断的两个纯函数。
#[cfg(test)]
mod index_ops_tests {
    use super::*;

    /// 清空判定只看「能解析 + entries==0 + 没有扫描在跑」。
    #[test]
    fn clear_verdict_requires_an_empty_and_idle_index() {
        assert!(index_clear_verdict(Some(
            r#"{"state":"idle","entries":0,"running":false,"dirty":true}"#)));
        // 还留着条目：没清干净。
        assert!(!index_clear_verdict(Some(
            r#"{"state":"ready","entries":120000,"running":false}"#)));
        // 扫描又开始跑了：现在的 0 条只是中间态。
        assert!(!index_clear_verdict(Some(
            r#"{"state":"scanning","entries":0,"running":true}"#)));
        // 组件缺失 / JSON 坏了：一律按「没生效」处理，不要给假成功提示。
        assert!(!index_clear_verdict(None));
        assert!(!index_clear_verdict(Some("")));
        assert!(!index_clear_verdict(Some("not json")));
        assert!(!index_clear_verdict(Some(r#"{"state":"idle"}"#)),
                "缺 entries 不能当成空索引");
        // 插件报 busy（本帧拿不到锁）：它根本没回答「有没有条目」，
        // 不能因为 entries 恰好是 0 就报成功。
        assert!(!index_clear_verdict(Some(
            r#"{"state":"busy","entries":0,"running":false}"#)),
            "busy 不是「已清空」");
    }

    /// `state:"busy"` 的帧不覆盖上一帧状态（清空 / 收尾期间不闪烁）。
    #[test]
    fn busy_status_frame_keeps_the_previous_one() {
        let mut status = r#"{"state":"scanning","entries":1200,"running":true}"#.to_owned();
        // busy：一个字都不改，返回值 false（调用方据此不重置计时、不清缓存）。
        assert!(!merge_index_status(&mut status, r#"{"state":"busy","entries":0}"#));
        assert!(status.contains("\"state\":\"scanning\""), "busy 把扫描态抹掉了: {status}");
        assert!(status.contains("\"entries\":1200"), "busy 把条目数抹成 0 了: {status}");
        assert!(index_is_busy(r#"{"state":"busy"}"#));
        assert!(!index_is_busy(r#"{"state":"ready"}"#));
        assert!(!index_is_busy(""), "空串不是 busy");
        // 真有信息才覆盖。
        assert!(merge_index_status(&mut status, r#"{"state":"ready","entries":0}"#));
        assert!(status.contains("\"state\":\"ready\""));
    }

    /// 目录统计 busy：有真数据就完全不动；没数据才给「索引中」占位，
    /// **绝不能**给出「未收录」。
    #[test]
    fn busy_dir_stats_never_turns_a_row_into_unindexed() {
        // 从没取到过：给占位，missing_state = 1（扫光），不是 2（未收录）。
        let ph = busy_placeholder(None).expect("没数据必须给占位");
        assert_eq!(ph.missing_state, 1, "busy 不能画成「未收录」");
        assert!(ph.busy && ph.children.is_empty());

        // 已有真数据：保持原样（返回 None 表示「什么都别写」）。
        let real = IndexDirStats {
            missing_state: 2,
            children: std::sync::Arc::new(HashMap::from([(
                "a.txt".to_owned(), IndexChild { size: 7, state: 0 })] )),
            ..Default::default()
        };
        assert!(busy_placeholder(Some(&real)).is_none(),
                "busy 覆盖了已经取到的真数据 → 霓虹条会闪一下再长回来");

        // 上一次就是占位（连续几帧都忙）：仍然给占位，保持「索引中」。
        let prev = IndexDirStats { missing_state: 1, busy: true, ..Default::default() };
        assert!(busy_placeholder(Some(&prev)).is_some());

        // 解析层再兜一道：busy 的 JSON 解析出来也是「索引中」+ 未 truncated。
        let s = parse_index_dir_stats(
            r#"{"state":"busy","complete":false,"truncated":false,"items":{}}"#);
        assert_eq!(s.missing_state, 1, "busy JSON 被解析成未收录了");
        assert!(!s.truncated);
        assert!(s.children.is_empty());
        // 正常 ready / scanning 的推导不受影响。
        assert_eq!(parse_index_dir_stats(
            r#"{"state":"scanning","complete":false,"items":{}}"#).missing_state, 1);
        assert_eq!(parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"items":{}}"#).missing_state, 2);
        assert_eq!(parse_index_dir_stats(
            r#"{"state":"idle","complete":false,"items":{}}"#).missing_state, 2);
    }

    /// `entries` 解析：坏输入按 0，但不 panic。
    #[test]
    fn entries_parse_is_total() {
        assert_eq!(index_entries(r#"{"entries":42}"#), 42);
        assert_eq!(index_entries(r#"{"entries":0}"#), 0);
        assert_eq!(index_entries("{}"), 0);
        assert_eq!(index_entries(""), 0);
        assert_eq!(index_entries("[1,2,3]"), 0);
        assert_eq!(index_entries(r#"{"entries":"7"}"#), 0, "类型不对不猜");
    }

    /// 选择器结果只应用一次：追加成功后同一条路径再来一次就是 None。
    #[test]
    fn pushing_the_same_root_twice_is_a_no_op() {
        let first = push_root_unique("", r"D:\资料").expect("第一次必须加入");
        assert_eq!(first, r"D:\资料");
        assert_eq!(push_root_unique(&first, r"D:\资料"), None, "重复不再追加");
        // 大小写不同的同一条路径也算重复（Windows 路径不区分大小写）。
        assert_eq!(push_root_unique(&first, r"d:\资料"), None);
        // 空白 / 空串一律忽略。
        assert_eq!(push_root_unique(&first, "   "), None);
        assert_eq!(push_root_unique("", ""), None);
        // 另一条真的新路径才追加，并保留原有顺序。
        let second = push_root_unique(&first, r"E:\素材").expect("新路径应加入");
        assert_eq!(second, r"D:\资料;E:\素材");
    }

    /// 已有 `roots` 里的空项（连续 `;;`）在追加时被规范化掉，不会污染设置。
    #[test]
    fn root_join_normalizes_empty_entries() {
        let next = push_root_unique(r";D:\a;;", r"D:\b").expect("应追加");
        assert_eq!(next, r"D:\a;D:\b");
    }
}

/// 「打开方式浏览 / 自定义背景」两处非阻塞选择器的状态机。
///
/// 这两处以前都是 UI 线程同步 `pick_sync`（`while … sleep(40ms)`，最长 600 s），
/// 真机表现为：主窗口「(未响应)」、被它拉起来的选择器也拿不到焦点、两个窗口
/// 一起僵死、只能强杀。修法是把索引页那套 `pick_async` / `PickJob` 复用过来，
/// 所以这里盯的是最容易复发的几条：
///   1. 进行中重复点击被忽略（不叠加、不重建请求）；
///   2. 两个请求各自独立、互不串；
///   3. 结果只落地一次；
///   4. 取消 / 超时 / 选到不可用的文件都有对应结论与文案；
///   5. 源码层面的护栏：这两个分支里不能再出现同步 `pick_sync`。
#[cfg(test)]
mod ui_pick_tests {
    use super::*;

    /// ① 进行中重复点击被忽略。
    #[test]
    fn second_click_while_waiting_is_ignored() {
        let mut shelf = PickShelf::default();
        assert!(shelf.accepting(PickSlot::OpenWith));
        assert!(shelf.install(PickSlot::OpenWith,
                              crate::filepicker::PickJob::test_pending()));
        assert!(!shelf.accepting(PickSlot::OpenWith), "等待中必须拒绝第二次点击");
        // 第二份会话不能被装上：否则两路结果互相顶掉，前一个句柄被静默丢弃。
        assert!(!shelf.install(PickSlot::OpenWith,
                               crate::filepicker::PickJob::test_ready(Some(vec![]))),
                "占用中不允许覆盖已有会话");
        assert!(shelf.slot(PickSlot::OpenWith).is_some(), "原会话必须还在");
        // 结束后（`take`）立刻恢复可接受。
        assert!(shelf.take(PickSlot::OpenWith).is_some());
        assert!(shelf.accepting(PickSlot::OpenWith));
    }

    /// ② 两路互不串：一路在等不影响另一路，结果各回各家、提示各写各的。
    #[test]
    fn the_two_picks_are_independent() {
        let mut shelf = PickShelf::default();
        assert!(shelf.install(PickSlot::OpenWith,
                              crate::filepicker::PickJob::test_pending()));
        assert!(shelf.accepting(PickSlot::Background), "另一路不受影响");
        let png = PathBuf::from(r"C:\pics\a.png");
        assert!(shelf.install(PickSlot::Background,
                              crate::filepicker::PickJob::test_ready(Some(vec![png.clone()]))));
        let mut bg = shelf.take(PickSlot::Background).expect("背景结果应存在");
        assert_eq!(pick_step(bg.job.try_take(), Duration::ZERO),
                   PickStep::Got(Some(vec![png])));
        assert!(shelf.slot(PickSlot::OpenWith).is_some(), "打开方式仍在等待");
        assert!(shelf.slot(PickSlot::Background).is_none());
        shelf.note(PickSlot::Background, "背景已更新", true);
        assert!(shelf.notice(PickSlot::OpenWith).is_none(), "提示不能串到另一路");
        assert!(shelf.notice(PickSlot::Background).is_some());
    }

    /// ③ 结果只落地一次：槽位取出即清空，句柄本身也只吐一次结果。
    #[test]
    fn result_is_applied_only_once() {
        let mut shelf = PickShelf::default();
        assert!(shelf.install(PickSlot::Background, crate::filepicker::PickJob::test_ready(
            Some(vec![PathBuf::from(r"C:\a.png")]))));
        let mut w = shelf.take(PickSlot::Background).expect("第一次必须取到");
        assert!(shelf.take(PickSlot::Background).is_none(), "槽位取出即清空");
        assert!(w.job.try_take().is_some(), "结果应可取出一次");
        assert!(w.job.try_take().is_none(), "同一份结果不会出第二遍");
        assert!(w.job.finished());
    }

    /// ④ 轮询判定：等待中 / 已有结果 / UI 侧兜底超时。
    #[test]
    fn poll_step_covers_pending_result_and_timeout() {
        assert_eq!(pick_step(None, Duration::ZERO), PickStep::Pending);
        assert_eq!(pick_step(None, UI_PICK_TIMEOUT - Duration::from_millis(1)),
                   PickStep::Pending);
        assert_eq!(pick_step(None, UI_PICK_TIMEOUT), PickStep::Timeout,
                   "到点必须放弃等待，不能让界面永久停在「等待选择…」");
        assert_eq!(pick_step(Some(None), Duration::ZERO), PickStep::Got(None),
                   "取消 / 起不来 / 工作线程没了都归纳为「没有路径」");
        assert_eq!(pick_step(Some(Some(vec![PathBuf::from("x")])), Duration::ZERO),
                   PickStep::Got(Some(vec![PathBuf::from("x")])));
    }

    /// ⑤ 打开方式：只认第一个路径，显示名取文件主名（与原同步实现一致）。
    #[test]
    fn openwith_choice_takes_the_first_path_and_stems_the_name() {
        let (exe, name) = openwith_pick_choice(Some(vec![
            PathBuf::from(r"C:\Tools\My Viewer.exe"),
            PathBuf::from(r"C:\Tools\other.exe")])).expect("第一个必须被采用");
        assert_eq!(exe, PathBuf::from(r"C:\Tools\My Viewer.exe"));
        assert_eq!(name, "My Viewer");
        assert!(openwith_pick_choice(None).is_none(), "取消不产生候选");
        assert!(openwith_pick_choice(Some(vec![])).is_none(), "空结果不产生候选");
    }

    /// ⑥ 背景：只接受「存在且是普通文件」的路径。
    #[test]
    fn background_outcome_requires_an_existing_file() {
        let (p, text, ok) = background_pick_outcome(None);
        assert!(p.is_none() && !ok, "取消不能改动背景");
        assert!(text.contains("已取消"));
        assert!(background_pick_outcome(Some(vec![])).0.is_none());

        let dir = std::env::temp_dir()
            .join(format!("zf-bg-pick-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let img = dir.join("bg.png");
        std::fs::write(&img, b"png").expect("写测试文件");
        let (p, _, ok) = background_pick_outcome(Some(vec![img.clone()]));
        assert_eq!(p.as_deref(), Some(img.as_path()), "真实文件必须落地");
        assert!(ok);

        // 已被移走的路径 / 目录都不能当背景，否则配置里留下死路径、下次启动直接空。
        let (p, text, ok) = background_pick_outcome(Some(vec![dir.join("gone.png")]));
        assert!(p.is_none() && !ok);
        assert!(text.contains("不存在"));
        let (p, _, ok) = background_pick_outcome(Some(vec![dir.clone()]));
        assert!(p.is_none() && !ok, "目录不能当背景");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 取 `Action::<name> => { … }` 这一分支的源码文本（到下一个分支为止）。
    fn action_branch(src: &str, name: &str) -> String {
        let start = src.find(&format!("Action::{name} =>")).expect("分支必须存在");
        let rest = &src[start + 1..];
        let end = rest.find("\n            Action::").unwrap_or(rest.len());
        rest[..end].to_owned()
    }

    /// ⑦ 源码护栏：这两个分支里不能再出现同步 `pick_sync`，必须走非阻塞入口；
    /// 轮询也必须真的挂在每帧的 `update` 上（否则结果永远取不回来）。
    #[test]
    fn the_two_action_branches_no_longer_block_on_the_picker() {
        for (name, src) in [
            ("OpenWithBrowse", include_str!("app_reducer_02.rs")),
            ("PickBackground", include_str!("app_reducer_03.rs")),
        ] {
            let body = action_branch(src, name);
            assert!(!body.contains("filepicker::pick_sync"),
                    "Action::{name} 不能再同步等选择器（会冻死 UI 线程）");
            assert!(body.contains("start_ui_pick"),
                    "Action::{name} 必须走非阻塞的 start_ui_pick");
        }
        let eframe = include_str!("app_eframe_01.rs");
        assert!(eframe.contains("self.poll_ui_picks(ctx);"),
                "poll_ui_picks 必须每帧被调用");
        let picker = include_str!("app_impl_02.rs");
        assert!(picker.contains("crate::filepicker::pick_async(None, exts, title, false)"),
                "发起请求必须用非阻塞的 pick_async");
    }
}

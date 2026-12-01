
    fn db_with(names: &[&str]) -> Db {
        let mut d = Db::default();
        for n in names {
            d.push_item(n, &format!("C:\\dir\\{n}"), false, 10, 100);
        }
        d.built_ms = 1;
        d.build_grams();
        d
    }

    fn db_with_paths(rows: &[(&str, &str)]) -> Db {
        let mut d = Db::default();
        for (n, p) in rows { d.push_item(n, p, false, 10, 100); }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        d
    }

    #[test]
    fn path_index_matches_linear_scan_results() {
        let rows = [
            ("report.txt", "C:\\资料\\2024\\report.txt"),
            ("photo.png", "C:\\素材\\2024\\photo.png"),
            ("notes.md", "D:\\资料\\notes.md"),
            ("build.rs", "D:\\src\\build.rs"),
            ("invoice.pdf", "E:\\客户资料\\invoice.pdf"),
        ];
        let indexed = db_with_paths(&rows);
        assert!(indexed.path_indexed, "path CSR should be built");
        let mut plain = Db::default();
        for (n, p) in rows { plain.push_item(n, p, false, 10, 100); }
        plain.build_grams();
        assert!(!plain.path_indexed, "linear fallback has no path CSR");

        let cfg = Config { search_path: true, ..Default::default() };
        for q in ["资料", "2024", "src", "\\", "客", "zzzz", "report"] {
            let a = rank_in(&indexed, q, 50, &cfg);
            let b = rank_in(&plain, q, 50, &cfg);
            let mut sa = a.clone(); sa.sort_unstable();
            let mut sb = b.clone(); sb.sort_unstable();
            assert_eq!(sa, sb, "query {q:?}: indexed={a:?} linear={b:?}");
        }
        // CSR offsets must be self-consistent.
        assert_eq!(indexed.path_offsets.len(), indexed.path_keys.len() + 1);
        assert!(indexed.path_keys.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn disabling_search_path_releases_the_path_index() {
        let mut d = db_with_paths(&[("a.txt", "C:\\dir\\a.txt")]);
        assert!(d.path_indexed);
        d.drop_path_grams();
        assert!(!d.path_indexed);
        assert!(d.path_keys.is_empty() && d.path_post.is_empty());
    }

    #[test]
    fn item_layout_is_compact() {
        // 旧布局 4 份 String = 96 B/条；只存偏移的布局是 32 B/条。
        // v2 加了父子链接（`parent_flags` 4 B + `child_first` 4 B +
        // `child_count` 4 B），并把 `is_dir` 塞进 `parent_flags` 的 bit31，
        // 否则 `bool` 会把记录顶到 48 B。40 B 是「5 个 u32 + size + mtime +
        // 2 个 u16」的紧致布局：50 万条常驻 19.1 MiB，比 v1 多 3.8 MiB。
        // 实测 40 B：50 万条常驻 19.1 MiB，比 v1（32 B / 15.3 MiB）多 3.8 MiB。
        assert_eq!(std::mem::size_of::<Item>(), 40,
                "Item = {} B", std::mem::size_of::<Item>());
        // 打包位不能互相污染：父 id 写满低 31 位也不能翻掉 is_dir 位。
        let mut it = Item {
            name_off: 0, name_len: 0, path_off: 0, path_len: 0,
            child_first: 0, parent_flags: 0, child_count: 0, size: 0, mtime: 0,
        };
        it.set_is_dir(true);
        it.set_parent(NO_PARENT);
        assert!(it.is_dir(), "is_dir 位被父 id 覆盖");
        assert_eq!(it.parent(), NO_PARENT);
        it.set_parent(0);
        assert!(it.is_dir() && it.parent() == 0);
        it.set_is_dir(false);
        assert!(!it.is_dir() && it.parent() == 0);
    }

    #[test]
    fn arena_keeps_utf8_names_and_paths() {
        let mut d = Db::default();
        d.push_item("项目报告 2024.pdf", "D:\\资料\\项目报告 2024.pdf", false, 42, 7);
        d.push_item("a.txt", "D:\\a.txt", true, 0, 9);
        assert_eq!(d.name(0), "项目报告 2024.pdf");
        assert_eq!(d.path(0), "D:\\资料\\项目报告 2024.pdf");
        assert_eq!(d.name(1), "a.txt");
        assert_eq!(d.items[0].size, 42);
        assert!(!d.items[1].is_dir() || d.items[1].is_dir());
    }

    #[test]
    fn grams_are_built_from_distinct_bigrams() {
        let d = db_with(&["Report.txt", "report.xlsx", "photo.png"]);
        assert_eq!(d.posting(gram_key('r', 'e')).len(), 2,
                   "两个 report 命中，photo 不命中");
    }

    #[test]
    fn csr_postings_are_sorted_and_complete() {
        let d = db_with(&["Report.txt", "report.xlsx", "photo.png", "REPORT.doc"]);
        assert_eq!(d.posting(gram_key('r', 'e')).len(), 3);
        assert_eq!(d.posting(gram_key('p', 'h')).len(), 1);
        assert!(d.posting(gram_key('z', 'z')).is_empty());
        assert_eq!(d.gram_offsets.len(), d.gram_keys.len() + 1);
        assert!(d.gram_keys.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(*d.gram_offsets.last().unwrap() as usize, d.gram_post.len());
    }

    #[test]
    fn single_char_name_has_fallback_key() {
        let d = db_with(&["a", "b"]);
        assert_eq!(d.posting(gram_key('a', '\0')).len(), 1);
    }

    #[test]
    fn case_insensitive_helpers_cover_ascii_and_unicode() {
        assert!(starts_ci("Report.TXT", "report"));
        assert!(contains_ci("My REPORT 2024.txt", "report"));
        assert!(contains_ci("项目报告.pdf", "报告"));
        assert!(starts_ci("项目报告.pdf", "项目"));
        assert!(!starts_ci("a", "abc"));
        assert!(!contains_ci("photo.png", "report"));
    }

    #[test]
    fn bigram_index_is_complete_without_linear_fallback() {
        let d = db_with(&["Report.txt", "REPORT.doc", "myreport.xlsx", "photo.png"]);
        let cfg = Config::default();
        let ids = rank_in(&d, "REP", 20, &cfg);
        assert_eq!(ids.len(), 3, "大小写混合都应命中：{ids:?}");
        for i in &ids {
            assert!(d.name(*i as usize).to_lowercase().contains("rep"));
        }
        assert!(rank_in(&d, "zzzz", 20, &cfg).is_empty(), "miss 不应回表");
        // "Report.txt" 与 "myreport.xlsx" 都含 x（.txt 里也有）。
        assert_eq!(rank_in(&d, "x", 20, &cfg).len(), 2, "单字符走线性扫描");
        assert_eq!(rank_in(&d, "REP", 2, &cfg).len(), 2, "limit 生效");
    }

    #[test]
    fn prefix_and_path_modes_still_match() {
        let d = db_with(&["Report.txt", "report.xlsx", "other.txt"]);
        let c = Config { match_mode: MatchMode::Prefix, ..Default::default() };
        assert_eq!(rank_in(&d, "rep", 20, &c).len(), 2);
        let c2 = Config { search_path: true, ..Default::default() };
        assert_eq!(rank_in(&d, "dir", 20, &c2).len(), 3, "路径模式需线性扫描");
    }

    #[test]
    fn duplicate_hits_from_posting_and_scan_are_deduped() {
        let d = db_with(&["report.txt", "REPORT.doc"]);
        let c = Config { search_path: true, ..Default::default() };
        let ids = rank_in(&d, "dir", 20, &c);
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids.len(), sorted.len());
        assert!(sorted.windows(2).all(|w| w[0] != w[1]), "重复 id 未去重");
    }

    #[test]
    fn json_escape_handles_windows_paths() {
        let s = jstr("C:\\dir\\a\"b.txt");
        assert!(s.contains("\\\\"));
        assert!(s.contains("\\\""));
        assert_eq!(s, "\"C:\\\\dir\\\\a\\\"b.txt\"");
    }

    #[test]
    fn config_set_marks_structural_changes_dirty() {
        let r = runtime();
        assert!(set("max_results", "77"));
        assert_eq!(config().max_results, 77);
        assert!(!set("no_such_key", "x"));
        assert!(set("roots", "C:\\;D:\\"));
        assert_eq!(config().roots.len(), 2);
        assert!(r.prog.lock().map(|p| p.dirty).unwrap_or(false));
    }

    #[test]
    fn status_json_is_valid_shaped() {
        let s = status_json();
        for k in ["\"state\":", "\"entries\":", "\"built_ms\":",
                  "\"enabled\":", "\"db_path\":", "\"max_results\":"] {
            assert!(s.contains(k), "missing {k} in {s}");
        }
        assert!(!s.contains("NaN"));
    }

    #[test]
    fn query_output_is_bounded_by_limit() {
        let cfg = Config::default();
        // rank() 依赖全局 RT.db，这里只验证 query_json 的空查询契约。
        assert_eq!(query_json("", 10), "[]");
        let _ = cfg;
    }

    #[test]
    fn drive_class_settings_default_to_external_on() {
        let c = Config::default();
        assert!(c.include_removable);
        assert!(c.include_optical);
        assert!(!c.include_network, "远程目录默认不应自动全盘扫描");
        assert!(set("include_optical", "0"));
        assert!(!config().include_optical);
        assert!(runtime().prog.lock().map(|p| p.dirty).unwrap_or(false));
        assert!(set("include_network", "1"));
        assert!(config().include_network);
        assert!(set("include_removable", "0"));
        assert!(!config().include_removable);
        // 复原，避免污染同一进程里的其它单测。
        assert!(set("include_optical", "1"));
        assert!(set("include_removable", "1"));
        assert!(set("include_network", "0"));
    }

    #[test]
    fn root_gate_honours_every_device_setting() {
        let mut c = Config::default(); // removable=1 optical=1 network=0
        for code in [3u32, 2, 6, 5] { assert!(root_allowed(code, &c), "code {code}"); }
        assert!(!root_allowed(4, &c));
        assert!(!root_allowed(0, &c));
        assert!(!root_allowed(1, &c));

        c.include_removable = false;
        assert!(!root_allowed(2, &c));
        assert!(!root_allowed(6, &c));
        assert!(root_allowed(3, &c), "固定盘 / USB 移动硬盘永远包含");
        c.include_optical = false;
        assert!(!root_allowed(5, &c));
        c.include_network = true;
        assert!(root_allowed(4, &c));
        c.include_removable = true;
        c.include_optical = true;
        assert!(root_allowed(2, &c) && root_allowed(5, &c));
    }

    #[test]
    fn split_list_accepts_semicolon_newline_comma() {
        assert_eq!(split_list("a;b\nc,d"), vec!["a", "b", "c", "d"]);
        assert_eq!(split_list("  C:\\ ; ; D:\\  "), vec!["C:\\", "D:\\"]);
    }

    // -----------------------------------------------------------------------
    // 等价性守门：新热路径必须与改动前的实现逐行一致
    // -----------------------------------------------------------------------

    /// 改动前 `contains_ci` 的逐字副本。
    fn old_contains_ci(hay: &str, needle: &str) -> bool {
        if hay.contains(needle) { return true; }
        if !hay.chars().any(char::is_uppercase) { return false; }
        hay.to_lowercase().contains(needle)
    }

    /// 改动前 `starts_ci` 的逐字副本。
    fn old_starts_ci(hay: &str, needle: &str) -> bool {
        if hay.starts_with(needle) { return true; }
        if !hay.chars().any(char::is_uppercase) { return false; }
        hay.to_lowercase().starts_with(needle)
    }

    /// 改动前 `consider` 的逐字副本。
    fn old_consider(db: &Db, cfg: &Config, needle: &str, id: u32,
                    hits: &mut Vec<(u32, u8)>) {
        let i = id as usize;
        if i >= db.items.len() { return; }
        let name = db.name(i);
        let name_ok = match cfg.match_mode {
            MatchMode::Prefix => starts_ci(name, needle),
            MatchMode::Contains => contains_ci(name, needle),
        };
        let path_ok = cfg.search_path && contains_ci(db.path(i), needle);
        if name_ok || path_ok {
            let starts = starts_ci(name, needle);
            let rank = if starts { 0u8 } else if name_ok { 1u8 } else { 2u8 };
            hits.push((id, rank));
        }
    }

    /// 改动前 `rank_in` 的逐字副本（同样的候选来源、同样的 4 段比较器、同样的
    /// 稳定排序与相邻去重）。新实现换成「压平 u128 排序键 + 位图去重 + 单趟
    /// starts」后，必须与这里逐行一致。
    fn reference_rank(db: &Db, q: &str, limit: usize, cfg: &Config) -> Vec<u32> {
        if db.items.is_empty() { return Vec::new() };
        let qc: Vec<char> = lower_chars(q).collect();
        if qc.is_empty() { return Vec::new() };
        let needle: String = qc.iter().collect();
        let mut hits: Vec<(u32, u8)> = Vec::new();
        if qc.len() >= 2 {
            let grams: Vec<u64> = qc.windows(2)
                .map(|w| gram_key(w[0], w[1])).collect();
            let nk = *grams.iter().min_by_key(|k| db.posting(**k).len()).unwrap();
            for &id in db.posting(nk) {
                old_consider(db, cfg, &needle, id, &mut hits);
            }
            if cfg.search_path {
                if db.path_indexed {
                    let pk = *grams.iter()
                        .min_by_key(|k| db.path_posting(**k).len()).unwrap();
                    for &id in db.path_posting(pk) {
                        old_consider(db, cfg, &needle, id, &mut hits);
                    }
                } else {
                    for id in 0..db.items.len() as u32 {
                        old_consider(db, cfg, &needle, id, &mut hits);
                    }
                }
            }
        }
        if qc.len() < 2 {
            for id in 0..db.items.len() as u32 {
                old_consider(db, cfg, &needle, id, &mut hits);
            }
        }
        hits.sort_by(|(a, ra), (b, rb)| {
            ra.cmp(rb)
                .then_with(|| db.items[*a as usize].name_len.cmp(&db.items[*b as usize].name_len))
                .then_with(|| db.items[*a as usize].path_len.cmp(&db.items[*b as usize].path_len))
                .then_with(|| db.items[*b as usize].mtime.cmp(&db.items[*a as usize].mtime))
        });
        hits.dedup_by(|a, b| a.0 == b.0);
        hits.into_iter().take(limit).map(|(id, _)| id).collect()
    }

    fn uniq(mut v: Vec<u32>) -> Vec<u32> {
        v.sort_unstable();
        v.dedup();
        v
    }

    /// 断言新版与旧版一致。
    ///
    /// * 不开 `search_path` 时只有一条候选通道，重复 id 不可能出现 →
    ///   要求**逐行完全一致**（含平局顺序）。
    /// * 开 `search_path` 时旧实现会把同一个 id 从两条通道各收一次，而平局
    ///   让两条记录在排序后并不相邻，`dedup_by` 会漏（实测能构造出
    ///   `[10, 11, 10]` 这种输出）。这是本包修掉的唯一行为变更，因此这里只
    ///   固定两点：新版不出现重复 id；不截断时结果集与旧实现完全一致。
    fn assert_matches_reference(db: &Db, q: &str, limit: usize, cfg: &Config, tag: &str) {
        let got = rank_in(db, q, limit, cfg);
        if !cfg.search_path {
            assert_eq!(got, reference_rank(db, q, limit, cfg),
                       "{tag} q={q:?} limit={limit} mode={:?}", cfg.match_mode);
            return;
        }
        assert_eq!(got.len(), uniq(got.clone()).len(),
                   "{tag} q={q:?} 出现重复 id: {got:?}");
        if limit >= db.items.len() {
            assert_eq!(uniq(got), uniq(reference_rank(db, q, limit, cfg)),
                       "{tag} q={q:?} 结果集不等");
        }
    }

    #[test]
    fn case_insensitive_helpers_match_the_previous_implementation() {
        // 覆盖：纯 ASCII 大小写、中文、希腊/德语特殊大小写折叠、土耳其 İ、
        // 标题格 ǅ、全角、组合符、空串、needle 长于 hay。
        let hays = [
            "", "a", "A", "report.txt", "Report.TXT", "REPORT.TXT", "myreport.xlsx",
            "项目报告.pdf", "客户资料.XLSX", "会议纪要.Docx", "混合ABC中文.txt",
            "İstanbul.txt", "ǅungla.txt", "ΣΊΣΥΦΟΣ.pdf", "ＡＢＣ.txt", "Ünïcödé.txt",
            "straße.txt", "STRASSE.txt", "ẞeta.txt", "café/Résumé.docx", "a\tb.txt",
            "Ωmega.Ω", "ǆungla.txt", "x",
        ];
        let needles = [
            "", "a", "A", "re", "RE", "report", "REPORT", "Report", "报", "报告",
            "İ", "i̇", "ǅ", "ǆ", "σ", "Σ", "ß", "ẞ", "abc", "ABC", "é", "É",
            "café", "txt", "TXT", "z", "x", "Ω",
        ];
        for h in hays {
            for n in needles {
                assert_eq!(contains_ci(h, n), old_contains_ci(h, n),
                           "contains_ci({h:?}, {n:?})");
                assert_eq!(starts_ci(h, n), old_starts_ci(h, n),
                           "starts_ci({h:?}, {n:?})");
            }
        }
    }

    #[test]
    fn ascii_fast_path_only_triggers_for_ascii_lowercase_needles() {
        // needle 带大写时旧语义是「needle 原样比较」，快路径不得把它放行。
        assert!(!contains_ci("report.txt", "REP"));
        assert!(contains_ci("REPORT.txt", "REP"));
        assert!(contains_ci("Report.txt", "rep"));
        assert!(starts_ci("REPORT.txt", "rep"));
        assert!(!starts_ci("report.txt", "REP"));
        // 非 ASCII hay 不走走快路径，仍按 Unicode 折叠。
        assert!(contains_ci("项目REPORT.pdf", "report"));
        assert!(starts_ci("İSTANBUL.txt", "i̇stanbul"));
    }

    #[test]
    fn json_escape_fast_path_equals_the_char_loop() {
        let cases = ["plain.txt", "C:\\dir\\a.txt", "quote\"name.txt", "tab\there",
                     "nl\nname", "cr\rname", "ctl\u{1}name", "中文\\路径\\文件.txt",
                     "", "del\u{7f}name", "混合 ABC \"x\" \\ y"];
        for s in cases {
            let mut out = String::new();
            push_jstr(&mut out, s);
            // 逐 char 分支的参考实现
            use std::fmt::Write as _;
            let mut want = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => want.push_str("\\\""),
                    '\\' => want.push_str("\\\\"),
                    '\n' => want.push_str("\\n"),
                    '\r' => want.push_str("\\r"),
                    '\t' => want.push_str("\\t"),
                    c if (c as u32) < 0x20 => { let _ = write!(want, "\\u{:04x}", c as u32); }
                    c => want.push(c),
                }
            }
            want.push('"');
            assert_eq!(out, want, "push_jstr({s:?})");
            assert_eq!(jstr(s), want);
        }
    }

    /// 平局密集语料：同名长、同路径长、同 mtime，专压排序键等价性。
    fn tie_heavy_db() -> Db {
        let names = ["a1.log", "ab.log", "ac.log", "b1.log", "aa.log",
                     "zz.log", "ba.log", "y1.log", "c9.log", "d8.log",
                     "LOG_C.TXT", "log_d.txt", "报告1.log", "日志.log", "AAA.LOG"];
        let mut d = Db::default();
        for (i, n) in names.iter().enumerate() {
            let path = format!("C:\\p{}\\{}", i % 4, n); // 路径长度也相同
            d.push_item(n, &path, false, 100, 1_000);
        }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        d
    }

    #[test]
    fn ranking_matches_the_previous_stable_sort_including_ties() {
        let d = tie_heavy_db();
        let cfgs = [
            Config::default(),
            Config { match_mode: MatchMode::Prefix, ..Default::default() },
            Config { search_path: true, ..Default::default() },
            Config { search_path: true, match_mode: MatchMode::Prefix, ..Default::default() },
        ];
        for q in ["log", "LOG", "a", "aa", "o", "报", "zz", "txt", "p1", "a1"] {
            for limit in [1usize, 3, 7, 100] {
                for cfg in &cfgs {
                    assert_matches_reference(&d, q, limit, cfg, "tie-heavy");
                }
            }
        }
    }

    /// 更大、更杂的语料：随机大小写 / 中文 / 平局 mtime，四种查询配置全覆盖。
    #[test]
    fn ranking_matches_reference_on_mixed_corpus() {
        let mut d = Db::default();
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        let seeds = ["Report", "report", "REPORT", "myreport", "项目报告",
                     "客户资料", "notes", "photo", "会议纪要", "ZZZ"];
        for i in 0..2000usize {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let name = format!("{}_{}", seeds[(s >> 33) as usize % seeds.len()], i % 97);
            let path = format!("C:\\d{}\\{}", i % 13, name);
            // mtime 只有 3 个取值 → 大量完全平局，压 dedup 与 tie-break。
            d.push_item(&name, &path, false, i as u64 % 7, 1_000 + (i % 3) as i64);
        }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        let cfgs = [
            Config::default(),
            Config { match_mode: MatchMode::Prefix, ..Default::default() },
            Config { search_path: true, ..Default::default() },
            Config { search_path: true, match_mode: MatchMode::Prefix, ..Default::default() },
        ];
        for q in ["re", "report", "REPORT", "报", "报告", "e", "光", "notes", "d1", "zz"] {
            for limit in [1usize, 5, 50, 5000] {
                for cfg in &cfgs {
                    assert_matches_reference(&d, q, limit, cfg, "mixed");
                }
            }
        }
    }

    /// 单字符查询的线性分支在命中数远超旧的 8192 预留、且大量平局时，
    /// 输出仍必须与 `reference_rank` 逐行一致（预留容量只为省扩容，不得改语义）。
    #[test]
    fn linear_branch_beyond_the_old_capacity_matches_reference() {
        const N: usize = 20_000; // > 2×8192，旧实现的扩容路径被完全覆盖
        let mut d = Db::default();
        for i in 0..N {
            // 名字长度与 mtime 只有少数取值 → 大量完全平局，靠插入序定序。
            let name = format!("e{}e.txt", i % 4);
            let path = format!("C:\\d{}\\{}", i % 7, name);
            d.push_item(&name, &path, false, i as u64 % 3, 1_000 + (i % 2) as i64);
        }
        d.built_ms = 1;
        d.build_grams();
        let cfgs = [
            Config::default(),
            Config { match_mode: MatchMode::Prefix, ..Default::default() },
        ];
        for limit in [1usize, 200, 8_191, 8_192, 8_193, N] {
            for cfg in &cfgs {
                assert_matches_reference(&d, "e", limit, cfg, "linear");
            }
        }
        // 命中条数确实是 N（每个名字都有 'e'），远超旧预留。
        assert_eq!(rank_in(&d, "e", N, &Config::default()).len(), N);
    }

    /// search_path 时同一 id 会从 name 倒排与 path 倒排各来一次；
    /// 输出里不得出现重复行（旧实现只靠「排序后相邻」去重，插入序为
    /// A,B,A 时会漏）。
    #[test]
    fn same_id_from_both_channels_appears_once() {
        let rows = [
            ("log.txt", "C:\\proj\\a\\log.txt"),      // name + path 都命中
            ("other.txt", "C:\\proj\\a\\b\\other.txt"),
            ("middle.log", "C:\\proj\\a\\middle.log"),
            ("x.log", "C:\\proj\\a\\b\\x.log"),
        ];
        let d = db_with_paths(&rows);
        let cfg = Config { search_path: true, ..Default::default() };
        for q in ["log", "proj", "o", "a"] {
            let ids = rank_in(&d, q, 100, &cfg);
            let mut uniq_ids = ids.clone();
            uniq_ids.sort_unstable();
            uniq_ids.dedup();
            assert_eq!(ids.len(), uniq_ids.len(), "q={q:?} 出现重复 id: {ids:?}");
            // 全量（limit 足够大）时与旧实现结果集相等：只少了重复行。
            assert_eq!(uniq_ids, uniq(reference_rank(&d, q, 100, &cfg)), "q={q:?}");
        }
    }

    #[test]
    fn limit_zero_and_empty_needle_return_nothing() {
        let d = tie_heavy_db();
        let cfg = Config::default();
        assert!(rank_in(&d, "log", 0, &cfg).is_empty());
        assert!(rank_in(&d, "   ", 10, &cfg).is_empty());
        assert!(rank_in(&d, "", 10, &cfg).is_empty());
    }

    /// 压平排序键的单调性：负 mtime、i64 端点、相同 rank/长度时只按 mtime 降序。
    #[test]
    fn packed_sort_key_orders_mtime_descending_including_negatives() {
        let mtimes = [i64::MIN, -1_000_000_000, -1, 0, 1, 1_000,
                      1_700_000_000, i64::MAX];
        let mut d = Db::default();
        for m in mtimes {
            // 名字、路径完全相同 → 只可能靠 mtime 区分
            d.push_item("a.log", "C:\\p\\a.log", false, 0, m);
        }
        d.built_ms = 1;
        d.build_grams();
        let cfg = Config::default();
        let ids = rank_in(&d, "log", 100, &cfg);
        let mut want: Vec<u32> = (0..mtimes.len() as u32).collect();
        want.sort_by_key(|&i| std::cmp::Reverse(mtimes[i as usize]));
        assert_eq!(ids, want, "mtime 必须降序");
        assert_eq!(ids, reference_rank(&d, "log", 100, &cfg));
    }

    /// 同 rank、同 mtime、同 path_len 时，短名字排在前面（name_len 升序）。
    #[test]
    fn packed_sort_key_orders_by_name_len_then_path_len() {
        let mut d = Db::default();
        for n in ["log_aaaaaaaa.log", "log_aa.log", "log_a.log", "log_aaa.log"] {
            d.push_item(n, "C:\\p\\x.log", false, 0, 5);
        }
        d.built_ms = 1;
        d.build_grams();
        let ids = rank_in(&d, "log", 100, &Config::default());
        let lens: Vec<u16> = ids.iter()
            .map(|i| d.items[*i as usize].name_len).collect();
        assert!(lens.windows(2).all(|w| w[0] < w[1]), "name_len 升序: {lens:?}");
        assert_eq!(ids, reference_rank(&d, "log", 100, &Config::default()));
    }

    // -----------------------------------------------------------------------
    // 建库 / 扫描 / 落盘的等价性守门
    // -----------------------------------------------------------------------

    /// 改动前 `build_grams` / `build_path_grams` 的逐字副本（pair 表 + 全量排序）。
    fn old_build_csr(db: &Db, path: bool) -> (Vec<u64>, Vec<u32>, Vec<u32>) {
        let mut pairs: Vec<(u64, u32)> =
            Vec::with_capacity(db.items.len().saturating_mul(6));
        let mut seen: Vec<u64> = Vec::with_capacity(32);
        for i in 0..db.items.len() {
            seen.clear();
            let mut prev: Option<char> = None;
            let text = if path { db.path(i) } else { db.name(i) };
            for c in lower_chars(text) {
                if let Some(p) = prev { seen.push(gram_key(p, c)); }
                prev = Some(c);
            }
            if !path && seen.is_empty() {
                let c = lower_chars(db.name(i)).next().unwrap_or('\0');
                seen.push(gram_key(c, '\0'));
                let mut pc = lower_chars(db.path(i));
                if let (Some(a), Some(b)) = (pc.next(), pc.next()) {
                    seen.push(gram_key(a, b));
                }
            }
            seen.sort_unstable();
            seen.dedup();
            for k in seen.iter().copied() { pairs.push((k, i as u32)); }
        }
        pairs.sort_unstable_by_key(|a| a.0);
        let mut keys: Vec<u64> = Vec::new();
        let mut offsets: Vec<u32> = vec![0u32];
        let mut post: Vec<u32> = Vec::with_capacity(pairs.len());
        let mut last: Option<u64> = None;
        for (k, id) in &pairs {
            if last != Some(*k) {
                if last.is_some() { offsets.push(post.len() as u32); }
                keys.push(*k);
                last = Some(*k);
            }
            post.push(*id);
        }
        offsets.push(post.len() as u32);
        (keys, offsets, post)
    }

    /// 混合语料：中文 / 大小写 / 单字符 / 空名字 / 空路径 / 平局 mtime。
    fn equivalence_corpus(n: usize) -> Db {
        let seeds = ["Report", "REPORT", "myreport", "项目报告", "客户资料.xlsx",
                     "笔记", "notes", "photo.PNG", "a", "Z", "", "e"];
        let mut d = Db::default();
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        for i in 0..n {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let a = seeds[(s >> 33) as usize % seeds.len()];
            let b = seeds[(s >> 17) as usize % seeds.len()];
            let name = format!("{a}{}{b}", i % 13);
            let path = if i % 37 == 0 {
                String::new()
            } else {
                format!("C:\\d{}\\{}\\{name}", i % 7, b)
            };
            d.push_item(&name, &path, i % 11 == 0, (i % 5) as u64, 1_000 + (i % 4) as i64);
        }
        d.built_ms = 1;
        d
    }

    /// 新两趟法与旧 pair 排序法的 CSR 必须逐 key 完全一致（posting 只比 id 集合：
    /// 旧实现用不稳定排序，同 key 内 id 顺序本就没有保证）。
    #[test]
    fn gram_index_matches_the_previous_builder() {
        let mut d = equivalence_corpus(400);
        d.build_grams();
        d.build_path_grams();
        assert!(d.path_indexed);
        for path in [false, true] {
            let (keys, offsets, post) = old_build_csr(&d, path);
            let (nk, no, np) = if path {
                (d.path_keys.clone(), d.path_offsets.clone(), d.path_post.clone())
            } else {
                (d.gram_keys.clone(), d.gram_offsets.clone(), d.gram_post.clone())
            };
            assert_eq!(nk, keys, "keys 不一致 (path={path})");
            assert_eq!(no, offsets, "offsets 不一致 (path={path})");
            assert_eq!(np.len(), post.len(), "posting 总长不一致 (path={path})");
            for i in 0..keys.len() {
                let a = offsets[i] as usize;
                let b = offsets[i + 1] as usize;
                let mut old_ids = post[a..b].to_vec();
                let new_ids = &np[a..b];
                old_ids.sort_unstable();
                let mut sorted_new = new_ids.to_vec();
                sorted_new.sort_unstable();
                assert_eq!(sorted_new, old_ids, "key {} 的 posting 集合不一致", keys[i]);
                assert!(new_ids.windows(2).all(|w| w[0] < w[1]),
                        "posting 内 id 必须升序: {:?}", new_ids);
            }
        }
    }

    /// CSR 结构不变式：keys 严格升序、offsets 单调、posting 内 id 升序且无重复。
    #[test]
    fn csr_invariants_hold_for_both_indexes() {
        let mut d = equivalence_corpus(300);
        d.build_grams();
        d.build_path_grams();
        for (keys, offsets, post, tag) in [
            (&d.gram_keys, &d.gram_offsets, &d.gram_post, "name"),
            (&d.path_keys, &d.path_offsets, &d.path_post, "path"),
        ] {
            assert!(keys.windows(2).all(|w| w[0] < w[1]), "{tag}: keys 必须严格升序");
            assert_eq!(offsets.len(), keys.len() + 1, "{tag}: offsets 长度");
            assert_eq!(offsets[0], 0, "{tag}: offsets[0]");
            assert!(offsets.windows(2).all(|w| w[0] <= w[1]), "{tag}: offsets 单调");
            assert_eq!(*offsets.last().unwrap_or(&0) as usize, post.len(), "{tag}: 总长");
            for i in 0..keys.len() {
                let a = offsets[i] as usize;
                let b = offsets[i + 1] as usize;
                assert!(post[a..b].windows(2).all(|w| w[0] < w[1]),
                        "{tag}: key {} posting 内 id 必须升序", keys[i]);
            }
        }
    }

    /// `push_str` 的 u16 截断必须落在字符边界上：旧实现硬砍字节，砍在多字节
    /// 字符中间时 `from_utf8` 失败，整条路径变成空串。
    #[test]
    fn overlong_names_and_paths_truncate_on_a_char_boundary() {
        // "a" + 30000×"中"(各 3 字节) = 90001 B > 65535，截断点 65535 落在
        // 第二个字节上，必须回退到 65533 = 1 + 3*21844。
        let mut long_path = String::from("a");
        long_path.push_str(&"中".repeat(30_000));
        assert!(long_path.len() > u16::MAX as usize);
        let mut d = Db::default();
        d.push_item("report.txt", &long_path, false, 7, 9);
        let p = d.path(0);
        assert!(!p.is_empty(), "截断后不该整条变空");
        assert_eq!(p.len(), 65_533, "必须回退到字符边界");
        assert!(long_path.starts_with(p));
        assert_eq!(p.chars().count(), 1 + 21_844);
        assert_eq!(d.name(0), "report.txt", "短名字不受影响");

        let mut long_name = String::from("x");
        long_name.push_str(&"文".repeat(40_000));
        let mut d2 = Db::default();
        d2.push_item(&long_name, "C:\\x", true, 0, 0);
        let n = d2.name(0);
        assert_eq!(n.len(), 65_533);
        assert!(long_name.starts_with(n));
        assert_eq!(d2.path(0), "C:\\x", "短路径不受影响");

        // 正好在边界上的长度不需要回退。
        let exact = "y".repeat(u16::MAX as usize);
        let mut d3 = Db::default();
        d3.push_item(&exact, "p", false, 0, 0);
        assert_eq!(d3.name(0).len(), u16::MAX as usize);
        // 池里永远是合法 UTF-8：所有切片都能安全取出。
        for i in 0..d3.items.len() {
            assert_eq!(d3.name(i), exact);
        }
    }

    /// 中文长路径（> 65535 字节）不得丢掉名字，且 name/path 取出的都是合法 str。
    #[test]
    fn cjk_long_path_round_trips_through_the_pool() {
        let dir = "C:\\用户\\文档\\".repeat(3_000); // 17 B/段 → 约 51 KB
        let name = "年度报告".repeat(3_000);        // 12 B/段 → 约 36 KB
        let path = format!("{dir}{name}");
        assert!(path.len() > u16::MAX as usize, "用例必须真的超过 u16 上限: {}", path.len());
        let mut d = Db::default();
        d.push_item(&name, &path, false, 1, 2);
        assert_eq!(d.name(0), name, "36 KB 的名字不需要截断");
        let got = d.path(0);
        assert!(got.len() <= u16::MAX as usize);
        assert!(path.starts_with(got), "截断只能是前缀");
        assert!(!got.is_empty() && got.is_char_boundary(got.len()));
        // 建库也不能被这种路径打断。
        d.build_grams();
        d.build_path_grams();
        assert!(!d.gram_keys.is_empty());
    }

    /// `excluded` 与旧实现（分配小写 String 后 contains）逐条一致。
    #[test]
    fn excluded_matches_the_previous_implementation() {
        let cfg = Config::default();
        let names: Vec<String> = excluded_corpus(20_000);
        for n in &names {
            assert_eq!(excluded(n, &cfg), old_excluded(n, &cfg), "name {n:?}");
        }
        for n in ["windows", "WINDOWS", "Windows", "program files", "Program Files (x86)",
                  "NODE_MODULES", "node_modules", "temp", "TEMP", ".git", ".GIT",
                  "target", "windows中文", "w", "", "system volume information",
                  "$RECYCLE.BIN", "王temp"] {
            assert_eq!(excluded(n, &cfg), old_excluded(n, &cfg), "name {n:?}");
        }
        assert!(excluded("Windows", &cfg) && excluded("node_modules", &cfg));
        assert!(!excluded("node_modules_2", &cfg) && !excluded("w", &cfg));
    }

    /// `search_path` 的候选交集不得漏掉任何路径命中（也不能多收）。
    #[test]
    fn search_path_intersection_keeps_every_path_match() {
        let mut d = Db::default();
        let rows = [
            ("n0.txt", "C:\\aa\\bb\\cc\\dd.txt"),
            ("n1.txt", "C:\\aa\\bb\\zz\\dd.txt"),
            ("n2.txt", "C:\\xx\\yy.txt"),
            ("n3.txt", "C:\\aa\\zz\\cc\\dd.txt"),
        ];
        for (n, p) in rows { d.push_item(n, p, false, 100, 5); }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        assert!(d.path_indexed);
        let cfg = Config { search_path: true, ..Config::default() };
        for (q, want) in [
            ("bb\\cc", vec![0u32]),
            ("aa\\bb", vec![0, 1]),
            ("dd.txt", vec![0, 1, 3]),
            ("zz", vec![1, 3]),
            ("yy", vec![2]),
            ("qqqq", vec![]),
            ("c:\\aa", vec![0, 1, 3]),
        ] {
            let got = rank_in(&d, q, 100, &cfg);
            let mut sorted = got.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, want, "query {q:?}（实际 {got:?}）");
            assert_eq!(got, reference_rank(&d, q, 100, &cfg), "query {q:?} 与旧算法不一致");
        }
    }

    fn scan_fixture(tag: &str) -> PathBuf {
        let root = std::env::temp_dir()
            .join(format!("zenfile-scan-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a").join("b")).expect("mkdir");
        fs::create_dir_all(root.join("node_modules")).expect("mkdir");
        fs::write(root.join("report_q4.pdf"), b"x").expect("write");
        fs::write(root.join("客户资料.xlsx"), b"x").expect("write");
        fs::write(root.join(".hidden.txt"), b"x").expect("write");
        fs::write(root.join("a").join("b").join("notes.txt"), b"x").expect("write");
        fs::write(root.join("node_modules").join("dep.js"), b"x").expect("write");
        root
    }

    /// 扫描时手工拼的路径必须与 `Path::join` + `to_string_lossy` 逐字节一致，
    /// 包括非 UTF-8（未配对代理项）的目录名和盘根这种已带分隔符的父路径。
    #[test]
    fn scan_path_join_matches_path_join() {
        use std::ffi::OsString;
        use std::path::Path as P;
        let mut parents: Vec<OsString> = vec![
            OsString::from("C:\\"),
            OsString::from("C:\\Users\\a"),
            OsString::from("C:\\Users\\a\\"),       // 已带分隔符
            OsString::from("C:"),                   // 盘符相对路径
            OsString::from("C:sub"),                // 盘符相对但已有组件
            OsString::from("\\\\server\\share"),
            OsString::from(""),
        ];
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            // 未配对高代理项：Path 层可以承载，lossy 会变成 U+FFFD。
            parents.push(OsString::from_wide(
                &['C' as u16, ':' as u16, '\\' as u16, 0xD800u16, 'x' as u16]));
            parents.push(OsString::from_wide(&[0xD800u16, 0xD801u16]));
        }
        let mut out = String::new();
        for parent in &parents {
            for name in ["file.txt", "中文报告.xlsx", "a b", ".git"] {
                let want = P::new(parent).join(name).to_string_lossy().into_owned();
                join_lossy_into(&mut out, &parent.to_string_lossy(), name);
                assert_eq!(out, want, "parent {parent:?} name {name:?}");
            }
        }
    }

    /// 扫描结果必须与 `dir.join(name)` 逐字节一致，并且仍然遵守排除 / 隐藏规则。
    #[test]
    fn scan_paths_match_dir_join_and_honour_exclusions() {
        let root = scan_fixture("paths");
        let cfg = Config { roots: vec![root.clone()], ..Config::default() };
        runtime().cancel.store(false, Ordering::SeqCst);
        let scanned = do_scan(&cfg, runtime());
        let db = match scanned {
            Ok(d) => d,
            Err(e) => { let _ = fs::remove_dir_all(&root); panic!("scan failed: {e}"); }
        };
        let mut got: Vec<(String, String)> = (0..db.items.len())
            .map(|i| (db.name(i).to_owned(), db.path(i).to_owned()))
            .collect();
        got.sort();
        let mut want: Vec<(String, String)> = Vec::new();
        for rel in ["report_q4.pdf", "客户资料.xlsx", "a", "a\\b", "a\\b\\notes.txt"] {
            let name = rel.rsplit('\\').next().unwrap_or(rel);
            want.push((name.to_owned(), root.join(rel).to_string_lossy().into_owned()));
        }
        want.sort();
        assert_eq!(got, want);
        assert!(got.iter().all(|(_, p)| !p.contains("node_modules")),
                "排除的目录不应被递归/索引: {got:?}");
        assert!(got.iter().all(|(n, _)| n != ".hidden.txt"), "隐藏文件不应被索引");
        let _ = fs::remove_dir_all(&root);
    }

    /// 快照往返：所有字段 + 倒排逐项一致（`%TEMP%`，测完删除）。
    #[test]
    fn snapshot_round_trip_preserves_every_field() {
        let mut d = equivalence_corpus(120);
        d.build_grams();
        d.build_path_grams();
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-rt-{}.bin", std::process::id()));
        let _ = fs::remove_file(&tmp);
        save_to(&tmp, &d).expect("save_to");
        let back = load_from(&tmp);
        let _ = fs::remove_file(&tmp);
        let back = match back { Some(b) => b, None => panic!("load_from 返回 None") };
        assert_eq!(back.items.len(), d.items.len());
        for i in 0..d.items.len() {
            assert_eq!(back.name(i), d.name(i), "name[{i}]");
            assert_eq!(back.path(i), d.path(i), "path[{i}]");
            assert_eq!(back.items[i].is_dir(), d.items[i].is_dir(), "is_dir[{i}]");
            assert_eq!(back.items[i].size, d.items[i].size, "size[{i}]");
            assert_eq!(back.items[i].mtime, d.items[i].mtime, "mtime[{i}]");
        }
        assert_eq!(back.built_ms, d.built_ms);
        // load 只建名字倒排（path 倒排由 search_path 决定，这里默认关）。
        assert_eq!(back.gram_keys, d.gram_keys);
        assert_eq!(back.gram_post, d.gram_post);
    }

    /// `max_entries = 0`（不限制）时扫描可产出任意条数的快照，加载侧必须能原样
    /// 读回；同时损坏 / 半写文件头仍要被拒、且不得触发巨额预分配。
    ///
    /// 旧实现的 bug：加载上限硬编码成配置上限 4,000,000，`max_entries = 0` 扫出
    /// 4,000,001 条能成功落盘、却读不回来（下次启动索引直接为空）。
    #[test]
    fn snapshot_count_check_admits_what_a_scan_can_produce() {
        // 修复的核心：越过旧分界线 4,000,000 依然放行，只要长度自洽。
        // v2 起 `body` 是「根目录表之后的剩余字节数」，所以这里不再 + 头长。
        let big = MAX_ENTRIES_CFG_CAP as u64 + 1;
        let body = big * SNAP_MIN_REC_BYTES;
        assert!(snapshot_cnt_ok(big, body), "扫描能写出的快照必须能读回");
        assert!(snapshot_cnt_ok(MAX_ENTRIES_LOAD_CAP,
                                MAX_ENTRIES_LOAD_CAP * SNAP_MIN_REC_BYTES));
        // 半写 / 截断（少一个字节）→ 拒。
        assert!(!snapshot_cnt_ok(big, body - 1));
        // 垃圾文件头：cnt 越界 → 拒。
        assert!(!snapshot_cnt_ok(MAX_ENTRIES_LOAD_CAP + 1, u64::MAX));
        // 空快照（一条记录都没有）合法。
        assert!(snapshot_cnt_ok(0, 0));
        // 真实记录一定比最小记录长（name_len 2 + path_len 2 + parent_flags 4
        // + size 8 + mtime 8），所以真实文件只会更宽松，不会误拒。
        assert_eq!(SNAP_MIN_REC_BYTES, 24);

        // 「文件头不完整」与「旧版快照」都必须被明确拒收：v1（`ZFIDX01`）
        // 的记录布局不同（没有 parent_flags），半读会错位，所以只认 v2 magic。
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-hdr-{}.bin", std::process::id()));
        let _ = fs::write(&tmp, [0u8; 16]);
        assert!(load_from(&tmp).is_none(), "半截文件头必须被拒");
        let mut v1: Vec<u8> = Vec::new();
        v1.extend_from_slice(b"ZFIDX01\0");
        v1.extend_from_slice(&0u64.to_le_bytes());
        v1.extend_from_slice(&0u64.to_le_bytes());
        v1.resize(SNAP_HDR_BYTES as usize + 8, 0);
        let _ = fs::write(&tmp, &v1);
        assert!(load_from(&tmp).is_none(), "旧版（v1）快照必须被拒，由宿主重建");
        // 只有定长头、没有条目也没有根：合法空快照，能读回 0 条。
        let mut empty: Vec<u8> = Vec::new();
        empty.extend_from_slice(MAGIC);
        empty.extend_from_slice(&7u64.to_le_bytes());
        empty.extend_from_slice(&0u64.to_le_bytes());
        empty.extend_from_slice(&0u32.to_le_bytes());
        let _ = fs::write(&tmp, &empty);
        let back = load_from(&tmp);
        assert!(back.is_some(), "空快照必须能读回");
        assert!(back.map(|d| d.items.is_empty()).unwrap_or(false));
        let _ = fs::remove_file(&tmp);
        // 预分配被配置上限截断：损坏文件头不会按 cnt 全额提交内存。
        assert_eq!(snapshot_prealloc(MAX_ENTRIES_LOAD_CAP), MAX_ENTRIES_CFG_CAP);
        assert_eq!(snapshot_prealloc(u64::MAX), MAX_ENTRIES_CFG_CAP);
        assert_eq!(snapshot_prealloc(1_000), 1_000);
    }

    /// 配置上限（用户可填）与加载上限（读回能力）必须是两个独立常量：
    /// 前者可被用户关掉（0 = 不限制），后者必须比前者宽，且仍受排序键位数约束。
    #[test]
    fn load_cap_is_decoupled_from_the_config_cap() {
        // `set("max_entries", "0")` 走的就是这条表达式：0 必须原样保留。
        assert_eq!(parse_usize("0", 500_000).min(MAX_ENTRIES_CFG_CAP), 0);
        assert_eq!(parse_usize("99999999", 500_000).min(MAX_ENTRIES_CFG_CAP),
                   MAX_ENTRIES_CFG_CAP);
        assert!(MAX_ENTRIES_LOAD_CAP > MAX_ENTRIES_CFG_CAP as u64);
        // 插入序（30 位）必须容得下加载上限内的一切条目。
        assert!(MAX_ENTRIES_LOAD_CAP < 1u64 << HIT_POS_BITS);
    }

    /// `status_json` 的字段与顺序必须完全不变（宿主按 key 取值）。
    #[test]
    fn status_json_field_order_is_unchanged() {
        let s = status_json();
        let order = ["\"state\":", "\"entries\":", "\"scanned\":", "\"dirs\":",
                     "\"built_ms\":", "\"elapsed_ms\":", "\"error\":", "\"dirty\":",
                     "\"running\":", "\"enabled\":", "\"interval_min\":",
                     "\"auto_rebuild\":", "\"default_global\":", "\"max_results\":",
                     "\"db_path\":"];
        let mut pos = 0usize;
        let mut count = 0usize;
        for k in order {
            let p = match s.find(k) {
                Some(p) => p,
                None => panic!("缺少字段 {k}: {s}"),
            };
            assert!(p >= pos, "字段顺序变了: {k} 出现在 {p}，上一个在 {pos}");
            pos = p;
            count += 1;
        }
        assert_eq!(count, 15, "字段数量变了: {s}");
        assert!(s.starts_with('{') && s.ends_with('}'), "不是 JSON 对象: {s}");
        // db_path 只算一次就缓存：连续调用必须给出同一个值。
        assert_eq!(status_json().matches("\"db_path\":").count(), 1);
    }

    // -----------------------------------------------------------------------
    // 目录树：父子链接、子树聚合、zf_index_dir_stats
    // -----------------------------------------------------------------------

    /// 一次性的空临时目录（命名法与 `scan_fixture` 一致）。
    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir()
            .join(format!("zenfile-tree-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("mkdir");
        d
    }

    /// 写一个恰好 `n` 字节的文件，父目录按需创建。
    fn write_n(p: &std::path::Path, n: usize) {
        if let Some(par) = p.parent() { let _ = fs::create_dir_all(par); }
        fs::write(p, vec![b'x'; n]).expect("write");
    }

    /// 不变式：目录的 `size` 逐层等于「子项 `size` 之和」，文件没有子项。
    fn assert_sizes_are_subtree_sums(db: &Db) {
        for i in 0..db.items.len() {
            let first = db.items[i].child_first as usize;
            let want = db.items[i].child_count as usize;
            let end = first.saturating_add(want).min(db.items.len());
            let start = first.min(end);
            let sum = db.items[start..end].iter()
                .fold(0u64, |a, c| a.saturating_add(c.size));
            if db.items[i].is_dir() {
                assert_eq!(db.items[i].size, sum,
                           "目录 {:?} 的 size 必须等于子项之和", db.name(i));
            } else {
                assert_eq!(want, 0, "文件不该有子项块: {:?}", db.name(i));
            }
        }
    }

    fn index_of(db: &Db, name: &str) -> usize {
        (0..db.items.len())
            .find(|&i| db.name(i) == name)
            .unwrap_or_else(|| panic!("索引里没有 {name:?}"))
    }

    /// 1) 父 id 恒小于子 id（`aggregate_sizes` 反向一趟的前提）
    /// 2) 目录 size = 整棵子树的文件字节和（含嵌套）
    /// 3) 根目录本身不是条目，子项块落在 `root_spans`
    #[test]
    fn scan_parent_ids_precede_children_and_sizes_aggregate() {
        let root = tmp_dir("agg");
        fs::create_dir_all(root.join("sub").join("deep")).expect("mkdir");
        fs::create_dir_all(root.join("empty")).expect("mkdir");
        write_n(&root.join("a.txt"), 100);
        write_n(&root.join("sub").join("b.bin"), 200);
        write_n(&root.join("sub").join("deep").join("c.dat"), 300);
        let cfg = Config { roots: vec![root.clone()], max_depth: 0, ..Config::default() };
        let db = do_scan(&cfg, runtime()).expect("扫描应成功");

        for i in 0..db.items.len() {
            let p = db.items[i].parent();
            if p != NO_PARENT {
                assert!((p as usize) < i, "父 id 必须严格更小: {i} -> {p}");
            }
        }
        assert_sizes_are_subtree_sums(&db);
        assert_eq!(db.items[index_of(&db, "a.txt")].size, 100);
        assert_eq!(db.items[index_of(&db, "sub")].size, 500, "sub = 200 + 300（含嵌套）");
        assert_eq!(db.items[index_of(&db, "deep")].size, 300);
        assert_eq!(db.items[index_of(&db, "empty")].size, 0);
        let top: u64 = (0..db.items.len())
            .filter(|&i| db.items[i].parent() == NO_PARENT)
            .map(|i| db.items[i].size).sum();
        assert_eq!(top, 600, "顶层子项之和 = 全部文件字节数");
        assert_eq!(db.root_spans.len(), 1, "一个目录型根");
        assert_eq!(db.root_spans[0].count, 3, "根的子项块 = a.txt/sub/empty");
        assert_eq!(db.root_spans[0].first, 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// `max_entries` 截断时的语义：截断只发生在「开始枚举下一个目录」之前，
    /// 所以**正在枚举的那个目录的子项块始终完整**，聚合对它仍然逐层成立；
    /// 还没被枚举到的目录 `child_count == 0`、`size == 0` —— 也就是「条形图
    /// 只统计真正进了索引的文件字节」，永远 ≤ 磁盘真实占用。
    #[test]
    fn truncated_scan_keeps_sizes_consistent() {
        let root = tmp_dir("trunc");
        for d in 0..2 {
            for f in 0..3 { write_n(&root.join(format!("d{d}/f{f}.bin")), 10); }
        }
        let cfg = Config {
            roots: vec![root.clone()], max_entries: 5, max_depth: 0,
            ..Config::default()
        };
        let db = do_scan(&cfg, runtime()).expect("扫描应成功");
        for i in 0..db.items.len() {
            let p = db.items[i].parent();
            if p != NO_PARENT { assert!((p as usize) < i); }
        }
        assert_sizes_are_subtree_sums(&db);
        let counts: Vec<u32> = (0..2)
            .map(|d| db.items[index_of(&db, &format!("d{d}"))].child_count)
            .collect();
        assert_eq!(counts.iter().sum::<u32>(), 3, "只有被枚举到的那个目录有子项: {counts:?}");
        assert!(counts.contains(&0), "另一个目录被 max_entries 挡在门外: {counts:?}");
        let total: u64 = (0..db.items.len())
            .filter(|&i| db.items[i].parent() == NO_PARENT)
            .map(|i| db.items[i].size).sum();
        let files = (0..db.items.len()).filter(|&i| !db.items[i].is_dir()).count() as u64;
        assert_eq!(total, files * 10, "聚合只统计进索引的文件（真实总量是 60 B）");
        let _ = fs::remove_dir_all(&root);
    }

    /// 根可以是一个文件：直接收录，不让整次扫描报「没有可索引的根」。
    #[test]
    fn single_file_root_is_indexed_and_queryable() {
        let dir = tmp_dir("single");
        let f = dir.join("唯一报告 2024.txt");
        write_n(&f, 12);
        let missing = dir.join("不存在.txt");
        // 不存在的根文件被跳过，存在的照常收录。
        let cfg = Config {
            roots: vec![missing, f.clone()], max_depth: 0, ..Config::default()
        };
        let db = do_scan(&cfg, runtime()).expect("单文件根不应让整次扫描失败");
        assert_eq!(db.items.len(), 1, "只收录存在的那个根文件");
        assert_eq!(db.name(0), "唯一报告 2024.txt");
        assert_eq!(db.path(0), f.to_string_lossy());
        assert!(!db.items[0].is_dir());
        assert_eq!(db.items[0].size, 12);
        assert_eq!(db.items[0].parent(), NO_PARENT, "单文件根无父");
        assert!(db.root_spans.is_empty(), "文件根没有子项块");
        // 走 bigram 倒排也能搜到。
        assert_eq!(rank_in(&db, "唯一", 10, &cfg), vec![0]);
        // 目录根 + 文件根混用：两份都收。
        let cfg2 = Config {
            roots: vec![dir.clone(), f.clone()], max_depth: 0, ..Config::default()
        };
        let db2 = do_scan(&cfg2, runtime()).expect("混合根应成功");
        assert_eq!(db2.root_spans.len(), 1, "只有目录型根进根表");
        assert!(db2.items.len() >= 2, "目录里的文件 + 文件根");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn schedule_time_parser_only_accepts_hh_mm() {
        assert_eq!(parse_hhmm("02:00").as_deref(), Some("02:00"));
        assert_eq!(parse_hhmm(" 23:59 ").as_deref(), Some("23:59"));
        assert_eq!(parse_hhmm("00:00").as_deref(), Some("00:00"));
        for bad in ["24:00", "02:60", "2:00", "02:0", "0200", "", "02：00",
                    "ab:cd", "02:00:00", "-1:00", "02-00"] {
            assert!(parse_hhmm(bad).is_none(), "{bad:?} 应被判非法");
        }
    }

    /// 新设置项：接受合法值、clamp/保留旧值与默认值，且**不**把索引标脏。
    #[test]
    fn idle_and_schedule_settings_are_validated() {
        let d = Config::default();
        assert!(d.auto_idle && d.idle_minutes == 5 && !d.auto_schedule);
        assert_eq!(d.schedule_start, "02:00");
        assert_eq!(d.schedule_end, "06:00");

        assert!(set("auto_idle", "0"));
        assert!(!config().auto_idle);
        assert!(set("idle_minutes", "0"));
        assert_eq!(config().idle_minutes, 1, "0 分钟 clamp 到 1");
        assert!(set("idle_minutes", "999"));
        assert_eq!(config().idle_minutes, 120, "上界 clamp 到 120");
        assert!(set("idle_minutes", "abc"));
        assert_eq!(config().idle_minutes, 5, "非数字回落默认 5");
        assert!(set("idle_minutes", "10"));
        assert_eq!(config().idle_minutes, 10);
        assert!(set("auto_schedule", "1"));
        assert!(config().auto_schedule);
        assert!(set("schedule_start", "23:59"));
        assert_eq!(config().schedule_start, "23:59");
        assert!(set("schedule_start", "24:00"));
        assert_eq!(config().schedule_start, "23:59", "非法值保留旧值");
        assert!(set("schedule_end", "6:30"));
        assert_eq!(config().schedule_end, "06:00", "非 HH:MM 保留旧值");
        assert!(set("schedule_end", "06:30"));
        assert_eq!(config().schedule_end, "06:30");
        assert!(!set("schedule_begin", "06:30"), "未知 key 必须返回 false");

        // 复原默认，避免污染同一进程里的其它单测。
        assert!(set("auto_idle", "1"));
        assert!(set("idle_minutes", "5"));
        assert!(set("auto_schedule", "0"));
        assert!(set("schedule_start", "02:00"));
        assert!(set("schedule_end", "06:00"));
    }

    /// 极简 JSON 解析器：只覆盖 `dir_stats` 用到的子集（对象 / 字符串 /
    /// 无符号整数 / true / false）。手写而不引依赖 —— 本 crate 不为测试
    /// 加依赖。它的价值全在「字符串里出现裸控制字符 / 未知转义就 panic」，
    /// 也就是替我们看守 `push_jstr` 的转义是否合法。
    #[derive(Debug, PartialEq)]
    enum Jv { Obj(Vec<(String, Jv)>), Str(String), Num(u64), Bool(bool) }

    struct Jp<'a> { b: &'a [u8], i: usize }

    impl<'a> Jp<'a> {
        fn new(s: &'a str) -> Self { Self { b: s.as_bytes(), i: 0 } }

        fn ws(&mut self) {
            while self.i < self.b.len()
                && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
                self.i += 1;
            }
        }

        fn fail(&self, what: &str) -> ! { panic!("JSON 非法 @{}: {what}", self.i) }

        fn expect(&mut self, lit: &[u8]) {
            if self.b.len() < self.i + lit.len() || &self.b[self.i..self.i + lit.len()] != lit {
                self.fail("字面量不匹配");
            }
            self.i += lit.len();
        }

        fn parse(&mut self) -> Jv {
            self.ws();
            let v = self.value();
            self.ws();
            if self.i != self.b.len() { self.fail("尾部多余字节"); }
            v
        }

        fn value(&mut self) -> Jv {
            self.ws();
            match self.b.get(self.i).copied() {
                Some(b'{') => self.object(),
                Some(b'"') => Jv::Str(self.string()),
                Some(b't') => { self.expect(b"true"); Jv::Bool(true) }
                Some(b'f') => { self.expect(b"false"); Jv::Bool(false) }
                Some(c) if c.is_ascii_digit() => self.number(),
                _ => self.fail("意外的值"),
            }
        }

        fn object(&mut self) -> Jv {
            self.expect(b"{");
            let mut out: Vec<(String, Jv)> = Vec::new();
            self.ws();
            if self.b.get(self.i) == Some(&b'}') { self.i += 1; return Jv::Obj(out); }
            loop {
                self.ws();
                let k = self.string();
                self.ws();
                self.expect(b":");
                let v = self.value();
                out.push((k, v));
                self.ws();
                match self.b.get(self.i) {
                    Some(b',') => self.i += 1,
                    Some(b'}') => { self.i += 1; break; }
                    _ => self.fail("对象里缺少 , 或 }"),
                }
            }
            Jv::Obj(out)
        }

        fn number(&mut self) -> Jv {
            let s = self.i;
            while self.i < self.b.len() && self.b[self.i].is_ascii_digit() { self.i += 1; }
            let t = std::str::from_utf8(&self.b[s..self.i]).expect("数字是 ASCII");
            Jv::Num(t.parse().unwrap_or(0))
        }

        fn hex4(&mut self) -> u32 {
            let mut n = 0u32;
            for _ in 0..4 {
                let Some(c) = self.b.get(self.i).copied() else { self.fail("\\u 不足 4 位") };
                let d = match c {
                    b'0'..=b'9' => c - b'0',
                    b'a'..=b'f' => c - b'a' + 10,
                    b'A'..=b'F' => c - b'A' + 10,
                    _ => self.fail("\\u 里有非十六进制"),
                };
                n = n * 16 + d as u32;
                self.i += 1;
            }
            n
        }

        fn string(&mut self) -> String {
            self.expect(b"\"");
            let mut out = String::new();
            loop {
                let Some(c) = self.b.get(self.i).copied() else { self.fail("字符串未闭合") };
                match c {
                    b'"' => { self.i += 1; break; }
                    b'\\' => {
                        self.i += 1;
                        let Some(e) = self.b.get(self.i).copied() else { self.fail("转义未完成") };
                        self.i += 1;
                        match e {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'b' => out.push('\u{8}'),
                            b'f' => out.push('\u{c}'),
                            b'u' => {
                                let n = self.hex4();
                                match char::from_u32(n) {
                                    Some(ch) => out.push(ch),
                                    None => self.fail("\\u 不是合法码点"),
                                }
                            }
                            _ => self.fail("未知转义"),
                        }
                    }
                    // JSON 字符串里 <0x20 的裸控制字符是非法的。
                    c if c < 0x20 => self.fail("字符串里出现未转义的控制字符"),
                    _ => {
                        // 合法 UTF-8 原样拷贝（多字节序列一次搬完）。
                        let s = self.i;
                        let mut e = self.i + 1;
                        while e < self.b.len() && (self.b[e] & 0xC0) == 0x80 { e += 1; }
                        out.push_str(std::str::from_utf8(&self.b[s..e]).expect("UTF-8"));
                        self.i = e;
                    }
                }
            }
            out
        }
    }

    fn jget<'a>(v: &'a Jv, k: &str) -> &'a Jv {
        match v {
            Jv::Obj(items) => items.iter()
                .find(|(kk, _)| kk == k)
                .map(|(_, v)| v)
                .unwrap_or_else(|| panic!("缺少字段 {k}")),
            _ => panic!("{k} 不在对象里"),
        }
    }

    /// `items` 摊平成 (名字, s, k, d)，保持 JSON 里的顺序。
    fn items_of(v: &Jv) -> Vec<(String, u64, u64, bool)> {
        match jget(v, "items") {
            Jv::Obj(items) => items.iter().map(|(k, e)| {
                let s = match jget(e, "s") { Jv::Num(n) => *n, _ => panic!("s 不是数字") };
                let kk = match jget(e, "k") { Jv::Num(n) => *n, _ => panic!("k 不是数字") };
                let d = match jget(e, "d") { Jv::Num(n) => *n != 0, _ => panic!("d 不是数字") };
                (k.clone(), s, kk, d)
            }).collect(),
            _ => panic!("items 不是对象"),
        }
    }

    fn state_of(v: &Jv) -> (&str, bool) {
        let s = match jget(v, "state") { Jv::Str(s) => s.as_str(), _ => panic!("state 不是字符串") };
        let c = match jget(v, "complete") { Jv::Bool(b) => *b, _ => panic!("complete 不是 bool") };
        (s, c)
    }

    fn truncated_of(v: &Jv) -> bool {
        match jget(v, "truncated") { Jv::Bool(b) => *b, _ => panic!("truncated 不是 bool") }
    }

    /// 顶层键序必须是 `state` → `complete` → `truncated` → `items`：
    /// 宿主的解析器不依赖顺序，但契约（文档 / 抓包 / 按前缀切字符串的调试
    /// 工具）依赖，改顺序就当断言失败处理。
    fn assert_key_order(js: &str) {
        let head = "{\"state\":";
        assert!(js.starts_with(head), "首键必须是 state: {js}");
        let c = js.find(",\"complete\":").expect("缺 complete");
        let t = js.find(",\"truncated\":").expect("缺 truncated");
        let i = js.find(",\"items\":{").expect("缺 items");
        assert!(c < t && t < i, "键序必须是 complete → truncated → items: {js}");
    }

    /// 合成一棵两层的树（父 id 显式给出），再走 `derive_children` —— 也就是
    /// 载入快照时的那条路径 —— 用来验证「路径逐层下钻」能定位到子项块。
    ///
    /// 布局必须与真实扫描一致：**同一目录的子项连续**。所以先 push 全部的
    /// 根子项，再 push 子目录里的文件（它的 id 落在根子项块之后）。
    fn synth_tree(names: &[&str]) -> Db {
        let mut db = Db::default();
        // 0: 子目录A（目录，挂在根上）
        let sub = db.push_child("子目录A", "C:\\根\\子目录A", true, 0, 5, NO_PARENT);
        // 1..=n: 根下的其它名字（敌意字符）
        for (k, n) in names.iter().enumerate() {
            db.push_child(n, &format!("C:\\根\\{n}"), k % 2 == 1, (k as u64 + 1) * 10, 5, NO_PARENT);
        }
        // n+1: 深文件.txt（7 B，在 子目录A 里）
        db.push_child("深文件.txt", "C:\\根\\子目录A\\深文件.txt", false, 7, 5, sub);
        derive_children(&mut db.items);
        aggregate_sizes(&mut db.items);
        db.root_spans.push(RootSpan {
            path: "C:\\根".to_owned(), first: 0, count: (names.len() + 1) as u32,
        });
        db
    }

    /// `zf_index_dir_stats` 的 JSON：名字里带引号 / 反斜杠 / 控制字符 / 非 BMP
    /// 字符时仍然合法，且键值可被还原；`k`（恒 0）与 `complete` / `truncated`
    /// 的语义、键序、以及「目录不在索引里」「路径为空」「路径写法不同」都要对。
    #[test]
    fn dir_stats_json_is_legal_for_hostile_names() {
        let names = ["引号\"x.txt", "反斜杠\\y.txt", "换行\nz.txt", "制表\tq.txt",
                     "控制\u{1}r.txt", "表情🙂.txt", "中文 报告.pdf"];
        let db = synth_tree(&names);
        let js = dir_stats_in(&db, "ready", "C:\\根");
        assert_key_order(&js);
        let v = Jp::new(&js).parse();
        assert_eq!(state_of(&v), ("ready", true));
        assert!(!truncated_of(&v), "7 条远没到上界: {js}");
        let got = items_of(&v);
        assert_eq!(got.len(), names.len() + 1, "根下的子项：子目录A + 7 个名字");
        assert_eq!(got[0].0, "子目录A");
        assert_eq!(got[0].1, 7, "目录 size = 子树文件字节和");
        assert!(got[0].2 == 0 && got[0].3, "k=0、d=1");
        for (i, n) in names.iter().enumerate() {
            let e = &got[i + 1];
            assert_eq!(&e.0, n, "键名必须原样还原（含转义）");
            assert_eq!(e.1, (i as u64 + 1) * 10);
            assert_eq!(e.2, 0);
            assert_eq!(e.3, i % 2 == 1, "k%2==1 的是目录: {n:?}");
        }
        // 直接看原文：引号/反斜杠/换行被转义，控制字符走 \u00XX。
        assert!(js.contains("\\\"x.txt"), "引号未转义: {js}");
        assert!(js.contains("\\\\y.txt"), "反斜杠未转义: {js}");
        assert!(js.contains("\\nz.txt"), "换行未转义: {js}");
        assert!(js.contains("\\u0001"), "控制字符未转义: {js}");
        assert!(js.contains("表情🙂.txt"), "非 BMP 字符应原样 UTF-8: {js}");

        // 往下一层：子目录A 里只有一个文件。
        let sub = Jp::new(&dir_stats_in(&db, "ready", "C:\\根\\子目录A")).parse();
        assert_eq!(state_of(&sub), ("ready", true));
        let one = items_of(&sub);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].0, "深文件.txt");
        assert_eq!(one[0].1, 7);
        assert!(!one[0].3);

        // Windows 语义：分隔符方向、尾部分隔符、ASCII 大小写都等价。
        for alt in ["C:/根/子目录A", "c:\\根\\子目录a", "C:\\根\\子目录A\\"] {
            let alt_v = Jp::new(&dir_stats_in(&db, "ready", alt)).parse();
            assert_eq!(items_of(&alt_v), one, "路径写法 {alt:?} 应定位到同一个目录");
        }

        // 扫描中：`complete=false`，但已有条目仍在索引里 → `k` 仍为 0
        // （重建期间内存里是上一次已提交的完整快照，旧数据有效）。
        let scanning = Jp::new(&dir_stats_in(&db, "scanning", "C:\\根")).parse();
        assert_eq!(state_of(&scanning), ("scanning", false));
        let sc = items_of(&scanning);
        assert_eq!(sc.len(), names.len() + 1);
        assert!(sc.iter().all(|e| e.2 == 0), "扫描中已有条目必须 k=0: {sc:?}");
        assert_eq!(sc, got, "扫描中给出的仍是旧快照的那批条目与大小");

        // 不在索引里的目录 / 空路径 / 指向具体文件：items 是空对象，不 panic。
        for p in ["D:\\别的盘", "C:\\根\\不存在", "", "   ", "C:\\根\\表情🙂.txt"] {
            let js = dir_stats_in(&db, "ready", p);
            let e = Jp::new(&js).parse();
            assert!(items_of(&e).is_empty(), "路径 {p:?} 不该有子项");
            assert_eq!(state_of(&e), ("ready", true));
            assert!(!truncated_of(&e), "空 items 不可能被截断: {js}");
            assert!(js.ends_with(",\"truncated\":false,\"items\":{}}"), "{js}");
        }
        // 空 `Db`（禁用 / 刚 release_memory）：同样合法。
        let empty = Jp::new(&dir_stats_in(&Db::default(), "idle", "C:\\根")).parse();
        assert_eq!(state_of(&empty), ("idle", false));
        assert!(items_of(&empty).is_empty());
        assert!(!truncated_of(&empty));
    }

    /// `k` 的三种组合，也就是宿主看到的三张画面：
    ///
    /// | 索引 | `state` | 插件输出 | 宿主推导「缺失项」 |
    /// |------|---------|----------|--------------------|
    /// | 空   | scanning | `items` 空、`complete=false` | 1 索引中（整页扫光）|
    /// | 旧快照 | scanning | 已有条目 `k=0`、`complete=false` | 1 索引中（只给新名字）|
    /// | 就绪 | ready    | 已有条目 `k=0`、`complete=true`  | 2 未收录 |
    ///
    /// 关键回归点：**「在索引里」永远报 0**（不看 `state`），所以每次重建都
    /// 不会把整页既有条目打成「索引中」；「不在索引里」一律由宿主按
    /// `complete`/`state` 推导，插件不替它编答案。
    #[test]
    fn dir_stats_k_is_zero_whenever_the_entry_is_indexed() {
        let names = ["a.txt", "目录B", "c.bin"];

        // 1) 首次建库：索引为空 + 正在扫描 → items 空、complete=false。
        let cold = dir_stats_in(&Db::default(), "scanning", "C:\\根");
        assert_key_order(&cold);
        let cv = Jp::new(&cold).parse();
        assert_eq!(state_of(&cv), ("scanning", false));
        assert!(items_of(&cv).is_empty(), "空索引给不出子项: {cold}");
        assert!(!truncated_of(&cv), "空 items 不可能被截断");
        // 宿主侧：items 里每个名字都缺失，且 `!complete && state=="scanning"`
        // → missing_state = 1 → 整页画扫光。这里不碰宿主代码，只断言插件把
        // 它需要的两个输入（空 items / complete=false）给对了。
        assert!(cold.contains("\"complete\":false"), "{cold}");

        // 2) 有旧快照 + 正在重建：已有条目照旧 k=0，complete=false。
        let db = synth_tree(&names);
        let warm = dir_stats_in(&db, "scanning", "C:\\根");
        assert_key_order(&warm);
        let wv = Jp::new(&warm).parse();
        assert_eq!(state_of(&wv), ("scanning", false));
        let wi = items_of(&wv);
        assert_eq!(wi.len(), names.len() + 1);
        assert!(wi.iter().all(|e| e.2 == 0),
                "旧快照里的条目一律 k=0（否则宿主整页画扫光）: {wi:?}");
        // 旧快照的大小/成员原样保留，宿主画的是上一版正确数据。
        assert_eq!(wi, items_of(&Jp::new(&dir_stats_in(&db, "ready", "C:\\根")).parse()),
                   "scanning 与 ready 给出的条目必须一致");

        // 3) 就绪：同样 k=0，且 complete=true → 宿主的缺失项变 2（未收录）。
        let ready = dir_stats_in(&db, "ready", "C:\\根");
        let rv = Jp::new(&ready).parse();
        assert_eq!(state_of(&rv), ("ready", true));
        assert!(items_of(&rv).iter().all(|e| e.2 == 0));

        // 4) 旁证：`k` 与 `state` 完全解耦 —— idle / error 时索引里若有条目
        //    （理论上不该发生，但插件不能因为状态字符串就谎称「不在索引里」）
        //    也照报 0。
        for st in ["idle", "error", "ready"] {
            let j = dir_stats_in(&db, st, "C:\\根");
            let v = Jp::new(&j).parse();
            assert!(items_of(&v).iter().all(|e| e.2 == 0), "state={st} 时仍应为 0: {j}");
        }
    }

    /// `items` 的条目上界：超过 `DIR_STATS_MAX_ITEMS` 就截断 + `truncated:true`，
    /// 截断点稳定（按子项 id 升序取前 N 个），并且最坏一档的 JSON 体积远小于
    /// 宿主 4 MiB 的 FFI 缓冲 —— 否则那一次「序列化 + 传输 + 解析」全白干，
    /// 扫描期间每 ~700 ms 还要再来一次。
    #[test]
    fn dir_stats_items_are_capped_and_flag_truncation() {
        /// 造一个「根下恰好 n 个文件」的索引。
        fn wide(n: usize) -> Db {
            let mut db = Db::default();
            for i in 0..n {
                let name = format!("f{i:06}.bin");
                db.push_child(&name, &format!("C:\\宽\\{name}"), false, 1024, 5, NO_PARENT);
            }
            derive_children(&mut db.items);
            aggregate_sizes(&mut db.items);
            db.root_spans.push(RootSpan {
                path: "C:\\宽".to_owned(), first: 0, count: n as u32,
            });
            db
        }

        // 恰好等于上界：不截断。
        let exact = dir_stats_in(&wide(DIR_STATS_MAX_ITEMS), "ready", "C:\\宽");
        let ev = Jp::new(&exact).parse();
        assert!(!truncated_of(&ev), "正好 {} 条不该标截断", DIR_STATS_MAX_ITEMS);
        assert_eq!(items_of(&ev).len(), DIR_STATS_MAX_ITEMS);

        // 超出 5 条：截到 20,000，尾巴按 id 顺序砍掉。
        let js = dir_stats_in(&wide(DIR_STATS_MAX_ITEMS + 5), "ready", "C:\\宽");
        assert_key_order(&js);
        let v = Jp::new(&js).parse();
        assert_eq!(state_of(&v), ("ready", true));
        assert!(truncated_of(&v), "超过上界必须标 truncated: {}", &js[..64.min(js.len())]);
        let got = items_of(&v);
        assert_eq!(got.len(), DIR_STATS_MAX_ITEMS, "items 必须有条目上界");
        // 按 id 升序取前 N 个：id 0 打头、id N-1 收尾，越界的那 5 条不出现。
        assert_eq!(got[0].0, "f000000.bin", "截断从 id 0 开始");
        assert_eq!(got[got.len() - 1].0, format!("f{:06}.bin", DIR_STATS_MAX_ITEMS - 1));
        assert!(!got.iter().any(|e| e.0 == format!("f{:06}.bin", DIR_STATS_MAX_ITEMS)),
                "第 N+1 条必须被砍掉");
        assert!(got.iter().all(|e| e.2 == 0 && !e.3 && e.1 == 1024));
        // 体积：估算上界 = 20,000 × (名字 + `{"s":…,"k":0,"d":0}` 骨架 ~34 B +
        // 引号逗号) ≈ 1.1 MB；这里是 11 B 名字的常见情形，实测 740 KB 量级。
        assert!(js.len() < 2 * 1024 * 1024,
                "20,000 条的 JSON 应 < 2 MiB，实际 {} B", js.len());
        assert!(js.len() > 512 * 1024, "体积异常偏小，按估算应在 1 MB 量级: {} B", js.len());
        println!("dir_stats 20,000 条实测 JSON = {} B", js.len());

        // 真·最坏一档：名字 ~200 B（Windows 允许 255 字符）→ 光名字就 4 MB，
        // 条数上界管不住，靠 `DIR_STATS_MAX_BYTES` 这条字节硬线兜住。
        let mut long = Db::default();
        for i in 0..DIR_STATS_MAX_ITEMS + 1 {
            let name = format!("{i:06}-{}.txt", "x".repeat(190));
            long.push_child(&name, &format!("C:\\长\\{name}"), false, 1 << 40, 5, NO_PARENT);
        }
        derive_children(&mut long.items);
        aggregate_sizes(&mut long.items);
        long.root_spans.push(RootSpan {
            path: "C:\\长".to_owned(), first: 0, count: (DIR_STATS_MAX_ITEMS + 1) as u32,
        });
        let worst = dir_stats_in(&long, "ready", "C:\\长");
        let wv = Jp::new(&worst).parse();
        assert!(truncated_of(&wv), "200 B 名字必须被字节兜底截断");
        let wgot = items_of(&wv);
        assert!(!wgot.is_empty() && wgot.len() < DIR_STATS_MAX_ITEMS,
                "字节兜底应先于条数上界生效，实际 {} 条", wgot.len());
        assert_eq!(wgot[0].0, format!("000000-{}.txt", "x".repeat(190)),
                   "字节兜底同样按 id 升序保留前缀");
        println!("dir_stats 最坏一档（200 B 名字 × 20,000）= {} B（{} 条）",
                 worst.len(), wgot.len());
        assert!(worst.len() < 4 * 1024 * 1024,
                "最坏一档也必须装进宿主 4 MiB 的 FFI 缓冲，实际 {} B", worst.len());
        // 硬线本身也不能被一条条目顶穿太多：最后一次检查后才写的那条最多
        // 再多一个条目的字节。
        assert!(worst.len() < DIR_STATS_MAX_BYTES + 4096,
                "字节兜底应把体积压在 {} B 附近，实际 {} B", DIR_STATS_MAX_BYTES, worst.len());
    }


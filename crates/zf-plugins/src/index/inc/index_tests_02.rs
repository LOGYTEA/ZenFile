    macro_rules! bench_print {
        ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }};
    }

    /// 扫描出来的树走「落盘 → 读回」之后，子项块与子树大小必须一致：
    /// 载入路径靠 `derive_children` 反推，扫描路径是直接登记的，两条路要等价。
    #[test]
    fn snapshot_round_trip_preserves_the_directory_tree() {
        let root = tmp_dir("rt-tree");
        fs::create_dir_all(root.join("sub").join("deep")).expect("mkdir");
        write_n(&root.join("a.txt"), 40);
        write_n(&root.join("sub").join("b.bin"), 60);
        write_n(&root.join("sub").join("deep").join("c.dat"), 90);
        let cfg = Config { roots: vec![root.clone()], max_depth: 0, ..Config::default() };
        let db = do_scan(&cfg, runtime()).expect("扫描应成功");
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-tree-{}.bin", std::process::id()));
        let _ = fs::remove_file(&tmp);
        save_to(&tmp, &db).expect("save_to");
        let back = load_from(&tmp).expect("load_from");
        let _ = fs::remove_file(&tmp);
        assert_eq!(back.items.len(), db.items.len());
        for i in 0..db.items.len() {
            assert_eq!(back.items[i].child_first, db.items[i].child_first,
                       "child_first[{i}] {}", back.name(i));
            assert_eq!(back.items[i].child_count, db.items[i].child_count,
                       "child_count[{i}] {}", back.name(i));
            assert_eq!(back.items[i].parent(), db.items[i].parent(), "parent[{i}]");
            assert_eq!(back.items[i].size, db.items[i].size, "size[{i}]");
        }
        assert_eq!(back.root_spans.len(), 1);
        assert_eq!(back.root_spans[0].first, db.root_spans[0].first);
        assert_eq!(back.root_spans[0].count, db.root_spans[0].count);
        // 读回后 dir_stats 仍能逐层下钻，且大小不变。
        let a = Jp::new(&dir_stats_in(&db, "ready", &root.to_string_lossy())).parse();
        let b = Jp::new(&dir_stats_in(&back, "ready", &root.to_string_lossy())).parse();
        assert_eq!(items_of(&a), items_of(&b), "读回前后子项视图必须一致");
        let sub_path = root.join("sub");
        let sb = Jp::new(&dir_stats_in(&back, "ready", &sub_path.to_string_lossy())).parse();
        let subs = items_of(&sb);
        let b_bin = subs.iter().find(|e| e.0 == "b.bin").expect("b.bin 应出现");
        assert_eq!(b_bin.1, 60);
        let deep = subs.iter().find(|e| e.0 == "deep").expect("deep 应出现");
        assert_eq!(deep.1, 90);
        assert_sizes_are_subtree_sums(&back);
        let _ = fs::remove_dir_all(&root);
    }

    // 性能基准（默认忽略，手动跑）。
    //
    // **必须逐个单跑，禁止把 --ignored 整批跑**：
    //   cargo test -p zf-plugins --lib --release -- --ignored --nocapture --exact index::tests::<基准名>
    //
    // 原因：这些基准共享同一个全局运行时 `RT`（`perf_rank_synthetic_corpus`
    // 把 50 万条语料装进 `RT.db`，并按 shape 改写 `RT.cfg` 的 search_path /
    // match_mode），而 libtest 默认多线程并行执行 —— 并行跑等于几份基准同时
    // 抢同一块 L3、同一条内存带宽，还会互相覆盖 `RT.db` / `RT.cfg`，实测数字
    // 系统性偏高 40~50%（单跑 25 ms 的单字符查询，并行跑能到 36 ms）。
    // 只有逐个单跑 + 取 median 中位数，before/after 才可比。
    //
    // 语料完全在内存里合成，不触碰磁盘；测的是纯查询热路径。
    // 本基准保持「前后同一份代码」不变，before/after 数字才可比。

    const BENCH_CORPUS: usize = 500_000;
    const BENCH_REPS: usize = 15;
    const BENCH_LIMIT: usize = 200;

    /// 确定性 LCG：同一语料可复现，不引入 rand 依赖。
    fn bench_rng(s: &mut u64) -> u32 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*s >> 33) as u32
    }

    /// 混合中英文、大小写混合、name_len 与 mtime 都分散的文件名种子。
    const BENCH_NAMES: &[&str] = &[
        "report_q4.pdf", "Report.TXT", "myreport.docx", "项目报告.pdf",
        "客户资料.xlsx", "notes.txt", "photo.png", "会议纪要.docx",
        "invoice.pdf", "ReadMe.md", "data_2024.csv", "a.txt",
        "年度报告.xlsx", "build.rs", "logo.png", "草稿.txt",
    ];

    fn collect_sorted_pairs(d: &Db, n: usize, pairs: &mut Vec<(u64, u32)>) {
        let mut buf: Vec<u64> = Vec::with_capacity(64);
        for i in 0..n {
            buf.clear();
            collect_grams(d, i, GramField::Name, &mut buf);
            buf.sort_unstable();
            buf.dedup();
            for &k in buf.iter() { pairs.push((k, i as u32)); }
        }
    }

    /// 合成语料：路径形如 `C:\d0123\name`。
    /// 根目录刻意做短，因为 `Db::MAX_PATH_POSTINGS`（12M）以 path_len 之和为
    /// 预算；真实 `C:\Users\...` 长路径在 50 万条时会超预算并把 `search_path`
    /// 降级成线性扫描，那测的就不是 path posting 通道了。
    fn bench_db(n: usize) -> Db {
        let mut d = bench_items(n);
        d.build_grams();
        d.build_path_grams();
        d
    }

    /// 只填 items / pool，不建倒排 —— 让基准测试能把「建倒排」单独计时。
    fn bench_items(n: usize) -> Db {
        let mut d = Db::default();
        d.items.reserve(n);
        d.pool.reserve(n.saturating_mul(24));
        let mut s = 0x2545_F491_4F6C_DD1Du64;
        for i in 0..n {
            let p = (bench_rng(&mut s) as usize) % BENCH_NAMES.len();
            let name = format!("{}{}", BENCH_NAMES[p], bench_rng(&mut s) % 1000);
            let path = format!("C:\\d{:04}\\{}", i % 1000, name);
            let mtime = 1_600_000_000i64 + (bench_rng(&mut s) % 100_000_000) as i64;
            d.push_item(&name, &path, i % 25 == 0,
                        (bench_rng(&mut s) % 1_000_000) as u64, mtime);
        }
        d.built_ms = 1;
        d
    }

    fn median_micros<F: FnMut()>(reps: usize, mut f: F) -> u128 {
        let mut v: Vec<u128> = Vec::with_capacity(reps);
        for _ in 0..reps {
            let t = Instant::now();
            f();
            v.push(t.elapsed().as_micros());
        }
        v.sort_unstable();
        v[v.len() / 2]
    }

    #[test]
    #[ignore]
    fn perf_rank_synthetic_corpus() {
        use std::hint::black_box;
        let t0 = Instant::now();
        let db = bench_db(BENCH_CORPUS);
        let path_bytes: usize =
            db.items.iter().map(|it| it.path_len as usize).sum();
        bench_print!("\n=== corpus: {} items / pool {} KiB / name-grams {} keys {} postings \
                 / path_indexed={} ({} keys {} postings, path bytes {} / budget 12000000) \
                 / build {:?} ===",
                 db.items.len(), db.pool.len() / 1024,
                 db.gram_keys.len(), db.gram_post.len(),
                 db.path_indexed, db.path_keys.len(), db.path_post.len(),
                 path_bytes, t0.elapsed());
        bench_print!("profile: [profile.release] opt-level=z + lto + codegen-units=1, \
                  reps={} median, limit={}", BENCH_REPS, BENCH_LIMIT);

        let mut shapes: Vec<(&str, &str, Config)> = Vec::new();
        shapes.push(("single-ASCII 'e'", "e", Config::default()));
        shapes.push(("single-CJK '报'", "报", Config::default()));
        shapes.push(("bigram 're'", "re", Config::default()));
        shapes.push(("6-char 'report'", "report", Config::default()));
        shapes.push(("prefix 're'", "re",
                     Config { match_mode: MatchMode::Prefix, ..Config::default() }));
        shapes.push(("search_path 'd0123'", "d0123",
                     Config { search_path: true, ..Config::default() }));

        bench_print!("--- rank_in (pure: scan+verify+sort, no locks) ---");
        for (label, q, cfg) in &shapes {
            let hits = rank_in(&db, q, BENCH_LIMIT, cfg).len();
            let med = median_micros(BENCH_REPS, || {
                let ids = rank_in(black_box(&db), black_box(q), BENCH_LIMIT, black_box(cfg));
                black_box(ids.len());
            });
            bench_print!("{:<22} median={:>8} us  rows={}", label, med, hits);
        }

        // 端到端：宿主每次击键走的入口（cfg 读取 + 取锁 + 排序 + 序列化）。
        *runtime().db.write().expect("install bench db") = db;
        bench_print!("--- query_json (end-to-end: cfg, db lock, sort, serialize) ---");
        for (label, q, cfg) in &shapes {
            *runtime().cfg.lock().expect("install bench cfg") = cfg.clone();
            let _warm = query_json(q, BENCH_LIMIT);
            let bytes = query_json(q, BENCH_LIMIT).len();
            let med = median_micros(BENCH_REPS, || {
                let s = query_json(black_box(q), BENCH_LIMIT);
                black_box(s.len());
            });
            bench_print!("{:<22} median={:>8} us  json={} B", label, med, bytes);
        }
        // 复原全局状态，避免污染同进程其它单测。
        *runtime().cfg.lock().expect("reset cfg") = Config::default();
        *runtime().db.write().expect("reset db") = Db::default();
        bench_print!("=== total bench wall time {:?} ===\n", t0.elapsed());
    }

    // 扫描 / 建库 / 落盘基准
    //
    // 全部 #[ignore]，只在 `--release`（= 发版 profile: opt-level=z + lto +
    // codegen-units=1）下手工跑；语料与 perf_rank_synthetic_corpus 共用
    // bench_items / BENCH_NAMES，保证 before/after 是同一份数据。

    /// 改动前 `excluded` 的逐字副本：每条目分配一个全小写 String 再线性 contains。
    fn old_excluded(name: &str, cfg: &Config) -> bool {
        let n = name.to_ascii_lowercase();
        cfg.exclude.contains(&n)
    }

    /// 全盘扫描里目录名的大致分布：多数是普通名字，少数（约 8%）正好撞上
    /// 默认排除表（真实盘上 node_modules / target / .git / temp / cache 很常见，
    /// 而「命中」正是旧实现最贵的那条路：分配 + 逐个比较）。
    fn excluded_corpus(n: usize) -> Vec<String> {
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut v: Vec<String> = Vec::with_capacity(n);
        let hot = ["node_modules", "target", "temp", "cache", ".git", "appdata",
                   "Windows", "Program Files", "$RECYCLE.BIN"];
        for i in 0..n {
            let r = bench_rng(&mut s);
            if r % 100 < 8 {
                let base = hot[(r >> 7) as usize % hot.len()];
                // 保留原始大小写，验证大小写不敏感语义一致。
                v.push(if r & 1 == 0 { base.to_owned() } else { base.to_uppercase() });
            } else {
                v.push(format!("{}{}", BENCH_NAMES[(r >> 5) as usize % BENCH_NAMES.len()], i));
            }
        }
        v
    }

    #[test]
    #[ignore]
    fn perf_excluded_on_one_million_names() {
        use std::hint::black_box;
        const N: usize = 1_000_000;
        let names = excluded_corpus(N);
        let cfg = Config::default();
        bench_print!("\n=== excluded(): {} names, exclude list {} entries ===",
                 names.len(), cfg.exclude.len());
        // 语义一致性：新旧实现必须逐条一致，否则下面的数字没有意义。
        let new_hits = names.iter().filter(|n| excluded(n, &cfg)).count();
        let old_hits = names.iter().filter(|n| old_excluded(n, &cfg)).count();
        assert_eq!(new_hits, old_hits, "excluded 新旧实现结果不一致");
        bench_print!("hits: {new_hits} / {N}");

        let med_new = median_micros(3, || {
            let mut c = 0usize;
            for n in &names { if excluded(black_box(n), &cfg) { c += 1; } }
            black_box(c);
        });
        let med_old = median_micros(3, || {
            let mut c = 0usize;
            for n in &names { if old_excluded(black_box(n), &cfg) { c += 1; } }
            black_box(c);
        });
        bench_print!("old_excluded (to_ascii_lowercase + contains) median={med_old:>8} us \
                  ({:.1} ns/name)", med_old as f64 * 1000.0 / N as f64);
        bench_print!("excluded     (eq_ignore_ascii_case, 0 alloc)  median={med_new:>8} us \
                  ({:.1} ns/name)", med_new as f64 * 1000.0 / N as f64);
        bench_print!("speedup x{:.2}", med_old as f64 / med_new.max(1) as f64);
    }

    /// `name(i)` / `path(i)` 的取用成本：新的「String 池 + 边界检查」对比
    /// 旧的「`str::from_utf8` 全量校验」。两者读同一份字节，只差校验。
    #[test]
    #[ignore]
    fn perf_name_access_validation() {
        use std::hint::black_box;
        let d = bench_items(BENCH_CORPUS);
        let n = d.items.len();
        bench_print!("\n=== name()/path() access over {n} items ===");
        let checked = median_micros(5, || {
            let mut total = 0usize;
            let bytes = d.pool.as_bytes();
            for i in 0..n {
                let it = &d.items[i];
                let a = it.name_off as usize;
                let s = std::str::from_utf8(&bytes[a..a + it.name_len as usize])
                    .unwrap_or("");
                total += s.len();
                let a = it.path_off as usize;
                let s = std::str::from_utf8(&bytes[a..a + it.path_len as usize])
                    .unwrap_or("");
                total += s.len();
            }
            black_box(total);
        });
        let boundary = median_micros(5, || {
            let mut total = 0usize;
            for i in 0..n { total += d.name(i).len() + d.path(i).len(); }
            black_box(total);
        });
        bench_print!("from_utf8 校验（旧）   median={checked:>8} us");
        bench_print!("String 池边界检查（新） median={boundary:>8} us");
        bench_print!("speedup x{:.2}", checked as f64 / boundary.max(1) as f64);
    }

    /// `DirEntry::metadata()` / `file_type()` 在 Windows 上的边际成本。
    /// std 的 DirEntry 把 `FindNextFileW` 的 WIN32_FIND_DATAW 缓存在自己身上，
    /// 所以这两个调用应该只是读缓存；若真是逐条 `stat`（OpenFileById/GetFileAttributes），
    /// 20k 条会显著拉开差距。测出来才有资格决定「要不要改」。
    #[test]
    #[ignore]
    fn perf_dir_entry_metadata_cost() {
        use std::hint::black_box;
        const N: usize = 20_000;
        let root = std::env::temp_dir()
            .join(format!("zenfile-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        if fs::create_dir_all(&root).is_err() {
            bench_print!("skip: 无法创建临时目录");
            return;
        }
        for i in 0..N {
            if let Err(e) = fs::write(root.join(format!("f{i}.txt")), b"x") {
                bench_print!("skip: 写文件失败 {e}");
                let _ = fs::remove_dir_all(&root);
                return;
            }
        }
        // 先跑一遍预热文件系统缓存。
        for de in fs::read_dir(&root).into_iter().flatten().flatten() {
            black_box(de.path());
        }
        bench_print!("\n=== DirEntry 元数据成本: {N} 个条目 ===");
        let names_only = median_micros(7, || {
            let mut acc = 0usize;
            for de in fs::read_dir(&root).into_iter().flatten().flatten() {
                let fname = de.file_name();
                acc += fname.to_string_lossy().len();
            }
            black_box(acc);
        });
        let with_type = median_micros(7, || {
            let mut acc = 0usize;
            for de in fs::read_dir(&root).into_iter().flatten().flatten() {
                let fname = de.file_name();
                acc += fname.to_string_lossy().len();
                acc += usize::from(de.file_type().map(|f| f.is_dir()).unwrap_or(false));
            }
            black_box(acc);
        });
        let with_meta = median_micros(7, || {
            let mut acc = 0usize;
            for de in fs::read_dir(&root).into_iter().flatten().flatten() {
                let fname = de.file_name();
                acc += fname.to_string_lossy().len();
                acc += usize::from(de.file_type().map(|f| f.is_dir()).unwrap_or(false));
                // 与 do_scan 一样：一次 metadata 供隐藏位 + size + mtime 用。
                if let Some(m) = de.metadata().ok() {
                    acc += m.len() as usize;
                    acc += usize::from(hidden_meta(&m));
                    acc += m.modified().ok()
                        .and_then(|x| x.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as usize).unwrap_or(0);
                }
            }
            black_box(acc);
        });
        bench_print!("只用 file_name()          median={names_only:>7} us  ({:.2} us/条)",
                 names_only as f64 / N as f64);
        bench_print!("+ file_type()             median={with_type:>7} us  ({:+.3} us/条)",
                 (with_type as f64 - names_only as f64) / N as f64);
        bench_print!("+ metadata()+hidden+mtime median={with_meta:>7} us  ({:+.3} us/条 vs file_type)",
                 (with_meta as f64 - with_type as f64) / N as f64);
        let _ = fs::remove_dir_all(&root);
    }

    /// 建库各阶段的耗时分解（决定算法选择用，不是产品指标）。
    #[test]
    #[ignore]
    fn perf_gram_build_breakdown() {
        use std::hint::black_box;
        let d = bench_items(BENCH_CORPUS);
        let n = d.items.len();
        bench_print!("\n=== build breakdown: {n} items ===");

        let fold_only = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut total = 0usize;
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                total += buf.len();
            }
            black_box(total);
        });
        bench_print!("1 fold+push          {fold_only:>8} us");

        let fold_dedup = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut total = 0usize;
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                total += buf.len();
            }
            black_box(total);
        });
        bench_print!("2 + sort/dedup(per)  {fold_dedup:>8} us");

        let mut pairs_n = 0usize;
        let pairs_push = median_micros(3, || {
            let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(n * 6);
            collect_sorted_pairs(&d, n, &mut pairs);
            pairs_n = pairs.len();
            black_box(pairs.len());
        });
        bench_print!("3 + push 16B pairs    {pairs_push:>8} us  (pairs {pairs_n})");

        let pairs_sort = median_micros(3, || {
            let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(n * 6);
            collect_sorted_pairs(&d, n, &mut pairs);
            pairs.sort_unstable_by_key(|a| a.0);
            black_box(pairs.len());
        });
        bench_print!("4 + global sort 16B   {pairs_sort:>8} us");

        let map_count = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut map: std::collections::HashMap<u64, u32, FastBuildHasherBuilder> =
                std::collections::HashMap::with_hasher(FastBuildHasherBuilder::default());
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                for &k in buf.iter() {
                    if let Some(c) = map.get_mut(&k) { *c += 1; } else { map.insert(k, 1); }
                }
            }
            black_box(map.len());
        });
        bench_print!("5 count via HashMap   {map_count:>8} us (含 1~2)");

        let map_siphash = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut map: std::collections::HashMap<u64, u32> = std::collections::HashMap::new();
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                for &k in buf.iter() {
                    if let Some(c) = map.get_mut(&k) { *c += 1; } else { map.insert(k, 1); }
                }
            }
            black_box(map.len());
        });
        bench_print!("6 同一个计数, SipHash {map_siphash:>8} us");

        bench_print!("(build_grams 全量见 perf_build_grams_synthetic_corpus)");
    }

    /// 建倒排的时间 + 常驻内存（语料 50 万条，与 perf_rank_synthetic_corpus 同源）。
    #[test]
    #[ignore]
    fn perf_build_grams_synthetic_corpus() {
        use std::hint::black_box;
        bench_print!("\n=== build_grams / build_path_grams: {} items ===", BENCH_CORPUS);
        let mut g: Vec<u128> = Vec::new();
        let mut p: Vec<u128> = Vec::new();
        let mut layout = (0usize, 0usize, 0usize, 0usize, 0usize);
        for _ in 0..3 {
            let mut d = bench_items(BENCH_CORPUS);
            let t = Instant::now();
            d.build_grams();
            g.push(t.elapsed().as_micros());
            let t = Instant::now();
            d.build_path_grams();
            p.push(t.elapsed().as_micros());
            layout = (d.gram_keys.len(), d.gram_post.len(), d.path_keys.len(),
                      d.path_post.len(), d.pool.len());
            black_box(&d.gram_post);
        }
        g.sort_unstable();
        p.sort_unstable();
        bench_print!("build_grams      median={:>9} us  keys={} postings={}",
                 g[1], layout.0, layout.1);
        bench_print!("build_path_grams median={:>9} us  keys={} postings={}",
                 p[1], layout.2, layout.3);
        bench_print!("pool={} KiB  (常驻 CSR: name {:.1} MiB, path {:.1} MiB)",
                 layout.4 / 1024,
                 (layout.1 * 4) as f64 / 1048576.0,
                 (layout.3 * 4) as f64 / 1048576.0);
    }

    /// 峰值内存：配合外部采样（PowerShell 轮询 WorkingSet64）使用。
    /// 阶段之间 sleep，让采样器能在「只建好 items」和「建完倒排」分别取样。
    #[test]
    #[ignore]
    fn perf_build_peak_memory() {
        use std::hint::black_box;
        let t0 = Instant::now();
        let mark = |label: &str| bench_print!("STAGE {label} t={} ms", t0.elapsed().as_millis());
        mark("start");
        let mut d = bench_items(BENCH_CORPUS);
        mark(&format!("items-ready items={} pool_kib={}", d.items.len(), d.pool.len() / 1024));
        std::thread::sleep(std::time::Duration::from_millis(400));
        let t = Instant::now();
        d.build_grams();
        mark(&format!("grams-done {:?} postings={}", t.elapsed(), d.gram_post.len()));
        std::thread::sleep(std::time::Duration::from_millis(400));
        let t = Instant::now();
        d.build_path_grams();
        mark(&format!("path-done {:?} postings={}", t.elapsed(), d.path_post.len()));
        std::thread::sleep(std::time::Duration::from_millis(400));
        black_box(d.items.len());
    }

    /// do_scan 的增量追加成本：不同预留策略下 push 50 万条的总耗时。
    /// 语料先在计时之外生成，只测 `items.reserve` / `pool.reserve` 的差额。
    #[test]
    #[ignore]
    fn perf_push_items_reserve_strategy() {
        use std::hint::black_box;
        let mut s = 0x2545_F491_4F6C_DD1Du64;
        let mut corpus: Vec<(String, String)> = Vec::with_capacity(BENCH_CORPUS);
        for i in 0..BENCH_CORPUS {
            let p = (bench_rng(&mut s) as usize) % BENCH_NAMES.len();
            let name = format!("{}{}", BENCH_NAMES[p], bench_rng(&mut s) % 1000);
            let path = format!("C:\\d{:04}\\{}", i % 1000, name);
            corpus.push((name, path));
        }
        bench_print!("\n=== push_item x{} under reserve strategies ===", BENCH_CORPUS);
        // (label, items.reserve, pool.reserve per item)
        let plans: [(&str, usize, usize); 4] = [
            ("legacy guess=16384", 16_384, 110),
            ("vec default grow (0)", 0, 0),
            ("guess=200_000", 200_000, 110),
            ("guess=max_entries", BENCH_CORPUS, 110),
        ];
        for (label, guess, per) in plans {
            let med = median_micros(3, || {
                let mut d = Db::default();
                d.items.reserve(guess);
                if per > 0 { d.pool.reserve(guess.saturating_mul(per)); }
                for (n, p) in &corpus {
                    d.push_item(n, p, false, 1, 0);
                }
                black_box(d.items.len());
            });
            bench_print!("{label:<22} median={med:>8} us");
        }
    }

    /// 50 万条快照的落盘 / 读盘（写到 %TEMP%，测完删除，不碰 APPDATA 的真实快照）。
    #[test]
    #[ignore]
    fn perf_save_load_round_trip() {
        use std::hint::black_box;
        let db = bench_db(BENCH_CORPUS);
        // 带 pid：并行跑时两个进程不会互相删/覆盖同一份临时快照，
        // 也不会读到对方半写的文件。
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-bench-{}.bin", std::process::id()));
        let _ = fs::remove_file(&tmp);
        bench_print!("\n=== save/load: {} items / pool {} KiB ===",
                 db.items.len(), db.pool.len() / 1024);
        let mut sv: Vec<u128> = Vec::new();
        let mut ld: Vec<u128> = Vec::new();
        let mut bytes = 0u64;
        for round in 0..3 {
            let t = Instant::now();
            let r = save_to(&tmp, &db);
            sv.push(t.elapsed().as_micros());
            assert!(r.is_ok(), "save_to round {round} failed: {r:?}");
            bytes = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            let t = Instant::now();
            let back = load_from(&tmp);
            ld.push(t.elapsed().as_micros());
            let back = back.unwrap_or_else(|| panic!("load_from round {round} returned None"));
            // 语义守门：条数 + 抽样逐字段一致（含中文名 / 目录标志 / size / mtime）。
            assert_eq!(back.items.len(), db.items.len(), "round {round} 条数不一致");
            for i in [0usize, 1, 7, BENCH_CORPUS / 3, BENCH_CORPUS / 2, BENCH_CORPUS - 1] {
                assert_eq!(back.name(i), db.name(i), "round {round} name[{i}]");
                assert_eq!(back.path(i), db.path(i), "round {round} path[{i}]");
                assert_eq!(back.items[i].is_dir(), db.items[i].is_dir(), "round {round} is_dir[{i}]");
                assert_eq!(back.items[i].size, db.items[i].size, "round {round} size[{i}]");
                assert_eq!(back.items[i].mtime, db.items[i].mtime, "round {round} mtime[{i}]");
            }
            assert_eq!(back.gram_post.len(), db.gram_post.len(), "round {round} 倒排不一致");
            black_box(&back.items);
        }
        let _ = fs::remove_file(&tmp);
        assert!(!tmp.exists(), "临时快照未清理: {}", tmp.display());
        sv.sort_unstable();
        ld.sort_unstable();
        let mib = bytes as f64 / 1048576.0;
        bench_print!("snapshot {} KiB ({:.1} MiB)", bytes / 1024, mib);
        bench_print!("save median={:>9} us  ({:.0} MiB/s)",
                 sv[1], mib / (sv[1] as f64 / 1_000_000.0));
        // load 含 build_grams（生产路径如此）。
        bench_print!("load median={:>9} us  ({:.0} MiB/s)",
                 ld[1], mib / (ld[1] as f64 / 1_000_000.0));
    }

    /// 宿主每 500ms 调一次 status_json；这里连调 1000 次。
    #[test]
    #[ignore]
    fn perf_status_json_x1000() {
        use std::hint::black_box;
        let _warm = status_json();
        let t = Instant::now();
        for _ in 0..1000 {
            black_box(status_json());
        }
        let e = t.elapsed();
        bench_print!("\n=== status_json x1000: {:?} 中位单次 {:?} ===",
                 e, e / 1000);
    }

    // 清空 / 扫描收尾的代号 + 闸门（宿主「清空索引」不再卡死的那条链）

    /// 每个用例自己的临时快照路径，绝不碰真实 `%APPDATA%\ZenFile\index`。
    fn tmp_snapshot(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "zenfile-idx-test-{}-{}-{}.bin", tag, std::process::id(), n))
    }

    fn prog_of(rt: &Runtime) -> (&'static str, u64, bool) {
        let p = rt.prog.lock().expect("prog lock");
        (p.state, p.scanned, p.dirty)
    }

    fn entries_of(rt: &Runtime) -> usize {
        rt.db.read().expect("db read").items.len()
    }

    /// 清空：内存索引归零、快照文件被删、进度回 idle、代号 +1。
    #[test]
    fn clear_empties_index_and_removes_snapshot() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("clear");
        fs::write(&snap, b"stale snapshot").expect("write stale snapshot");
        {
            let mut g = rt.db.write().expect("db write");
            *g = db_with(&["a.txt", "b.txt"]);
        }
        assert_eq!(entries_of(&rt), 2);

        let gen_before = rt.clear_gen.load(Ordering::SeqCst);
        clear_with(&rt, &snap);

        assert_eq!(entries_of(&rt), 0, "内存索引必须立刻归零");
        assert!(!snap.exists(), "快照文件必须被删除");
        let (state, scanned, dirty) = prog_of(&rt);
        assert_eq!(state, "idle", "清空完成后状态回到 idle");
        assert_eq!(scanned, 0);
        assert!(dirty, "清空后仍需重建，保持原有语义");
        assert_eq!(rt.clear_gen.load(Ordering::SeqCst), gen_before + 1,
                   "每清空一次代号 +1（在跑的扫描据此作废）");
    }

    /// 清空时扫描还在跑：扫描收尾必须整体丢弃 —— 不换入内存、**不写快照**。
    #[test]
    fn clear_during_scan_discards_scan_commit() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("discard");
        // 模拟「扫描开始时」抓到的代号。
        let gen = rt.clear_gen.load(Ordering::SeqCst);
        // 扫描跑到一半，用户点了清空。
        fs::write(&snap, b"old snapshot").expect("write old snapshot");
        clear_with(&rt, &snap);
        assert!(!snap.exists());

        let saved = std::cell::Cell::new(0usize);
        let write = |p: &std::path::Path, _db: &Db| {
            saved.set(saved.get() + 1);
            // 真实现会在这里把整份索引写到 `p`（`snap` 的 `.tmp` 伴生文件），
            // 由 `finish_scan` 在闸门内 rename 到 `snap`。
            fs::write(p, b"scan result")
        };
        let plan = test_plan(&snap, &write);
        let committed = finish_scan(&rt, Ok(db_with(&["late.txt"])), gen, &plan);

        assert!(!committed, "代号不符的扫描结果不得提交");
        assert_eq!(saved.get(), 0, "不得调用落盘（否则清空后快照又被写回来）");
        assert!(!snap.exists(), "快照必须仍然是「已删除」状态");
        assert!(!snapshot_tmp(&snap).exists(), "临时文件也不能留在盘上");
        assert_eq!(entries_of(&rt), 0, "内存索引不得被扫描结果覆盖");
        let (state, scanned, _) = prog_of(&rt);
        assert_eq!(state, "idle", "被丢弃的扫描不能把 ready 写回去");
        assert_eq!(scanned, 0);
    }

    /// 清空之后重新开始的扫描（代号已更新）必须能正常提交。
    #[test]
    fn scan_started_after_clear_commits_normally() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("after");
        clear_with(&rt, &snap);
        let gen = rt.clear_gen.load(Ordering::SeqCst);
        let saved = std::cell::Cell::new(0usize);
        let write = |p: &std::path::Path, _db: &Db| {
            saved.set(saved.get() + 1);
            fs::write(p, b"fresh snapshot")
        };
        let plan = test_plan(&snap, &write);
        let committed = finish_scan(&rt, Ok(db_with(&["fresh.txt", "new.txt"])), gen, &plan);
        assert!(committed, "清空后新起的扫描必须能提交");
        assert_eq!(saved.get(), 1, "提交路径必须落盘一次");
        assert!(snap.exists(), "新扫描的快照应当写出");
        assert!(!snapshot_tmp(&snap).exists(), "发布后临时文件必须消失");
        assert_eq!(entries_of(&rt), 2);
        let (state, _, dirty) = prog_of(&rt);
        assert_eq!(state, "ready");
        assert!(!dirty, "提交成功后不再是 dirty");
        let _ = fs::remove_file(&snap);
    }

    /// 连点两次清空：结果一致、代号单调递增（宿主侧再点也不会叠加）。
    #[test]
    fn clear_twice_is_idempotent() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("twice");
        fs::write(&snap, b"x").expect("write snapshot");
        clear_with(&rt, &snap);
        let g1 = rt.clear_gen.load(Ordering::SeqCst);
        clear_with(&rt, &snap);
        let g2 = rt.clear_gen.load(Ordering::SeqCst);
        assert_eq!(g2, g1 + 1);
        assert_eq!(entries_of(&rt), 0);
        assert_eq!(prog_of(&rt).0, "idle");
    }

    /// 锁序回归：`prog` 被别的线程长期持有时，读索引条数（status_json /
    /// dir_stats 的第一段）**不能**被它挡住 —— 说明「持 prog 取 db」这条
    /// 反序边已经从图上删掉了。旧写法把两段写在相邻语句里，一旦合并成
    /// 一个作用域就是 A:prog→db 与 B:db→prog 的永久死锁。
    #[test]
    fn db_read_is_not_blocked_by_held_progress_lock() {
        use std::sync::Arc;
        let rt = Arc::new(fresh_runtime());
        {
            let mut g = rt.db.write().expect("db write");
            *g = db_with(&["x.txt"]);
        }
        let holder = Arc::clone(&rt);
        let t = std::thread::spawn(move || {
            let _p = holder.prog.lock().expect("prog lock");
            std::thread::sleep(std::time::Duration::from_millis(250));
        });
        // 让持有者先拿到 prog。
        std::thread::sleep(std::time::Duration::from_millis(30));
        let t0 = Instant::now();
        let (entries, _built) = db_snapshot(&rt);
        let waited = t0.elapsed();
        assert_eq!(entries, 1);
        assert!(waited < std::time::Duration::from_millis(150),
                "读索引被 prog 锁挡住了 {waited:?}：锁序反序又回来了");
        t.join().expect("holder thread");
    }

    /// `prog_snapshot` 拷完就放锁：拿到快照后本线程还能立刻取到 prog。
    #[test]
    fn prog_snapshot_releases_the_lock() {
        let rt = fresh_runtime();
        rt.prog.lock().expect("prog lock").state = "scanning";
        let snap = prog_snapshot(&rt);
        assert_eq!(snap.state, "scanning");
        // 同一线程再取一次；若快照函数泄漏了守卫，这里会自锁/失败。
        assert!(rt.prog.try_lock().is_ok(), "prog_snapshot 必须放锁");
        assert_eq!(prog_state(&rt), "scanning");
    }

    // 并发回归（真机「清空索引 → 主窗口永久未响应」）
    //
    // 这里要抓的缺陷有两层，缺一不可：
    //   1. 面向 UI 的入口（status_json / dir_stats_json）**阻塞式**取锁 ——
    //      一个慢写者就能把 UI 线程无限期挡在门外（Windows 的 RwLock 写者
    //      优先），真机现象是「主窗口 Responding=False + CPU 冻结」；
    //   2. 清空 / 扫描收尾 / 轮询 / 查询四条路径并发时的锁序 —— 一旦成环
    //      就永久卡死。
    // 所以下面的压测同时断言「不阻塞」与「不死锁（看门狗）」。

    /// 压测语料：`n` 条文件，路径形如 `stress/dirXXXX/报告_00001.txt`。
    fn stress_db(n: usize) -> Db {
        let mut d = Db::default();
        d.items.reserve(n);
        d.pool.reserve(n.saturating_mul(32));
        for i in 0..n {
            let name = format!("报告_{:05}.txt", i);
            let path = format!("C:\\stress\\dir{:04}\\{}", i % 200, name);
            d.push_item(&name, &path, i % 20 == 0,
                        (i as u64) * 37, 1_600_000_000 + i as i64);
        }
        d.built_ms = 1;
        d.build_grams();
        d
    }

    fn ui_poll_loop(
        rt: &'static Runtime,
        stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        step: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
        hb: std::sync::mpsc::Sender<u8>,
        done: std::sync::mpsc::Sender<u8>,
        pause_ms: u64,
    ) {
        use std::sync::atomic::Ordering;
        while !stop.load(Ordering::Relaxed) {
            step.store(1, Ordering::Relaxed);
            let js = status_json_with(rt);
            assert!(js.starts_with("{\"state\":"), "status 坏 JSON: {js}");
            let _ = hb.send(0);
            step.store(2, Ordering::Relaxed);
            let js = dir_stats_json_with(rt, "stress/dir0000");
            assert!(js.starts_with("{\"state\":"), "dir_stats 坏 JSON: {js}");
            let _ = hb.send(0);
            if pause_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(pause_ms));
            }
        }
        let _ = done.send(0);
    }

    fn spawn_ui_poll(
        rt: &'static Runtime,
        stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        step: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
        hb: &std::sync::mpsc::Sender<u8>,
        done: &std::sync::mpsc::Sender<u8>,
        pause_ms: u64,
    ) -> std::thread::JoinHandle<()> {
        let (hb, done) = (hb.clone(), done.clone());
        let (stop, step) = (std::sync::Arc::clone(stop), std::sync::Arc::clone(step));
        std::thread::spawn(move || ui_poll_loop(rt, &stop, &step, hb, done, pause_ms))
    }

    fn spawn_query_thread(
        rt: &'static Runtime,
        stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        step: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
        hb: &std::sync::mpsc::Sender<u8>,
        done: &std::sync::mpsc::Sender<u8>,
    ) -> std::thread::JoinHandle<()> {
        let (hb, done) = (hb.clone(), done.clone());
        let (stop, step) = (std::sync::Arc::clone(stop), std::sync::Arc::clone(step));
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                step.store(3, Ordering::Relaxed);
                let js = query_json_with(rt, "报告_0000", 50);
                assert!(js.starts_with('['), "query 坏 JSON: {js}");
                let _ = hb.send(1);
            }
            let _ = done.send(1);
        })
    }

    fn spawn_scan_thread(
        rt: &'static Runtime,
        stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        step: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
        hb: &std::sync::mpsc::Sender<u8>,
        done: &std::sync::mpsc::Sender<u8>,
        cfg: Config,
        snap: PathBuf,
    ) -> std::thread::JoinHandle<()> {
        let (hb, done) = (hb.clone(), done.clone());
        let (stop, step) = (std::sync::Arc::clone(stop), std::sync::Arc::clone(step));
        std::thread::spawn(move || {
            let write = |p: &std::path::Path, db: &Db| save_to(p, db);
            let plan = test_plan(&snap, &write);
            while !stop.load(Ordering::Relaxed) {
                let gen = rt.clear_gen.load(Ordering::SeqCst);
                step.store(4, Ordering::Relaxed);
                let res = do_scan(&cfg, rt);
                let _ = hb.send(2);
                step.store(5, Ordering::Relaxed);
                let _ = finish_scan(rt, res, gen, &plan);
                let _ = hb.send(2);
            }
            let _ = done.send(2);
        })
    }

    fn spawn_roots_scan_thread(
        rt: &'static Runtime,
        stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        step: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
        hb: &std::sync::mpsc::Sender<u8>,
        done: &std::sync::mpsc::Sender<u8>,
        roots: Vec<PathBuf>,
        snap: PathBuf,
    ) -> std::thread::JoinHandle<()> {
        let (hb, done) = (hb.clone(), done.clone());
        let (stop, step) = (std::sync::Arc::clone(stop), std::sync::Arc::clone(step));
        std::thread::spawn(move || {
            let write = |p: &std::path::Path, db: &Db| save_to(p, db);
            let plan = test_plan(&snap, &write);
            while !stop.load(Ordering::Relaxed) {
                let cfg = Config { roots: roots.clone(), max_depth: 2, ..Config::default() };
                step.store(3, Ordering::Relaxed);
                let gen = rt.clear_gen.load(Ordering::SeqCst);
                let res = do_scan(&cfg, rt);
                step.store(4, Ordering::Relaxed);
                let _ = finish_scan(rt, res, gen, &plan);
                step.store(5, Ordering::Relaxed);
                if hb.send(1).is_err() { break; }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let _ = done.send(1);
        })
    }

    fn run_status_stress_rounds(
        rt: &'static Runtime,
        snap: &std::path::Path,
        hb_rx: &std::sync::mpsc::Receiver<u8>,
        deadline: Instant,
        steps: [&std::sync::atomic::AtomicUsize; 3],
        names: [&str; 3],
    ) -> usize {
        let write = |p: &std::path::Path, db: &Db| save_to(p, db);
        let plan = test_plan(snap, &write);
        let mut rounds = 0usize;
        for _ in 0..6 {
            let gen = rt.clear_gen.load(Ordering::SeqCst);
            let committed = finish_scan(rt, Ok(stress_db(2_000)), gen, &plan);
            let _ = committed;
            watchdog_wait(hb_rx, 3, deadline, steps, names);
            let n = load_with(rt, snap, &load_from);
            assert!(n >= -1, "load 只能返回条目数或 -1，得到 {n}");
            watchdog_wait(hb_rx, 3, deadline, steps, names);
            clear_with(rt, snap);
            assert!(!snap.exists(), "清空后快照必须不存在");
            watchdog_wait(hb_rx, 3, deadline, steps, names);
            let n = load_with(rt, snap, &load_from);
            assert_eq!(n, -1, "快照已被删，载入必须失败");
            watchdog_wait(hb_rx, 3, deadline, steps, names);
            rounds += 1;
        }
        rounds
    }

    /// 测试用 `SnapPlan`：正式路径 = `snap`，临时文件 = `snap.tmp`。
    fn test_plan<'a>(
        snap: &std::path::Path,
        write: &'a dyn Fn(&std::path::Path, &Db) -> std::io::Result<()>,
    ) -> SnapPlan<'a> {
        SnapPlan {
            final_path: snap.to_path_buf(),
            tmp_path: snapshot_tmp(snap),
            write,
        }
    }

    /// 目录统计在拿不到锁时的「忙」JSON 必须与 Status 一样是合法骨架。
    #[test]
    fn busy_payloads_are_well_formed() {
        assert!(DIR_STATS_BUSY.contains("\"state\":\"busy\""), "{DIR_STATS_BUSY}");
        assert!(DIR_STATS_BUSY.contains("\"complete\":false"), "{DIR_STATS_BUSY}");
        assert!(DIR_STATS_BUSY.contains("\"truncated\":false"), "{DIR_STATS_BUSY}");
        assert!(DIR_STATS_BUSY.contains("\"items\":{}"), "{DIR_STATS_BUSY}");
        let s = status_busy_json();
        // 字段集合必须与正常状态一致（宿主只看 state 分流）。
        for key in ["state", "entries", "scanned", "dirs", "built_ms", "elapsed_ms",
                    "error", "dirty", "running", "enabled", "interval_min",
                    "auto_rebuild", "default_global", "max_results", "db_path"] {
            assert!(s.contains(&format!("\"{key}\":")), "busy 状态缺字段 {key}: {s}");
        }
        assert!(s.contains("\"state\":\"busy\""), "{s}");
    }

    /// 写者持有 `db` 写锁时，两个 UI 入口必须**立刻**返回 busy，绝不排队。
    ///
    /// 修前：`status_json` / `dir_stats_json` 走阻塞 `read()`。Windows 的
    /// `RwLock` 是写者优先，写者放开后立刻又抢回来 —— 读者会被**饿死**，
    /// 实测 120 s 都拿不到一次读锁（真机的「永久未响应」就是这个）。所以
    /// UI 侧跑在独立线程上，主线程用 `recv_timeout` 当看门狗：限时内没跑完
    /// 40 轮就**判失败**，而不是把测试进程挂死。
    #[test]
    fn ui_entry_points_never_block_behind_a_writer() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{mpsc, Arc};
        let rt = Arc::new(fresh_runtime());
        {
            let mut g = rt.db.write().expect("db write");
            *g = stress_db(20_000);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let rt = Arc::clone(&rt);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    // 模拟「扫描收尾发布快照 / 清空换索引 / 补建 path 倒排」。
                    let g = rt.db.write().expect("db write");
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    drop(g);
                }
            })
        };
        // 让写者先拿到写锁，UI 侧随后就撞在它身上。
        std::thread::sleep(std::time::Duration::from_millis(30));

        let (tx, rx) = mpsc::channel::<()>();
        let ui = {
            let rt = Arc::clone(&rt);
            std::thread::spawn(move || {
                let mut worst_status = std::time::Duration::ZERO;
                let mut worst_dir = std::time::Duration::ZERO;
                let mut busy = 0usize;
                // 40 轮 ≈ 覆盖 4 个完整的「写者持有 100 ms」窗口。
                for _ in 0..40 {
                    let t = Instant::now();
                    let js = status_json_with(&rt);
                    worst_status = worst_status.max(t.elapsed());
                    if js.contains("\"state\":\"busy\"") { busy += 1; }

                    let t = Instant::now();
                    let js = dir_stats_json_with(&rt, "stress/dir0000");
                    worst_dir = worst_dir.max(t.elapsed());
                    if js.contains("\"state\":\"busy\"") { busy += 1; }

                    // 每轮报一次进度：主线程据此判断 UI 有没有被锁住。
                    if tx.send(()).is_err() { break; }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                (worst_status, worst_dir, busy)
            })
        };

        // 看门狗：UI 线程的 40 轮必须在 5 s 内跑完。
        let budget = std::time::Duration::from_secs(5);
        let deadline = Instant::now() + budget;
        let mut rounds = 0usize;
        while rounds < 40 {
            let left = deadline.saturating_duration_since(Instant::now());
            if rx.recv_timeout(left).is_err() {
                stop.store(true, Ordering::Relaxed);
                panic!(
                    "UI 入口被 db 写锁挡住了：{budget:?} 内只完成 {rounds}/40 轮。\
                     真机上这就是「主窗口 Responding=False + 永久卡住」—— \
                     status_json / dir_stats_json 必须用 try_lock/try_read。");
            }
            rounds += 1;
        }
        let (worst_status, worst_dir, busy) = ui.join().expect("ui thread");
        stop.store(true, Ordering::Relaxed);
        writer.join().expect("writer thread");

        assert!(busy > 0, "写者一直占着写锁，UI 入口却没有报告 busy");
        // 20 ms 的界限远小于写者 100 ms 的持锁时间：真的阻塞了必然被抓到。
        assert!(worst_status < std::time::Duration::from_millis(20),
                "status_json 被写锁挡住了 {worst_status:?}：UI 线程会永久未响应");
        assert!(worst_dir < std::time::Duration::from_millis(20),
                "dir_stats_json 被写锁挡住了 {worst_dir:?}：UI 线程会永久未响应");
    }

    // 看门狗并发压测

    /// 看门狗总预算：超过它就让测试**失败**，绝不把进程挂死。
    const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(10);

    /// 压测线程的「当前步骤」标签（看门狗超时时打印）。
    const STRESS_STEPS: [&str; 12] = [
        "空闲",
        "status_json",
        "dir_stats_json",
        "query_json",
        "do_scan（真实扫描临时目录树）",
        "finish_scan（提交扫描结果）",
        "clear_with（清空）",
        "load_with（载入快照）",
        "set roots（改索引范围）",
        "rebuild（do_scan + finish_scan）",
        "clear_with（范围变更后立刻清空）",
        "空闲",
    ];

    fn stress_step_name(i: usize) -> &'static str {
        STRESS_STEPS.get(i).copied().unwrap_or("未知步骤")
    }

    /// 看门狗：`deadline` 之前必须收到 `want` 条心跳，否则 panic 并报出
    /// 每条线程停在哪一步。这样死锁表现为「测试失败 + 定位信息」，而不是
    /// 把 `cargo test` 永久挂住。
    fn watchdog_wait(
        rx: &std::sync::mpsc::Receiver<u8>,
        want: usize,
        deadline: Instant,
        steps: [&std::sync::atomic::AtomicUsize; 3],
        names: [&str; 3],
    ) {
        use std::sync::mpsc::RecvTimeoutError;
        for _ in 0..want {
            let left = deadline.saturating_duration_since(Instant::now());
            if let Err(e) = rx.recv_timeout(left) {
                let at: Vec<String> = steps.iter().zip(names.iter())
                    .map(|(s, n)| format!(
                        "{n} 停在「{}」", stress_step_name(s.load(Ordering::Relaxed))))
                    .collect();
                let why = match e {
                    RecvTimeoutError::Timeout => "超时",
                    RecvTimeoutError::Disconnected => "心跳通道已断开",
                };
                panic!("看门狗{why}（预算 {WATCHDOG:?}）：疑似死锁 —— {}",
                       at.join(" / "));
            }
        }
    }

    /// 建一棵小目录树（真实 `do_scan` 用），返回根路径。
    fn stress_tree(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "zenfile-idx-tree-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in 0..12 {
            let sub = root.join(format!("d{d:02}"));
            fs::create_dir_all(&sub).expect("create stress dir");
            for f in 0..10 {
                let _ = fs::write(sub.join(format!("f{d:02}_{f:02}.txt")), b"x");
            }
        }
        root
    }

    /// **看门狗并发压测**：UI 轮询 / 查询 / 真实扫描 + 收尾 / 清空 + 载入
    /// 四条线程同时跑，超过 [`WATCHDOG`] 没结束就失败并打印定位信息。
    ///
    /// 覆盖的真实交错（真机「扫描进行中点清空」一秒钟内就会同时出现）：
    ///   * A：`status_json`（500 ms）+ `dir_stats_json`（700 ms）—— UI 线程；
    ///   * B：`query_json`（搜索框击键）；
    ///   * C：`do_scan` 真实扫描临时目录树 + `finish_scan` 提交（扫描线程）；
    ///   * 主线程：`clear_with`（点「清空索引」）、`finish_scan` 提交后立刻
    ///     `clear_with`、`load_with` 载入快照。
    #[test]
    fn watchdog_stress_status_query_scan_clear() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::sync::{mpsc, Arc};

        // `do_scan` 需要 `&'static Runtime`（生产里就是全局单例）；测试里
        // 故意 leak 一个隔离的运行时，绝不碰全局 RT。
        let rt: &'static Runtime = Box::leak(Box::new(fresh_runtime()));
        {
            let mut g = rt.db.write().expect("db write");
            *g = stress_db(20_000);
        }
        let snap = tmp_snapshot("stress");
        let tree = stress_tree("stress");
        let cfg = Config { roots: vec![tree.clone()], ..Config::default() };

        let stop = Arc::new(AtomicBool::new(false));
        let step_a = Arc::new(AtomicUsize::new(0));
        let step_b = Arc::new(AtomicUsize::new(0));
        let step_c = Arc::new(AtomicUsize::new(0));
        let (hb, hb_rx) = mpsc::channel::<u8>();
        let (done, done_rx) = mpsc::channel::<u8>();
        let deadline = Instant::now() + WATCHDOG;

        // A：UI 线程的两个轮询入口。
        let a = spawn_ui_poll(rt, &stop, &step_a, &hb, &done, 0);
        let b = spawn_query_thread(rt, &stop, &step_b, &hb, &done);
        let c = spawn_scan_thread(rt, &stop, &step_c, &hb, &done, cfg, snap.clone());

        let names = ["线程A/UI轮询", "线程B/查询", "线程C/扫描"];
        let steps = [&*step_a, &*step_b, &*step_c];
        let rounds = run_status_stress_rounds(rt, &snap, &hb_rx, deadline, steps, names);
        assert_eq!(rounds, 6);

        stop.store(true, Ordering::Relaxed);
        // 三条线程都必须自己退出（同样有看门狗，不会 join 挂死）。
        watchdog_wait(&done_rx, 3, deadline, steps, names);
        a.join().expect("线程 A 退出");
        b.join().expect("线程 B 退出");
        c.join().expect("线程 C 退出");

        // 收尾：再清一次，断言「清空后索引与快照都真的空了」——
        // 任何「扫描把快照写回来」的路径都会在这里被抓住。
        clear_with(rt, &snap);
        assert_eq!(entries_of(rt), 0, "清空后内存索引必须为空");
        assert!(!snap.exists(), "清空后快照必须被删除");
        assert!(!snapshot_tmp(&snap).exists(), "临时文件不得残留");
        let _ = fs::remove_dir_all(&tree);
    }

    /// **真机「移除索引范围」路径的并发压测**：改 `roots` → 立刻重建（扫描
    /// 线程启动）→ 立刻清空，三步连发，同时 UI 线程照常轮询。
    ///
    /// 真机上（2026-11-30）这条路径整窗冻死；插桩 trace 最终证明真正的自锁
    /// 在 UI 线程的 egui `Context` 上（见 `zf-shell::ui::index_clear_click`），
    /// 插件侧并没有成环。这个测试因此守的是**插件侧契约**：
    ///   * `roots` 变更 + 立刻 rebuild + 立刻 clear 与 `status_json` /
    ///     `dir_stats_json` 任意交错，都必须在 [`WATCHDOG`] 内收敛；
    ///   * 每个阶段都要能"往前动"（心跳为空即判死锁），死锁会以
    ///     「测试失败 + 谁停在哪一步」的形式报出来，而不是挂住 CI；
    ///   * 全部线程退出后再清一次，内存索引必须为 0 条、快照与临时文件都不存在。
    #[test]
    fn watchdog_stress_roots_change_rebuild_then_clear() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::{mpsc, Arc};

        let rt: &'static Runtime = Box::leak(Box::new(fresh_runtime()));
        let tree_a = stress_tree("roots-a");
        let tree_b = stress_tree("roots-b");
        let snap = tmp_snapshot("roots-rebuild-clear");

        let stop = Arc::new(AtomicBool::new(false));
        let step_ui = Arc::new(AtomicUsize::new(0));
        let step_scan = Arc::new(AtomicUsize::new(0));
        let step_main = Arc::new(AtomicUsize::new(0));
        let (hb, hb_rx) = mpsc::channel::<u8>();
        let (done, done_rx) = mpsc::channel::<u8>();
        let deadline = Instant::now() + WATCHDOG;

        // UI 线程：`status_json`（真机 500 ms）+ `dir_stats_json`（700 ms）。
        // 这里压到 5 ms 一次，把交错密度放大两个数量级。
        let ui_t = spawn_ui_poll(rt, &stop, &step_ui, &hb, &done, 5);
        // 扫描线程：`rebuild()` 起的那条（`do_scan` + `finish_scan`）。
        let scan_t = spawn_roots_scan_thread(
            rt, &stop, &step_scan, &hb, &done,
            vec![tree_a.clone(), tree_b.clone()], snap.with_extension("scan.bin"));

        let steps = [&*step_ui, &*step_scan, &*step_main];
        let names = ["UI轮询", "并发扫描", "主线程 roots→rebuild→clear"];
        let write = |p: &std::path::Path, db: &Db| save_to(p, db);
        let plan = test_plan(&snap, &write);

        let mut roots_flip = false;
        for _ in 0..6 {
            // ① 改索引范围（真机「移除」= 写 roots）
            step_main.store(8, Ordering::Relaxed);
            roots_flip = !roots_flip;
            let roots: Vec<PathBuf> = if roots_flip {
                vec![tree_a.clone(), tree_b.clone()]
            } else {
                vec![tree_a.clone()]
            };
            if let Ok(mut c) = rt.cfg.lock() { c.roots = roots.clone(); }
            watchdog_wait(&hb_rx, 2, deadline, steps, names);

            // ② 立刻重建：`rebuild()` 做的就是在扫描线程里 do_scan + finish_scan
            step_main.store(9, Ordering::Relaxed);
            let cfg = Config { roots, max_depth: 2, ..Config::default() };
            let gen = rt.clear_gen.load(Ordering::SeqCst);
            let res = do_scan(&cfg, rt);
            let _ = finish_scan(rt, res, gen, &plan);
            watchdog_wait(&hb_rx, 2, deadline, steps, names);

            // ③ 立刻清空（真机里就是同一秒内点「清空索引」）
            step_main.store(10, Ordering::Relaxed);
            clear_with(rt, &snap);
            watchdog_wait(&hb_rx, 2, deadline, steps, names);
        }

        stop.store(true, Ordering::Relaxed);
        watchdog_wait(&done_rx, 2, deadline, steps, names);
        ui_t.join().expect("UI 线程退出");
        scan_t.join().expect("扫描线程退出");

        // 收尾：并发扫描可能在上一步之后才提交，这里再清一次再断言 ——
        // 「清空被扫描写回来」的路径会在这里暴露。
        clear_with(rt, &snap);
        assert_eq!(entries_of(rt), 0, "清空后内存索引必须为空");
        assert!(!snap.exists(), "清空后快照必须被删除");
        assert!(!snapshot_tmp(&snap).exists(), "临时文件不得残留");
        let _ = fs::remove_dir_all(&tree_a);
        let _ = fs::remove_dir_all(&tree_b);
    }

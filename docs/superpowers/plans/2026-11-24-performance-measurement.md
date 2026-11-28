# 性能测量与优化 实现计划（子项目 1）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 先建立可复现的性能基线（启动/唤起/传输/帧率），再依据基线数据逐项消除已定位的瓶颈，每项改动都给出前后对照数字。

**Architecture:** 阶段一只新增一个隔离的测量模块（`bench.rs`）和一个 `--bench` 入口，不改变任何既有行为；测量结果写结构化 JSON。阶段二按基线结论对 `ops.rs` 的三个候选点分别做最小改动，每项独立可回滚。

**Tech Stack:** Rust 2021 / eframe+egui / windows-sys 0.59 / serde_json（已在锁内）

**Spec:** `docs/superpowers/specs/2026-11-24-performance-usb-cloud-design.md`

## Global Constraints

- 构建目录只认 `C:\Users\Administrator\Desktop\project\ZenFile\dist\ZenFile`，任何其他构建目录一律禁止。
- `<workspace>/target` 绝对不许存在。cargo 中间产物固定由 `.cargo/config.toml` 指向 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target`；禁止改回相对路径、禁止 `CARGO_TARGET_DIR`/`--target-dir` 覆盖。
- 界面操作验证只用桌面操作技能（真实鼠标键盘），不用脚本模拟点击/按键。只读手段（日志、`GetWindowRect` 采样、帧诊断）仅用于取证。
- 无 git/jj 仓库：本仓库**不是** git 仓库，因此计划中的"提交"步骤改为"备份到 `_backup/` 并记录 md5"。每个任务开始前先把要改的文件备份。
- 不得编造测量数字。任何"实测"必须对应真实执行输出的读数，并注明介质与状态。
- 每个任务结束前 `cargo check` 必须绿；涉及测试的任务 `cargo test` 必须绿。

---

## 文件结构

| 文件 | 职责 |
| --- | --- |
| `crates/zf-shell/src/bench.rs`（新建） | 全部测量逻辑：计时打点、吞吐测量、结果序列化。仅由 `--bench` 入口调用，正常启动不加载任何代码路径。 |
| `crates/zf-shell/src/lib.rs`（修改） | 在 `run()` 的参数分支里加 `--bench` 早返回；在启动路径插入 `bench::mark()` 打点。 |
| `crates/zf-shell/src/app.rs`（修改） | 首帧 present 处插入 `bench::mark("first_frame")` 打点。 |
| `crates/zf-shell/src/ops.rs`（修改） | 阶段二：`submit()` 采样挪到 worker；进度回调节流；策略分桶纳入介质类型。 |
| `crates/zf-shell/src/pickagent.rs`（修改） | 在 `open_zenfile()` 处插入 `bench::mark("hook_fire")` 打点。 |
| `docs/performance.md`（修改） | 新增「实测基线」章节，记录每次测量的日期/机器/介质/数值。 |

---

## 阶段一：测量（不改行为）

### Task 1: 测量模块骨架 + 打点 API

**Files:**
- Create: `crates/zf-shell/src/bench.rs`
- Modify: `crates/zf-shell/src/lib.rs`（加 `mod bench;`）

**Interfaces:**
- Produces:
  - `pub fn enabled() -> bool` — `ZF_BENCH=1` 时为 true
  - `pub fn mark(stage: &'static str)` — 记录一个打点；未启用时为零开销空操作
  - `pub fn reset()` — 清空本次打点序列（新一次启动前调用）
  - `pub fn dump_to(path: &std::path::Path) -> std::io::Result<()>` — 把打点序列写成 JSON

- [ ] **Step 1: 备份要改的文件**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
mkdir -p _backup/bench-20261124
cp crates/zf-shell/src/lib.rs _backup/bench-20261124/lib.rs.before
md5sum crates/zf-shell/src/lib.rs
```

- [ ] **Step 2: 写失败的测试**

在 `crates/zf-shell/src/bench.rs` 底部建测试模块：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default() {
        std::env::remove_var("ZF_BENCH");
        assert!(!enabled());
    }

    #[test]
    fn marks_are_recorded_in_order() {
        std::env::set_var("ZF_BENCH", "1");
        reset();
        mark("a");
        mark("b");
        let snap = snapshot();
        let names: Vec<&str> = snap.iter().map(|m| m.stage).collect();
        assert_eq!(names, vec!["a", "b"]);
        std::env::remove_var("ZF_BENCH");
    }

    #[test]
    fn offsets_are_monotonic() {
        std::env::set_var("ZF_BENCH", "1");
        reset();
        mark("first");
        std::thread::sleep(std::time::Duration::from_millis(5));
        mark("second");
        let snap = snapshot();
        assert!(snap[1].us >= snap[0].us, "later mark must not go backwards");
        std::env::remove_var("ZF_BENCH");
    }
}
```

- [ ] **Step 3: 运行测试确认失败**

Run: `cargo test -p zf-shell bench:: 2>&1 | tail -20`
Expected: 编译失败，`enabled`/`mark`/`reset`/`snapshot` 未定义。

- [ ] **Step 4: 实现最小骨架**

```rust
//! 性能测量打点。仅 `ZF_BENCH=1` 时记录；正常运行为零开销空操作。
//!
//! 打点是「相对进程起点」的微秒偏移：进程一启动就记下 `T0`，之后每个
//! `mark` 存 `T0.elapsed()`。这样跨进程（代理 → 主窗口）的耗时可以直接
//! 相减，不需要在两个进程间同步时钟。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[derive(serde::Serialize)]
pub struct Mark {
    pub stage: &'static str,
    pub us: u64,
}

static ENABLED: OnceLock<bool> = OnceLock::new();
static T0: OnceLock<Instant> = OnceLock::new();
static MARKS: Mutex<Vec<Mark>> = Mutex::new(Vec::new());

pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| std::env::var("ZF_BENCH").ok().as_deref() == Some("1"))
}

fn t0() -> Instant {
    *T0.get_or_init(Instant::now)
}

pub fn mark(stage: &'static str) {
    if !enabled() { return; }
    let us = t0().elapsed().as_micros() as u64;
    if let Ok(mut g) = MARKS.lock() { g.push(Mark { stage, us }); }
}

pub fn reset() {
    if let Ok(mut g) = MARKS.lock() { g.clear(); }
}

pub fn snapshot() -> Vec<Mark> {
    MARKS.lock().map(|g| g.iter().map(|m| Mark { stage: m.stage, us: m.us }).collect())
        .unwrap_or_default()
}

pub fn dump_to(path: &std::path::Path) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(&snapshot())
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    std::fs::write(path, json)
}
```

在 `crates/zf-shell/src/lib.rs` 的模块声明区加：

```rust
mod bench;
```

- [ ] **Step 5: 运行测试确认通过**

Run: `cargo test -p zf-shell bench:: 2>&1 | tail -20`
Expected: 3 passed

- [ ] **Step 6: `cargo check` + 备份存档**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/bench.rs _backup/bench-20261124/bench.rs.after-task1
```

---

### Task 2: `--bench` 入口与冷启动打点

**Files:**
- Modify: `crates/zf-shell/src/lib.rs`（`run()` 参数分支 + 启动打点）
- Modify: `crates/zf-shell/src/app.rs`（首帧打点）

**Interfaces:**
- Consumes: `bench::mark`、`bench::dump_to`
- Produces: 启动链路打点 `process_start` / `single_instance` / `dll_loaded` / `state_loaded` / `fonts_loaded` / `app_constructed` / `first_frame`

- [ ] **Step 1: 备份**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cp crates/zf-shell/src/lib.rs _backup/bench-20261124/lib.rs.before-task2
cp crates/zf-shell/src/app.rs _backup/bench-20261124/app.rs.before-task2
md5sum crates/zf-shell/src/lib.rs crates/zf-shell/src/app.rs
```

- [ ] **Step 2: 在 `run()` 最开头加打点**

在 `crates/zf-shell/src/lib.rs` 的 `fn run()` 第一行（panic hook 之前）插入：

```rust
    bench::mark("process_start");
```

- [ ] **Step 3: 在各关键节点插打点**

按现有顺序插入（位置见 `lib.rs:184/196/206/282/283`）：

```rust
    // 单实例互斥之后
    bench::mark("single_instance");
    // core+plugins DLL 急切加载之后
    bench::mark("dll_loaded");
    // state.json 读取之后
    bench::mark("state_loaded");
    // 字体加载之后
    bench::mark("fonts_loaded");
    // App::new 之后
    bench::mark("app_constructed");
```

- [ ] **Step 4: 首帧 present 后打点并落盘**

在 `crates/zf-shell/src/app.rs` 的 `update()` 里，找到第一次真正绘制完成的位置（帧诊断 `FRAME_DIAG_ACC` 累加之后即可），插入一次性打点：

```rust
    // 首帧 present 之后落盘，之后不再重复。
    {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            crate::bench::mark("first_frame");
            if crate::bench::enabled() {
                let p = std::env::temp_dir().join("zenfile-bench-startup.json");
                let _ = crate::bench::dump_to(&p);
            }
        });
    }
```

- [ ] **Step 5: 加 `--bench` 早返回分支**

在 `lib.rs::run()` 的参数分支区（`--diagnose` 附近）插入：

```rust
    // 性能基准模式：正常启动流程照跑，但首帧后落盘打点并退出。
    let bench_mode = args.iter().any(|a| a == "--bench");
```

`bench_mode` 用于 Step 6 的自动退出。在首帧打点落盘之后加：

```rust
            if bench_mode {
                // 首帧已落盘；再跑 1 秒让窗口稳定后退出，避免残留进程。
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    std::process::exit(0);
                });
            }
```

注意：`bench_mode` 需要能被闭包捕获，实现时把它传进 `App` 或用 `static AtomicBool`；以 `static BENCH_MODE: AtomicBool` 最简：

```rust
static BENCH_MODE: AtomicBool = AtomicBool::new(false);
```

在 `run()` 里 `BENCH_MODE.store(bench_mode, Ordering::Relaxed);`，`update()` 里读它。

- [ ] **Step 6: 手动跑一次确认能产出 JSON**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cargo build --release -p zf-shell 2>&1 | tail -3
```

（构建产物在 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target/release/`，由 `.cargo/config.toml` 固定。）

启动一次并检查落盘（此步不操作界面，只启动后等待自动退出）：

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile/dist/ZenFile"
ZF_BENCH=1 ./ZenFile.exe --detached --bench &
sleep 6
cat "$TEMP/zenfile-bench-startup.json"
```

Expected: JSON 数组，含 7 个打点，`us` 单调递增。

- [ ] **Step 7: `cargo check` 绿 + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/lib.rs _backup/bench-20261124/lib.rs.after-task2
cp crates/zf-shell/src/app.rs _backup/bench-20261124/app.rs.after-task2
```

---

### Task 3: Win+E 唤起链路打点

**Files:**
- Modify: `crates/zf-shell/src/pickagent.rs`（`open_zenfile()` 打点）

**Interfaces:**
- Produces: 代理进程侧打点 `hook_fire`；与主窗口侧 `process_start` 相减得到「按键→进程创建」耗时

- [ ] **Step 1: 备份**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cp crates/zf-shell/src/pickagent.rs _backup/bench-20261124/pickagent.rs.before-task3
md5sum crates/zf-shell/src/pickagent.rs
```

- [ ] **Step 2: 在 `open_zenfile()` 打点并落盘**

修改 `pickagent.rs` 的 `open_zenfile()`：

```rust
fn open_zenfile() {
    if let Ok(exe) = std::env::current_exe() {
        // 代理侧时间戳写进子进程环境变量，主窗口把它作为基准点。
        // 两个进程时钟不同源，只能靠「绝对 Unix 纳秒」对齐。
        let fired_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut c = Command::new(exe);
        c.arg("--detached");
        c.env("ZENFILE_HOOK_FIRED_NS", fired_ns.to_string());
        let _ = c.spawn();
    }
}
```

- [ ] **Step 3: 主窗口读取该环境变量并算端到端**

在 `crates/zf-shell/src/lib.rs::run()` 的 `bench::mark("process_start")` 之前插入：

```rust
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
```

在 `bench.rs` 加：

```rust
#[derive(serde::Serialize)]
pub struct Gap { pub stage: &'static str, pub us: u64 }

static GAPS: Mutex<Vec<Gap>> = Mutex::new(Vec::new());

pub fn record_gap(stage: &'static str, us: u64) {
    if !enabled() { return; }
    if let Ok(mut g) = GAPS.lock() { g.push(Gap { stage, us }); }
}

pub fn gap_snapshot() -> Vec<Gap> {
    GAPS.lock().map(|g| g.iter().map(|x| Gap { stage: x.stage, us: x.us }).collect())
        .unwrap_or_default()
}
```

并把 `dump_to` 改为同时输出 marks 与 gaps：

```rust
pub fn dump_to(path: &std::path::Path) -> std::io::Result<()> {
    #[derive(serde::Serialize)]
    struct Out { marks: Vec<Mark>, gaps: Vec<Gap> }
    let out = Out { marks: snapshot(), gaps: gap_snapshot() };
    let json = serde_json::to_string_pretty(&out)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    std::fs::write(path, json)
}
```

⚠ 这一步会改变 `dump_to` 的输出结构，Task 2 的 Step 6 期望值随之变成含 `marks` 与 `gaps` 的对象。同步更新该步的期望描述。

- [ ] **Step 4: 加测试**

在 `bench.rs` 测试模块追加：

```rust
    #[test]
    fn gaps_are_recorded() {
        std::env::set_var("ZF_BENCH", "1");
        record_gap("hook_to_process", 1234);
        let g = gap_snapshot();
        assert!(g.iter().any(|x| x.stage == "hook_to_process" && x.us == 1234));
        std::env::remove_var("ZF_BENCH");
    }
```

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell bench:: 2>&1 | tail -20`
Expected: 4 passed

- [ ] **Step 6: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/pickagent.rs _backup/bench-20261124/pickagent.rs.after-task3
cp crates/zf-shell/src/bench.rs _backup/bench-20261124/bench.rs.after-task3
```

---

### Task 4: 传输吞吐测量（纯函数 + 真机脚本）

**Files:**
- Modify: `crates/zf-shell/src/bench.rs`（新增吞吐测量函数）

**Interfaces:**
- Produces:
  - `pub struct Throughput { pub label: String, pub bytes: u64, pub ms: u64, pub files: u64 }`
  - `pub fn measure_copy(src: &Path, dst_dir: &Path, kind: ThroughputKind) -> std::io::Result<Throughput>` — 用现有 `ops::fast_copy` 路径复制并计时
  - `pub enum ThroughputKind { SingleLarge, ManySmall }`

- [ ] **Step 1: 备份**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cp crates/zf-shell/src/bench.rs _backup/bench-20261124/bench.rs.before-task4
md5sum crates/zf-shell/src/bench.rs
```

- [ ] **Step 2: 写失败测试（用临时目录，小规模）**

在 `bench.rs` 测试模块追加：

```rust
    #[test]
    fn throughput_reports_nonzero_bytes() {
        let base = std::env::temp_dir().join(format!("zf-bench-{}", std::process::id()));
        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();
        let f = src_dir.join("one.bin");
        std::fs::write(&f, vec![7u8; 2 * 1024 * 1024]).unwrap();
        let t = measure_copy(&f, &dst_dir, ThroughputKind::SingleLarge).unwrap();
        assert_eq!(t.bytes, 2 * 1024 * 1024);
        assert!(t.files == 1);
        assert!(dst_dir.join("one.bin").exists(), "copy must land");
        let _ = std::fs::remove_dir_all(&base);
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell throughput_reports 2>&1 | tail -15`
Expected: 编译失败，`measure_copy`/`ThroughputKind` 未定义。

- [ ] **Step 4: 实现**

```rust
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub enum ThroughputKind { SingleLarge, ManySmall }

#[derive(serde::Serialize)]
pub struct Throughput {
    pub label: String,
    pub bytes: u64,
    pub ms: u64,
    pub files: u64,
}

/// 走与产品一致的复制路径（`ops` 的 CopyFileExW 快路径），只计时不记进度。
pub fn measure_copy(src: &Path, dst_dir: &Path, kind: ThroughputKind) -> std::io::Result<Throughput> {
    let started = Instant::now();
    let mut bytes = 0u64;
    let mut files = 0u64;
    match kind {
        ThroughputKind::SingleLarge => {
            let name = src.file_name().unwrap_or_default();
            let to = dst_dir.join(name);
            std::fs::copy(src, &to)?;
            bytes = std::fs::metadata(&to)?.len();
            files = 1;
        }
        ThroughputKind::ManySmall => {
            for e in std::fs::read_dir(src)? {
                let e = e?;
                if !e.file_type()?.is_file() { continue; }
                let to = dst_dir.join(e.file_name());
                std::fs::copy(e.path(), &to)?;
                bytes += std::fs::metadata(&to)?.len();
                files += 1;
            }
        }
    }
    let ms = started.elapsed().as_millis() as u64;
    Ok(Throughput {
        label: format!("{kind:?}"),
        bytes, ms: ms.max(1), files,
    })
}
```

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell throughput_reports 2>&1 | tail -15`
Expected: 1 passed

- [ ] **Step 6: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/bench.rs _backup/bench-20261124/bench.rs.after-task4
```

---

### Task 5: `--bench-transfer` 命令行入口 + 基线落盘

**Files:**
- Modify: `crates/zf-shell/src/lib.rs`（新增 `--bench-transfer` 分支）
- Modify: `docs/performance.md`（新增实测基线段）

**Interfaces:**
- Consumes: `bench::measure_copy`
- Produces: `%TEMP%\zenfile-bench-transfer.json`

- [ ] **Step 1: 备份**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cp crates/zf-shell/src/lib.rs _backup/bench-20261124/lib.rs.before-task5
cp docs/performance.md _backup/bench-20261124/performance.md.before-task5
md5sum crates/zf-shell/src/lib.rs docs/performance.md
```

- [ ] **Step 2: 加命令行分支**

在 `lib.rs::run()` 的参数分支区（早于 eframe 初始化，`--agent` 之后）插入：

```rust
    // 传输吞吐基准：`--bench-transfer <src> <dst>`，跑完打印 JSON 并退出。
    if let Some(i) = args.iter().position(|a| a == "--bench-transfer") {
        let src = args.get(i + 1).map(std::path::PathBuf::from);
        let dst = args.get(i + 2).map(std::path::PathBuf::from);
        if let (Some(src), Some(dst)) = (src, dst) {
            let kind = if src.is_dir() {
                crate::bench::ThroughputKind::ManySmall
            } else {
                crate::bench::ThroughputKind::SingleLarge
            };
            let t = crate::bench::measure_copy(&src, &dst, kind);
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
```

- [ ] **Step 3: 手工跑三种介质（需要你配合准备介质）**

同盘（SSD→SSD 不同目录）：

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile/dist/ZenFile"
./ZenFile.exe --bench-transfer "C:/Users/Administrator/Desktop/project/ZenFile/Cargo.lock" "D:/zf-bench-dst"
cat "$TEMP/zenfile-bench-transfer.json"
```

跨盘（C: → D:）与 U 盘（→ U 盘盘符）同样各跑一次，命令只改目标路径。

⚠ 这一步必须由用户确认目标路径可写、且不要指向已有数据目录。**未得到确认前不执行写盘测量。**

- [ ] **Step 4: 把实测结果写进 `docs/performance.md`**

在 `docs/performance.md` 末尾新增章节，格式固定：

```markdown
## 实测基线（2026-11-24）

> 以下为真机实测，测量日期 2026-11-24，机器：AMD 平台，系统盘 NVMe（Great Wall GW3300 1TB / Acer SSD N7000 1TB）。
> 测量工具：`ZenFile.exe --bench-transfer`（走产品同一条 CopyFileExW 快路径）。

| 场景 | 字节 | 耗时 ms | 文件数 | 吞吐 MB/s |
| --- | --- | --- | --- | --- |
| 待填 | | | | |

启动打点（`ZF_BENCH=1`，单位 µs，相对进程起点）：

| 阶段 | µs |
| --- | --- |
| process_start | |
| single_instance | |
| dll_loaded | |
| state_loaded | |
| fonts_loaded | |
| app_constructed | |
| first_frame | |

Win+E 唤起（`hook_to_process`，µs）：待测
```

数字**只能**来自 Step 3 与 Task 2 Step 6 的真实输出，不得估算。

- [ ] **Step 5: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/lib.rs _backup/bench-20261124/lib.rs.after-task5
cp docs/performance.md _backup/bench-20261124/performance.md.after-task5
```

---

### Task 6: 阶段一收口 —— 基线评审

**Files:** 无代码改动

- [ ] **Step 1: 汇总基线**

把 Task 2 / 3 / 5 的所有真实读数整理成一张对照表，标明每项是「实测」还是「未测」。

- [ ] **Step 2: 向用户报告并等待确认**

报告内容必须包含：启动各段耗时占比、传输吞吐（同盘/跨盘/U盘）、Win+E 端到端。明确哪些数字缺失、缺的原因（如无 U 盘）。

**阶段二的三项候选改动，只有在基线数据支持时才动手。** 未确认前不进入阶段二。

---

## 阶段二：按基线改（每项独立，需基线确认后才执行）

> 以下三项均**不预设收益**。执行前必须先在 `docs/performance.md` 基线章节找到对应证据；无证据则该候选不做，并记录「实测无收益」。

### Task 7: `submit()` 的 UI 线程采样挪进 worker

**Files:**
- Modify: `crates/zf-shell/src/ops.rs:377-397`（`submit`）
- Modify: `crates/zf-shell/src/ops.rs:1403-1410`（既有测试 `directories_never_submit_a_zero_item_queue`，**必须同步改**，否则本任务后 `cargo test` 必红）
- Modify: `crates/zf-shell/src/ui/dialogs.rs:2466`（`total == 0` 时的文案）
- Test: `crates/zf-shell/src/ops.rs`（`mod tests`）

**Interfaces:**
- Consumes: 现有 `Pending` 结构
- Produces: `Pending.total` 允许为 0（表示"未知，worker 统计中"），`Progress.total_live` 负责纠正

**已核实的显示链路（实现者无需再查）：**
- `OpSnap.total` 取的是 `Progress::effective_total()`（`dialogs.rs:3491`），而 `effective_total()` = `total_live.max(total)`（`ops.rs:307`）⇒ `total=0` 时显示值来自 worker 累加的 `total_live`，**进度条本身不会除零**。
- `Progress::fraction()` 已有 `t == 0` 分支（`ops.rs:311-315`）：未完成返回 0.0，已完成返回 1.0。
- 唯一需要改的是**文字**：`dialogs.rs:2466` 的 `format!("正在处理 {}/{} · {}", pr.done, pr.total, pr.last)`，在 `pr.total == 0 && !pr.finished` 时会显示「正在处理 0/0」。

- [ ] **Step 1: 备份**

```bash
cd "C:/Users/Administrator/Desktop/project/ZenFile"
cp crates/zf-shell/src/ops.rs _backup/bench-20261124/ops.rs.before-task7
md5sum crates/zf-shell/src/ops.rs
```

- [ ] **Step 2: 写失败测试**

在 `ops.rs` 的 `mod tests` 追加：

```rust
    #[test]
    fn submit_does_not_stat_on_ui_thread() {
        // 提交一个不存在的路径：旧实现会在 UI 线程 metadata 并退回 4096 兜底；
        // 新实现不读盘，total 先记 0，由 worker 纠正。
        let mut q = OpQueue::new();
        let ghost = std::env::temp_dir().join("zf-definitely-missing-xyz");
        q.submit(OpKind::Copy, vec![ghost], None);
        let job = q.pending.front().expect("queued");
        assert_eq!(job.total, 0, "UI thread must not pre-stat; total stays unknown");
        assert_eq!(job.files, 1);
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell submit_does_not_stat 2>&1 | tail -15`
Expected: FAIL，`total` 为 4096 而非 0。

- [ ] **Step 4: 实现**

把 `ops.rs:383-399` 的采样块替换为：

```rust
        // UI 线程不做任何 stat：20 000 个选中项在休眠盘/网络盘上逐个
        // metadata 会把窗口冻住，而这时传输还没开始。total 先记 0 表示
        // 「未知」，worker 走目录时用 Progress::total_live 纠正，UI 一帧内切换。
        let total = 0u64;
        let files = sources.len();
```

并删除 `const SAMPLE: usize = 64;` 及其循环。

- [ ] **Step 5: 同步更新既有测试（不做这步，`cargo test` 必红）**

把 `ops.rs:1403-1410` 的测试改为断言新语义：

```rust
    #[test]
    fn directories_never_submit_a_zero_item_queue() {
        let mut q = OpQueue::new();
        q.submit(OpKind::Copy, vec![std::env::temp_dir()], None);
        let job = q.pending.front().expect("job queued");
        // UI 线程不再预统计字节：total 恒为 0，由 worker 用 total_live 纠正。
        // 这里盯的是「条目数」不为零，以及 total_bytes 与 total 保持一致。
        assert_eq!(job.total, 0, "byte total is unknown until the worker walks");
        assert_eq!(job.total_bytes, job.total, "totals stay in sync");
        assert_eq!(job.files, 1, "file count must be non-zero");
    }
```

- [ ] **Step 6: 修 `total == 0` 期间的文案**

把 `crates/zf-shell/src/ui/dialogs.rs:2466` 的

```rust
        format!("正在处理 {}/{} · {}", pr.done, pr.total, pr.last)
```

改为

```rust
        if pr.total == 0 && !pr.finished {
            format!("正在统计… · {}", pr.last)
        } else {
            format!("正在处理 {}/{} · {}", pr.done, pr.total, pr.last)
        }
```

（若该 `format!` 在 `if/else` 分支里，按其实际上下文把整条表达式换成分支。）

- [ ] **Step 7: 跑新测试 + 全量测试**

Run: `cargo test -p zf-shell submit_does_not_stat 2>&1 | tail -15`
Expected: PASS

Run: `cargo test -p zf-shell 2>&1 | tail -20`
Expected: 全绿（含被改写的 `directories_never_submit_a_zero_item_queue`，既有 419+ 测试不得回归）

- [ ] **Step 8: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/ops.rs _backup/bench-20261124/ops.rs.after-task7
cp crates/zf-shell/src/ui/dialogs.rs _backup/bench-20261124/dialogs.rs.after-task7
```

---

### Task 7 的备份补充

Step 1 的备份命令需同时备份 `dialogs.rs`：

```bash
cp crates/zf-shell/src/ui/dialogs.rs _backup/bench-20261124/dialogs.rs.before-task7
md5sum crates/zf-shell/src/ui/dialogs.rs
```

---

### Task 8: 进度回调节流

**Files:**
- Modify: `crates/zf-shell/src/ops.rs:701-737`（`on_progress`）
- Test: `crates/zf-shell/src/ops.rs`

**Interfaces:**
- Produces: `Ctx` 增加 `last_flush: Cell<Instant>` 与 `local: Cell<u64>`；共享原子量按 ~16ms 窗口更新

- [ ] **Step 1: 备份**

```bash
cp crates/zf-shell/src/ops.rs _backup/bench-20261124/ops.rs.before-task8
```

- [ ] **Step 2: 写失败测试（可测的纯逻辑）**

把节流窗口抽成纯函数以便测试。在 `ops.rs` 非测试区加：

```rust
/// 距上次刷新不足 `window` 就不写共享原子量。纯函数便于测试。
pub(crate) fn should_flush(last: Instant, now: Instant, window: Duration) -> bool {
    now.duration_since(last) >= window
}
```

测试：

```rust
    #[test]
    fn flush_respects_window() {
        let t = Instant::now();
        assert!(!should_flush(t, t + Duration::from_millis(5), Duration::from_millis(16)));
        assert!(should_flush(t, t + Duration::from_millis(16), Duration::from_millis(16)));
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell flush_respects 2>&1 | tail -15`
Expected: 编译失败，`should_flush` 未定义。

- [ ] **Step 4: 实现节流**

在 `Ctx` 加字段（`ops.rs:693-699`）：

```rust
        local: AtomicU64,          // 本 worker 自上次 flush 起的增量
        last_flush_ms: AtomicU64,  // 距 started 的毫秒，用作时间窗基准
```

`on_progress` 的累加段（`ops.rs:728-735`）改为：

```rust
        if callback_reason == REASON_CHUNK_FINISHED || callback_reason == REASON_STREAM_SWITCH {
            let transferred = total_bytes_transferred.max(0) as u64;
            let prev = ctx.committed.load(Ordering::Relaxed);
            if transferred > prev {
                let delta = transferred - prev;
                ctx.committed.store(transferred, Ordering::Relaxed);
                ctx.local.fetch_add(delta, Ordering::Relaxed);
                let now_ms = p.started.elapsed().as_millis() as u64;
                let last = ctx.last_flush_ms.load(Ordering::Relaxed);
                if now_ms.saturating_sub(last) >= 16 {
                    let pending = ctx.local.swap(0, Ordering::Relaxed);
                    if pending > 0 { p.done.fetch_add(pending, Ordering::Relaxed); }
                    ctx.last_flush_ms.store(now_ms, Ordering::Relaxed);
                }
            }
        }
```

并在 `copy_file_ex` 里 `CopyFileExW` 成功后、`return Ok(())` 之前强制 flush 剩余增量（否则文件尾部最多 16ms 的增量永远不写入）。`ctx` 是 `copy_file_ex` 的栈上局部变量（`ops.rs:949`），可直接访问：

```rust
        if ok != 0 {
            // 文件结束：把节流窗口内未提交的增量补上，否则进度条差最后一截。
            let rest = ctx.local.swap(0, Ordering::Relaxed);
            if rest > 0 { p.done.fetch_add(rest, Ordering::Relaxed); }
            return Ok(());
        }
```

`Ctx` 的构造处（`ops.rs:949`）同步加两个字段的初值：

```rust
        let ctx = Ctx {
            p, abort,
            committed: AtomicU64::new(0),
            local: AtomicU64::new(0),
            last_flush_ms: AtomicU64::new(0),
        };
```

⚠ **失败回滚必须一并清掉 `local`**：原代码在 `CopyFileExW` 失败时用 `p.done.fetch_sub(credited)` 回滚已提交字节（`ops.rs:955`）。节流后 `local` 里可能还压着未提交的增量，若不清零，回退到 `copy_stream_fallback` 时这部分增量会在下一次 flush 里被错误地加回去，导致进度超过 100%。在回滚处补一行：

```rust
        let credited = ctx.committed.load(Ordering::Relaxed);
        if credited > 0 { p.done.fetch_sub(credited, Ordering::Relaxed); }
        ctx.local.store(0, Ordering::Relaxed); // 丢弃未提交增量，避免回退后重复计入
```

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell flush_respects 2>&1 | tail -15`
Expected: PASS

- [ ] **Step 6: 全量测试**

Run: `cargo test -p zf-shell 2>&1 | tail -20`
Expected: 全绿

- [ ] **Step 7: 实测对照**

用 Task 5 的 `--bench-transfer` 重跑同一组介质，与基线对比，写进 `docs/performance.md`。

- [ ] **Step 8: `cargo check` + 备份**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/ops.rs _backup/bench-20261124/ops.rs.after-task8
```

---

### Task 9: 介质类型纳入 `autopilot` 分桶

**Files:**
- Modify: `crates/zf-shell/src/ops.rs:96-100`（`bucket`）、`ops.rs:757`（调用点）
- Test: `crates/zf-shell/src/ops.rs`

**Interfaces:**
- Consumes: `crate::devices::classify(&Path) -> DriveClass`
- Produces: `bucket(size, same_volume, aligned, drive: DriveClass) -> &'static str`，新增分桶 `removable_large` / `remote_large`

- [ ] **Step 1: 备份**

```bash
cp crates/zf-shell/src/ops.rs _backup/bench-20261124/ops.rs.before-task9
```

- [ ] **Step 2: 写失败测试**

```rust
    #[test]
    fn removable_large_files_get_their_own_bucket() {
        use crate::devices::DriveClass;
        assert_eq!(bucket(200 * 1024 * 1024, false, true, DriveClass::UsbFlash), "removable_large");
        assert_eq!(bucket(200 * 1024 * 1024, false, true, DriveClass::Fixed), "other");
        assert_eq!(bucket(1024, true, true, DriveClass::UsbFlash), "small");
    }
```

- [ ] **Step 3: 运行确认失败**

Run: `cargo test -p zf-shell removable_large_files 2>&1 | tail -15`
Expected: 编译失败，`bucket` 参数个数不符。

- [ ] **Step 4: 实现**

把 `bucket` 改为：

```rust
    pub fn bucket(size: u64, same_volume: bool, aligned: bool, drive: crate::devices::DriveClass) -> &'static str {
        use crate::devices::DriveClass;
        if size < 64 * 1024 * 1024 { return "small"; }
        match drive {
            DriveClass::UsbFlash | DriveClass::UsbDisk | DriveClass::Removable => "removable_large",
            DriveClass::Network => "remote_large",
            _ if same_volume && aligned => "same_aligned",
            _ => "other",
        }
    }
```

调用点（`ops.rs:757`）改为先算 `drive`：

```rust
        let drive = crate::devices::classify(to);
        let bucket = super::autopilot::bucket(size, same, aligned, drive);
```

`choose` 的启发式默认值补充新桶（无历史数据时保守选 `Single`）：

```rust
        let chosen = if policy == CopyPolicy::Auto {
            best(bucket).map(|(p, _)| p).unwrap_or_else(|| {
                match bucket {
                    "same_aligned" => CopyPolicy::NoBuffer,
                    // U 盘/网络盘随机读差，无实测数据前一律单流，避免盲目并行更慢。
                    "removable_large" | "remote_large" => CopyPolicy::Single,
                    _ => CopyPolicy::Single,
                }
            })
        } else { policy };
```

- [ ] **Step 5: 跑测试**

Run: `cargo test -p zf-shell removable_large_files 2>&1 | tail -15`
Expected: PASS

- [ ] **Step 6: 全量测试**

Run: `cargo test -p zf-shell 2>&1 | tail -20`
Expected: 全绿

- [ ] **Step 7: 实测对照**

U 盘可用时，用 `--bench-transfer` 对 U 盘跑大文件，观察 `op_bench.json` 是否记录 `removable_large` 桶；对比单流与并行的实测吞吐，**只在实测更快时才允许把该桶默认改成并行**。

- [ ] **Step 8: `cargo check` + 备份 + 更新文档**

```bash
cargo check -p zf-shell 2>&1 | tail -5
cp crates/zf-shell/src/ops.rs _backup/bench-20261124/ops.rs.after-task9
```

在 `docs/performance.md` 基线章节补记本项实测结论。

---

## 验收总表

| 要求 | 实现 | 判据 |
| --- | --- | --- |
| 启动/唤起可量化 | Task 2 + Task 3 | `zenfile-bench-startup.json` 有 7 个打点 + `hook_to_process` gap |
| 传输可量化 | Task 4 + Task 5 | `zenfile-bench-transfer.json` 三种介质各一份 |
| UI 线程不做 I/O | Task 7 | 单测 `submit_does_not_stat_on_ui_thread` 绿 |
| 进度回调有节流 | Task 8 | 单测 `flush_respects_window` 绿 + 传输实测对照 |
| 介质分桶 | Task 9 | 单测 `removable_large_files_get_their_own_bucket` 绿 |
| 每项改动有前后数字 | Task 6 / 8 / 9 | `docs/performance.md` 基线章节前后对照 |
| `<workspace>/target` 不存在 | 全程 | 每任务 `cargo check` 后 `ls target` 应为不存在 |

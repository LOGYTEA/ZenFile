//! 性能测量打点。仅 `ZF_BENCH=1` 时记录；正常运行为零开销空操作。
//!
//! 打点是「相对进程起点」的微秒偏移：进程一启动就记下 `T0`，之后每个
//! `mark` 存 `T0.elapsed()`。这样跨进程（代理 → 主窗口）的耗时可以直接
//! 相减，不需要在两个进程间同步时钟。

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[derive(serde::Serialize)]
pub struct Mark {
    pub stage: &'static str,
    pub us: u64,
}

/// 跨进程区间的耗时（如「按键 → 新进程创建」）。两段分别在不同进程里
/// 打点，只能靠绝对 Unix 时间戳相减，故与 `Mark` 的进程内偏移分开存放。
#[derive(serde::Serialize)]
pub struct Gap { pub stage: &'static str, pub us: u64 }

static T0: OnceLock<Instant> = OnceLock::new();
static MARKS: Mutex<Vec<Mark>> = Mutex::new(Vec::new());
static GAPS: Mutex<Vec<Gap>> = Mutex::new(Vec::new());

pub fn enabled() -> bool {
    std::env::var("ZF_BENCH").ok().as_deref() == Some("1")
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

pub fn record_gap(stage: &'static str, us: u64) {
    if !enabled() { return; }
    if let Ok(mut g) = GAPS.lock() { g.push(Gap { stage, us }); }
}

pub fn gap_snapshot() -> Vec<Gap> {
    GAPS.lock().map(|g| g.iter().map(|x| Gap { stage: x.stage, us: x.us }).collect())
        .unwrap_or_default()
}

pub fn dump_to(path: &std::path::Path) -> std::io::Result<()> {
    #[derive(serde::Serialize)]
    struct Out { marks: Vec<Mark>, gaps: Vec<Gap> }
    let out = Out { marks: snapshot(), gaps: gap_snapshot() };
    let json = serde_json::to_string_pretty(&out)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    std::fs::write(path, json)
}

// ---------------------------------------------------------------------------
// 传输吞吐测量
// ---------------------------------------------------------------------------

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

#[cfg(test)]
mod tests {
    use super::*;

    // 环境变量是进程级的，四个用例必须串行，否则互相踩。
    static LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn disabled_by_default() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("ZF_BENCH");
        assert!(!enabled());
    }

    #[test]
    fn marks_are_recorded_in_order() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ZF_BENCH", "1");
        reset();
        mark("first");
        std::thread::sleep(std::time::Duration::from_millis(5));
        mark("second");
        let snap = snapshot();
        assert!(snap[1].us >= snap[0].us, "later mark must not go backwards");
        std::env::remove_var("ZF_BENCH");
    }

    /// 吞吐测量只认实际落盘字节与耗时：复制必须真落地，字节数与源一致。
    #[test]
    fn throughput_reports_nonzero_bytes() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let base = std::env::temp_dir().join(format!("zf-bench-{}", std::process::id()));
        // 上一次异常中断可能留下残骸；先清掉，保证从干净目录开始。
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();
        let f = src_dir.join("one.bin");
        std::fs::write(&f, vec![7u8; 2 * 1024 * 1024]).unwrap();
        let t = measure_copy(&f, &dst_dir, ThroughputKind::SingleLarge).unwrap();
        assert_eq!(t.bytes, 2 * 1024 * 1024);
        assert_eq!(t.files, 1);
        assert!(t.ms >= 1, "elapsed must be clamped to at least 1ms");
        assert!(dst_dir.join("one.bin").exists(), "copy must land");
        let _ = std::fs::remove_dir_all(&base);
        assert!(!base.exists(), "temp dir must be cleaned up");
    }

    #[test]
    fn gaps_are_recorded() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("ZF_BENCH", "1");
        record_gap("hook_to_process", 1234);
        let g = gap_snapshot();
        assert!(g.iter().any(|x| x.stage == "hook_to_process" && x.us == 1234));
        std::env::remove_var("ZF_BENCH");
    }
}

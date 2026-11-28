//! 文件占用探测（Restart Manager）的后台缓存。
//!
//! `filelock::probe` 会开一个 Restart Manager 会话并枚举占用进程，单次在
//! 冷缓存/繁忙系统上可达数百毫秒，网络盘上更久。它原本在右键弹出菜单的
//! 那一帧同步执行 —— 右键即卡顿，严重时窗口「未响应」。
//!
//! 现在的语义：**立即返回缓存，过期后台刷新**。首次查询返回 `None`（菜单
//! 先按「未占用」渲染），后台查到后回调通知重绘，下一帧显示真实结果。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::filelock::Holder;

/// 缓存有效期。占用状态变化不频繁，8 秒足够新鲜，又能挡住反复右键。
const TTL: Duration = Duration::from_secs(8);

struct Slot {
    value: Option<(bool, Vec<Holder>)>,
    at: Option<Instant>,
    busy: bool,
}

fn map() -> &'static Mutex<HashMap<PathBuf, Slot>> {
    static M: OnceLock<Mutex<HashMap<PathBuf, Slot>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 立即返回缓存的占用结果；过期时派发一次后台刷新。
///
/// 返回 `None` 表示「还没有结果」（首次查询或上次失败），调用方应按
/// 「未占用」渲染；查到后 `notify` 会被调用一次用于请求重绘。
pub fn cached<F>(path: &Path, notify: F) -> Option<(bool, Vec<Holder>)>
where
    F: FnOnce() + Send + 'static,
{
    let mut spawn = false;
    let mut notify = Some(notify);
    let value = {
        let Ok(mut g) = map().lock() else { return None; };
        let slot = g.entry(path.to_path_buf()).or_insert(Slot {
            value: None,
            at: None,
            busy: false,
        });
        let stale = slot.at.is_none_or(|t| t.elapsed() >= TTL);
        if stale && !slot.busy {
            slot.busy = true;
            spawn = true;
        }
        slot.value.clone()
    };
    if spawn {
        let cb = notify.take().expect("notify is only consumed when spawning");
        let target = path.to_path_buf();
        std::thread::Builder::new()
            .name("zf-lock-probe".into())
            .spawn(move || {
                let fresh = crate::filelock::probe(&target);
                if let Ok(mut g) = map().lock() {
                    if let Some(slot) = g.get_mut(&target) {
                        slot.value = Some(fresh);
                        slot.at = Some(Instant::now());
                        slot.busy = false;
                    }
                }
                cb();
            })
            .ok();
    }
    value
}

/// 解除占用 / 终止占用进程后调用：下一次右键必须重新探测。
pub fn invalidate(path: &Path) {
    if let Ok(mut g) = map().lock() { g.remove(path); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_call_is_unknown_then_cache_is_served() {
        let dir = std::env::temp_dir().join(format!("zf-lockprobe-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        // 清理可能残留的同名缓存键。
        invalidate(&file);
        let first = cached(&file, || {});
        assert!(first.is_none(), "首次查询必须立即返回「未知」而不是阻塞");
        // 等后台线程写入结果。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if cached(&file, || {}).is_some() { break; }
            assert!(Instant::now() < deadline, "后台探测没有在 5 秒内完成");
            std::thread::sleep(Duration::from_millis(10));
        }
        invalidate(&file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalidate_drops_the_cached_entry() {
        let path = PathBuf::from(r"C:\zf-lockprobe-nonexistent");
        invalidate(&path);
        assert!(cached(&path, || {}).is_none());
        invalidate(&path);
    }
}

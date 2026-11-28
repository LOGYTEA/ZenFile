//! 全局浮层提示。
//!
//! `OpQueue::messages` 之前只入队、从没有 UI 消费，导致新建失败、重命名
//! 失败、提权被取消等全部「静默无反应」。这里提供一条不经过 Draw/App 结构
//! 的独立通道：任何线程都能 push，绘制层每帧读取并按时间自动淡出。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

const LIFETIME_SECS: f64 = 5.0;
const FADE_SECS: f64 = 4.0;

fn queue() -> &'static Mutex<VecDeque<Toast>> {
    static Q: OnceLock<Mutex<VecDeque<Toast>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub fn push(text: String, error: bool) {
    let Ok(mut q) = queue().lock() else { return; };
    // 同一帧里多个控件可能重复上报同一条失败，1 秒内去重。
    if q.iter().any(|t| t.text == text && t.at.elapsed().as_secs_f64() < 1.0) {
        return;
    }
    q.push_back(Toast { text, error, at: Instant::now() });
    while q.len() > 4 { q.pop_front(); }
}

/// 返回仍可见的 (文本, 是否错误, 不透明度)，并清掉过期项。
pub fn visible() -> Vec<(String, bool, f32)> {
    let Ok(mut q) = queue().lock() else { return Vec::new(); };
    q.retain(|t| t.at.elapsed().as_secs_f64() < LIFETIME_SECS);
    q.iter().map(|t| {
        let age = t.at.elapsed().as_secs_f64();
        let a = if age <= FADE_SECS { 1.0 }
                else { ((LIFETIME_SECS - age) / (LIFETIME_SECS - FADE_SECS)) as f32 };
        (t.text.clone(), t.error, a.clamp(0.0, 1.0))
    }).collect()
}

/// 状态栏中央的常驻通知。更新提示不是会自己消失的操作反馈：用户没有关闭
/// 之前它应当一直可见，所以单独保留一个「最新一条」通道，而不是塞进右下角
/// 5 秒淡出的 toast 队列。
struct UpdateNotice {
    text: String,
    at: Instant,
}

fn update_slot() -> &'static Mutex<Option<UpdateNotice>> {
    static SLOT: OnceLock<Mutex<Option<UpdateNotice>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 发布 / 替换状态栏更新提示。任意工作线程都可以调用；绘制层每帧读取。
pub fn publish_update(text: impl Into<String>) {
    let text = text.into();
    if text.trim().is_empty() { return; }
    if let Ok(mut slot) = update_slot().lock() {
        *slot = Some(UpdateNotice { text, at: Instant::now() });
    }
}

/// 读取当前更新提示文本。提示常驻，不按时间自动消失。
pub fn update_notice() -> Option<String> {
    update_slot().lock().ok()
        .and_then(|slot| slot.as_ref().map(|n| n.text.clone()))
}

pub fn dismiss_update() {
    if let Ok(mut slot) = update_slot().lock() { *slot = None; }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_notice_persists_until_dismissed() {
        dismiss_update();
        publish_update("发现新版本 0.2.0");
        assert_eq!(update_notice().as_deref(), Some("发现新版本 0.2.0"));
        // 不依赖时间：更新提示是常驻状态，不会随 toast 的 5 秒寿命消失。
        assert!(update_slot().lock().unwrap().as_ref().unwrap().at.elapsed().as_secs() < 2);
        dismiss_update();
        assert!(update_notice().is_none());
    }

    #[test]
    fn empty_update_notice_is_ignored() {
        dismiss_update();
        publish_update("   ");
        assert!(update_notice().is_none());
    }
}

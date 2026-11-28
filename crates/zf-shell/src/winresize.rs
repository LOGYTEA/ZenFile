//! 缩放窗口：把 `SetWindowPos` 放在 eframe 两帧之间执行。
//!
//! 为什么不能在 `update()` 里改尺寸：eframe 每帧是
//! `take_egui_input(读 inner_size) → clear_color() → clear(inner_size) →
//! update() → paint(再读 inner_size)`，而 GL 表面只在收到
//! `WindowEvent::Resized` 时才 resize（该事件在本帧交换之后才被处理）。
//! 所以在 update 里 SetWindowPos，那一帧必然「清屏用旧尺寸、绘制用新尺寸、
//! 绘制表面还是旧的」：新露出的那一条被 `glViewport` 裁掉，而 winit 的窗口
//! 类 `hbrBackground = 0` 且整份窗口过程没有 `WM_ERASEBKGND` 分支，没人擦除
//! → 露出未初始化表面，也就是纯黑。实测：帧内改尺寸右缘 100% 纯黑。
//!
//! 为什么不用系统尺寸循环（`WM_NCHITTEST` 返回 HTRIGHT + 模态循环）：这条
//! 路在本窗口上实测不可用。命中码能返回（日志 `hit ht=11`），系统也确实
//! 进入尺寸循环，但窗口不按光标走（实测位移 120px 时窗口宽度纹丝不动），
//! 放开 `WM_SIZING` 后又出现宽度被压成个位数的坏尺寸。与其在系统循环上
//! 继续试探，不如用已验证的帧外轮询。
//!
//! 因此采用帧外轮询：改尺寸发生在两帧之间，winit 先处理 `Resized`
//! （表面 resize + 重排），下一帧的 clear/paint 用同一份尺寸，露黑面积为零。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// 缩放手势的八个方向。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dir { N, S, E, W, Ne, Nw, Se, Sw }

impl Dir {
    fn moves_left(self) -> bool { matches!(self, Dir::W | Dir::Nw | Dir::Sw) }
    fn moves_right(self) -> bool { matches!(self, Dir::E | Dir::Ne | Dir::Se) }
    fn moves_up(self) -> bool { matches!(self, Dir::N | Dir::Nw | Dir::Ne) }
    fn moves_down(self) -> bool { matches!(self, Dir::S | Dir::Sw | Dir::Se) }
}

#[derive(Clone, Copy)]
struct Armed {
    dir: Dir,
    /// 手势开始时的外框与光标，每拍直接由总位移计算目标矩形，避免累计误差。
    start_rect: [i32; 4],
    start_cursor: (i32, i32),
    last_sent_rect: [i32; 4],
    ppp: f32,
}

static ARMED: Mutex<Option<Armed>> = Mutex::new(None);
static COND: Condvar = Condvar::new();
static STARTED: AtomicBool = AtomicBool::new(false);
/// 正在拖拽缩放。`App::update` 据此把重绘保持在帧率。
static RESIZING: AtomicBool = AtomicBool::new(false);
static FRAME_SEQ: AtomicU64 = AtomicU64::new(0);

/// 是否正在拖拽缩放。
pub fn resizing() -> bool { RESIZING.load(Ordering::Relaxed) }

/// `App::update` 每帧结束时调用：通知缩放线程上一帧已提交，可以下发下一帧的新尺寸。
///
/// 若不按帧节拍同步、而是 1ms 轮询连发 `SWP_ASYNCWINDOWPOS`，UI 线程在 VSync
/// 期间会被几十个积压的 `WM_SIZE` / `Resized` 淹没，体感变成 0.2x 慢动作。
pub fn on_frame_end() {
    FRAME_SEQ.fetch_add(1, Ordering::Release);
    if resizing() {
        COND.notify_all();
    }
}

/// 当前缩放手势的外框（物理像素）。绘制线程在缩放期间用它把 egui 的
/// `screen_rect` / 视口内框同步成窗口的真实尺寸。
///
/// 顶部 / 左上 / 右上缩放会同时移动原点，只靠 winit 的 `Resized` 事件
/// 到达时排版已经晚了一帧：这一帧内容仍按旧宽高排版在新窗口里，顶部与
/// 斜角就表现为「抽搐」。这里把手势目标矩形直接给绘制线程，同帧对齐。
pub fn current_rect() -> Option<[i32; 4]> {
    ARMED.lock().ok().and_then(|g| g.as_ref().map(|a| a.last_sent_rect))
}

/// 开始一次缩放：取一次当前外框，之后全走与帧同步的增量。
pub fn arm(dir: Dir, ppp: f32) {
    let Some(rect) = crate::tray::window_rect() else { return };
    let cursor = crate::native_drag::screen_cursor();
    if let Ok(mut g) = ARMED.lock() {
        *g = Some(Armed {
            dir,
            start_rect: rect,
            start_cursor: cursor,
            last_sent_rect: rect,
            ppp: ppp.max(0.01),
        });
    }
    RESIZING.store(true, Ordering::Relaxed);
    start_worker();
    COND.notify_all();
}

pub fn disarm() {
    if let Ok(mut g) = ARMED.lock() { *g = None; }
    RESIZING.store(false, Ordering::Relaxed);
    COND.notify_all();
}

/// 把系统定时器精度提到 1ms，避免等待超时被 15.6ms 节拍拉长。
#[cfg(windows)]
fn raise_timer_resolution() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1);
    });
}
#[cfg(not(windows))]
fn raise_timer_resolution() {}

fn start_worker() {
    if STARTED.swap(true, Ordering::SeqCst) { return; }
    raise_timer_resolution();
    std::thread::Builder::new()
        .name("zf-winresize".into())
        .stack_size(256 * 1024)
        .spawn(|| {
            loop {
                let armed = {
                    let Ok(mut g) = ARMED.lock() else {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    };
                    while g.is_none() {
                        g = match COND.wait(g) {
                            Ok(guard) => guard,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                    }
                    *g.as_ref().unwrap()
                };

                if !crate::native_drag::pointer_down() {
                    disarm();
                    continue;
                }

                let cur = crate::native_drag::screen_cursor();
                let next = step_rect(
                    armed.dir,
                    armed.start_rect,
                    cur.0 - armed.start_cursor.0,
                    cur.1 - armed.start_cursor.1,
                    armed.ppp,
                );

                if next != armed.last_sent_rect {
                    crate::tray::set_window_rect_async(next[0], next[1], next[2], next[3]);
                    let last_sent_seq = FRAME_SEQ.load(Ordering::Acquire);
                    if let Ok(mut g) = ARMED.lock() {
                        if let Some(a) = g.as_mut() {
                            a.last_sent_rect = next;
                        }
                    }
                    // 等 UI 线程完成这一帧（`on_frame_end` 唤醒），最多等 20ms，
                    // 确保每个渲染帧最多只有一次 SetWindowPos 在途，绝不积压。
                    if let Ok(mut g) = ARMED.lock() {
                        while g.is_some()
                            && FRAME_SEQ.load(Ordering::Acquire) == last_sent_seq
                        {
                            let (guard, timeout) = match COND.wait_timeout(g, Duration::from_millis(20)) {
                                Ok(res) => res,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                            g = guard;
                            if timeout.timed_out() { break; }
                        }
                    }
                } else if let Ok(g) = ARMED.lock() {
                    if g.is_some() {
                        let _ = COND.wait_timeout(g, Duration::from_millis(2));
                    }
                }
            }
        })
        .ok();
}

/// 按方向把外框的对应边移动 (dx, dy)，钉住对边并夹最小尺寸。
fn step_rect(dir: Dir, rect: [i32; 4], dx: i32, dy: i32, ppp: f32) -> [i32; 4] {
    let min_w = (900.0 * ppp).round() as i32;
    let min_h = (560.0 * ppp).round() as i32;
    let [x0, y0, w0, h0] = rect;
    let (mut x, mut y, mut w, mut h) = (x0, y0, w0, h0);
    if dir.moves_left() {
        let nw = (w0 - dx).max(min_w);
        x = x0 + w0 - nw;
        w = nw;
    } else if dir.moves_right() {
        w = (w0 + dx).max(min_w);
    }
    if dir.moves_up() {
        let nh = (h0 - dy).max(min_h);
        y = y0 + h0 - nh;
        h = nh;
    } else if dir.moves_down() {
        h = (h0 + dy).max(min_h);
    }
    [x, y, w, h]
}

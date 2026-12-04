//! Deterministic menu dismissal: ONE continuous alpha 1 -> 0 fade, then a
//! short burst of identical menu-free frames.
//!
//! The "comes back to life after the close animation" flash
//! --------------------------------------------------------
//! It was NOT a stale ghost being armed twice. A pixel capture showed a
//! V-shaped screen curve: full menu -> blank frame -> full menu again -> gone.
//! The blank frame was the closing frame itself: the UI cleared `d.menu`, but
//! App only armed the fade at the END of that frame, so the ghost permit for
//! that frame was still `None`. One frame later the ghost started at alpha
//! ~1.0, which reads as a brand-new, fully opaque menu. Deleting the fade
//! removed the flash but also removed the animation; the correct fix is to
//! make the closing frame part of the SAME continuous layer stream.
//!
//! Guarantees:
//!   * A live menu is painted on the closing frame (UI-detected closes) or a
//!     full-alpha ghost is painted on it (reducer closes). No hole.
//!   * All fade frames share ONE Area id with the live menu, so the compositor
//!     sees a single layer whose opacity only ever decreases.
//!   * `arm` is generation-keyed: one open->close cycle starts exactly one
//!     fade, and late/stale close edges are refused.
//!   * After the fade, `CLEAR_FRAMES` identical menu-free frames flush stale
//!     compositor buffers, then `paint_ghost()` is permanently `None`.

use egui::Pos2;
use std::time::{Duration, Instant};
use zenfile_core::model::MenuId;

/// Length of the closing fade. Fast enough to feel like a native menu.
pub const FADE: Duration = Duration::from_millis(150);
/// Number of consecutive menu-free frames presented after the fade.
pub const CLEAR_FRAMES: u8 = 4;

#[derive(Clone, Debug)]
struct Fade {
    menu: MenuId,
    pos: Pos2,
    start: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct MenuExit {
    fade: Option<Fade>,
    clear_frames: u8,
    /// Generation of the last armed dismissal. App passes `menu_seq`, which
    /// the UI bumps on EVERY real open. Exact, unlike a wall-clock cooldown.
    armed_generation: Option<u64>,
    /// Diagnostics: number of dismissals started / refused.
    epoch: u64,
    refused: u64,
}

impl MenuExit {
    /// Call ONCE at the very beginning of a frame, before any `Draw` is built.
    /// Expire a finished fade and consume one guaranteed clean-frame repaint.
    pub fn begin_frame(&mut self, now: Instant) {
        if let Some(f) = &self.fade {
            if now.saturating_duration_since(f.start) >= FADE {
                self.fade = None;
                self.clear_frames = CLEAR_FRAMES;
            }
        }
        if self.clear_frames > 0 { self.clear_frames -= 1; }
    }

    /// True while App must keep requesting repaints (fade + clean flush).
    pub fn active(&self) -> bool { self.fade.is_some() || self.clear_frames > 0 }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn epoch(&self) -> u64 { self.epoch }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn refused(&self) -> u64 { self.refused }

    /// 1 -> 0，**必须是入场曲线的倒放**：入场是 `ease(p)=1-(1-p)^3`，所以
    /// 退场取 `ease(1-p)=1-p^3`。这样任意一帧的卡片/透明度/位移都能在
    /// 入场进度 `1-p` 上找到完全相同的画面；用 `1-ease_in_out(p)` 或
    /// `1-ease(p)` 都不是倒放（开头会突然掉一截或尾段拖长）。
    pub fn alpha(&self, now: Instant) -> f32 {
        let Some(f) = &self.fade else { return 0.0; };
        let p = (now.saturating_duration_since(f.start).as_secs_f32()
                 / FADE.as_secs_f32()).clamp(0.0, 1.0);
        crate::anim::ease(1.0 - p)
    }

    /// The ONLY permit App publishes for painting a menu layer while `menu`
    /// is `None`. Returns `None` the instant the fade is over.
    pub fn paint_ghost(&self, now: Instant) -> Option<(MenuId, Pos2, f32)> {
        let f = self.fade.as_ref()?;
        let a = self.alpha(now);
        (a > 0.001).then_some((f.menu, f.pos, a))
    }

    /// Start a dismissal. `generation` is `App::menu_seq`: one generation may
    /// arm exactly once, and a running fade / clean flush blocks another arm.
    pub fn arm(&mut self, menu: MenuId, pos: Pos2, at: Instant, generation: u64) -> bool {
        if self.fade.is_some() || self.clear_frames > 0
            || self.armed_generation == Some(generation) {
            self.refused = self.refused.wrapping_add(1);
            return false;
        }
        self.armed_generation = Some(generation);
        self.epoch = self.epoch.wrapping_add(1);
        self.fade = Some(Fade { menu, pos, start: at });
        true
    }

    /// A menu is open: drop any pending fade / clean frames so the new live
    /// layer takes over immediately. The generation latch is deliberately NOT
    /// cleared - a stale close edge arriving later must still be refused.
    pub fn cancel(&mut self) {
        self.fade = None;
        self.clear_frames = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GEN: u64 = 7;
    fn menu() -> MenuId { MenuId::TabBar }
    fn pos() -> Pos2 { Pos2::new(120.0, 240.0) }

    #[test]
    fn fade_starts_at_full_opacity_and_ends_at_zero() {
        let t = Instant::now();
        let mut s = MenuExit::default();
        assert!(s.paint_ghost(t).is_none());
        assert!(s.arm(menu(), pos(), t, GEN));
        assert_eq!(s.paint_ghost(t).unwrap().2, 1.0, "hand-off must be seamless");
        // 入场是 ease(p)，退场是它在 1-p 处的值：半程应为 ease(0.5)。
        let half = crate::anim::ease(0.5);
        assert!((s.alpha(t + FADE / 2) - half).abs() < 1e-6);
        assert_eq!(s.alpha(t + FADE), 0.0);
    }

    #[test]
    fn fade_is_monotonic_and_expires_on_frame_start() {
        let t = Instant::now();
        let mut s = MenuExit::default();
        s.arm(menu(), pos(), t, GEN);
        let mut prev = 1.0;
        for ms in 0..200u64 {
            let now = t + Duration::from_millis(ms);
            s.begin_frame(now);
            if let Some((_, _, a)) = s.paint_ghost(now) {
                assert!(a <= prev + 1e-6, "alpha went back up at {ms} ms");
                prev = a;
            }
        }
        assert!(s.paint_ghost(t + Duration::from_millis(200)).is_none(),
                "ghost must be gone after the fade");
    }

    #[test]
    fn dismissal_requests_a_short_clean_repaint_burst() {
        let t = Instant::now();
        let mut s = MenuExit::default();
        s.arm(menu(), pos(), t, GEN);
        assert!(s.active());
        // Fade frames keep requesting repaints.
        for ms in 1..150 {
            let now = t + Duration::from_millis(ms);
            s.begin_frame(now);
            assert!(s.active());
            // Near the very end alpha is below the paint threshold; that is
            // fine, it just means the last frame is already effectively blank.
            if s.alpha(now) > 0.001 {
                assert!(s.paint_ghost(now).is_some());
            }
        }
        // Expiry frame: no layer, clean flush begins.
        s.begin_frame(t + FADE);
        assert!(s.paint_ghost(t + FADE).is_none());
        let mut clean = 0;
        for ms in 151..170 {
            s.begin_frame(t + Duration::from_millis(ms));
            if s.active() { clean += 1; }
        }
        assert!(clean > 0 && clean <= CLEAR_FRAMES as usize,
                "clean repaint burst must be short, got {clean}");
        assert!(!s.active(), "repaint requested forever after dismissal");
    }

    #[test]
    fn one_close_starts_exactly_one_fade() {
        let t = Instant::now();
        let mut s = MenuExit::default();
        s.begin_frame(t);
        assert!(s.arm(menu(), pos(), t, GEN), "first close must arm");
        assert!(!s.arm(menu(), pos(), t, GEN), "a second close edge must be refused");
        assert_eq!(s.epoch(), 1);
        assert!(s.active());
    }

    /// The regression a time-based cooldown could not catch: `cancel()` used
    /// to clear the latch, so ANY stale edge after a re-open could arm again.
    #[test]
    fn cancel_does_not_clear_the_generation_latch() {
        let t = Instant::now();
        let mut s = MenuExit::default();
        s.begin_frame(t);
        s.arm(menu(), pos(), t, GEN);
        for _ in 0..CLEAR_FRAMES { s.begin_frame(t); }
        s.cancel();
        for _ in 0..10 {
            assert!(!s.arm(menu(), pos(), t, GEN), "stale edge re-armed");
        }
        assert_eq!(s.epoch(), 1);
        assert!(s.arm(menu(), pos(), t, GEN + 1), "a real new open must work");
        assert_eq!(s.epoch(), 2);
    }

    #[test]
    fn a_genuine_new_generation_can_start_a_new_fade() {
        let t = Instant::now();
        let mut s = MenuExit::default();
        s.begin_frame(t);
        s.arm(menu(), pos(), t, GEN);
        s.begin_frame(t + FADE);
        for _ in 0..CLEAR_FRAMES { s.begin_frame(t + FADE); }
        assert!(!s.arm(menu(), pos(), t, GEN), "same generation edge is stale");
        assert!(s.arm(MenuId::Blank, pos(), t + FADE, GEN + 1),
                "new generation must work");
        assert_eq!(s.epoch(), 2);
    }

    /// End-to-end mirror of `App::update`: two real dismissals produce two
    /// bounded fades and NOTHING drawable afterwards, even if stale close
    /// edges keep arriving for a full second.
    #[test]
    fn frame_loop_never_publishes_a_menu_after_the_fade() {
        let t0 = Instant::now();
        let mut s = MenuExit::default();
        let mut menu_open = true;
        let mut gen = GEN;
        let mut painted_after_fade = 0usize;
        let mut fade_frames = 0usize;

        for ms in 0..=1000u64 {
            let now = t0 + Duration::from_millis(ms);
            let before = menu_open;
            s.begin_frame(now);
            if ms == 20 { menu_open = false; }
            if ms == 600 { gen += 1; menu_open = true; }
            if ms == 620 { menu_open = false; }

            if before && !menu_open && !s.active() {
                s.arm(menu(), pos(), now, gen);
            }
            if s.paint_ghost(now).is_some() { fade_frames += 1; }
            if !s.active() && s.paint_ghost(now).is_some() { painted_after_fade += 1; }

            if menu_open {
                s.cancel();
            } else {
                // Replay stale close edges for a long time.
                s.arm(menu(), pos(), now, gen);
            }
        }

        assert_eq!(painted_after_fade, 0, "menu layer painted outside a fade");
        assert!(fade_frames > 0 && fade_frames < 400,
                "fade must be bounded, got {fade_frames} frames");
        assert_eq!(s.epoch(), 2, "exactly one dismissal per generation");
        assert!(s.refused() > 0, "stale edges were refused");
    }
}

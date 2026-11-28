//! Warm-up gate for independent popup viewports.
//!
//! An immediate viewport is a real OS window with its own GL swapchain.
//! `egui_winit::create_winit_window_attributes` defaults to
//! `with_visible(visible.unwrap_or(true))`, and eframe applies the
//! `ViewportCommand::Visible(true)` patch only AFTER `swap_buffers`. So a
//! window that is visible on the frame it is created - or made visible before
//! a full frame has been painted into its swapchain - flashes the raw,
//! unpainted window surface (white on Windows) for one frame.
//!
//! This gate enforces one invariant for every popup:
//!
//!   A popup is never made visible until at least `WARMUP_FRAMES` complete,
//!   OPAQUE frames have been painted and swapped into its hidden window.
//!
//! Callers must paint the full content (not a blank/transparent frame) during
//! the warm-up frames, and must paint an opaque theme-coloured frame while the
//! popup is closed. `frame()` returns whether the window may be visible this
//! frame; `reset()` is for callers that stop calling `show_viewport_immediate`
//! while closed, so a later open is always a fresh warm-up cycle.

use egui::{Context, Id};
use std::time::Instant;

/// Fully painted hidden frames before the OS window is shown. Two frames
/// cover the patch/command round-trip (patch -> deferred command -> winit).
pub const WARMUP_FRAMES: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Pass this to `ViewportBuilder::with_visible`.
    pub visible: bool,
    /// First frame on which the window became visible (focus, animation).
    pub just_shown: bool,
    /// Timestamp of that first visible frame; animation should start here.
    pub shown_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Rec {
    warm: u8,
    shown: bool,
    shown_at: Option<Instant>,
}

fn step(r: &mut Rec, want: bool, now: Instant) -> State {
    if !want {
        *r = Rec::default();
        return State { visible: false, just_shown: false, shown_at: None };
    }
    if r.shown {
        return State { visible: true, just_shown: false, shown_at: r.shown_at };
    }
    r.warm = r.warm.saturating_add(1);
    if r.warm > WARMUP_FRAMES {
        r.shown = true;
        r.shown_at = Some(now);
        State { visible: true, just_shown: true, shown_at: r.shown_at }
    } else {
        State { visible: false, just_shown: false, shown_at: None }
    }
}

fn id(key: &str) -> Id { Id::new(("zf-popup-gate", key)) }

/// Call ONCE per frame per popup, from the ROOT viewport, before
/// `show_viewport_immediate`. `want` is the logical open state.
pub fn frame(ctx: &Context, key: &str, want: bool) -> State {
    let now = Instant::now();
    let mut r: Rec = ctx.data(|m| m.get_temp(id(key))).unwrap_or_default();
    let st = step(&mut r, want, now);
    // Re-insert every frame so the temp slot survives egui's frame turnover.
    ctx.data_mut(|m| m.insert_temp(id(key), r));
    st
}

/// Call on frames where the viewport is NOT created at all (the caller
/// returns early while closed). Without this the gate would still be "shown"
/// from the previous session and the next open would skip the warm-up.
pub fn reset(ctx: &Context, key: &str) {
    ctx.data_mut(|m| m.insert_temp(id(key), Rec::default()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_shows_before_warmup_completes() {
        let t0 = Instant::now();
        let mut r = Rec::default();
        assert!(!step(&mut r, true, t0).visible, "frame 1 must stay hidden");
        assert!(!step(&mut r, true, t0).visible, "frame 2 must stay hidden");
        let st = step(&mut r, true, t0);
        assert!(st.visible && st.just_shown, "frame 3 becomes visible once");
        assert_eq!(st.shown_at, Some(t0));
        let st = step(&mut r, true, t0);
        assert!(st.visible && !st.just_shown, "just_shown fires only once");
    }

    #[test]
    fn closing_resets_the_cycle() {
        let t0 = Instant::now();
        let mut r = Rec::default();
        for _ in 0..3 { step(&mut r, true, t0); }
        assert!(r.shown);
        let st = step(&mut r, false, t0);
        assert!(!st.visible && st.shown_at.is_none());
        assert!(!step(&mut r, true, t0).visible, "reopen must warm up again");
        assert!(!step(&mut r, true, t0).visible);
        assert!(step(&mut r, true, t0).visible);
    }

    #[test]
    fn animation_starts_on_the_visible_frame() {
        let t0 = Instant::now();
        let mut r = Rec::default();
        assert_eq!(step(&mut r, true, t0).shown_at, None);
        assert_eq!(step(&mut r, true, t0).shown_at, None);
        let t1 = t0 + std::time::Duration::from_millis(40);
        assert_eq!(step(&mut r, true, t1).shown_at, Some(t1));
    }
}

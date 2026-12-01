//! Argus-inspired Task Manager surface. Rendering is split by tab so the page
//! stays maintainable; all system sampling remains in background modules.

#[path = "tasks/mod.rs"]
mod tasks;

pub(super) use tasks::{draw, draw_nav};

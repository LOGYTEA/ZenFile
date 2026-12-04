//! Settings > Layout: a WYSIWYG, drag-and-drop blueprint editor.
//!
//! The preview is a miniature rendering of the REAL shell: title / address /
//! command bars with their ordered button chips, navigation tree, file list,
//! preview pane and status bar, laid out at the same proportions as the live
//! window. Bars are long strips, buttons are buttons, and panes fill their
//! columns. Every brick and every chip inside a bar can be dragged; chips can
//! be reordered inside a bar or moved between bars. A brick dropped anywhere
//! outside the preview is removed. All motion goes through `anim::number`, so
//! both containers and chips glide into their new slots.

#![allow(clippy::too_many_arguments)]

use super::*;
use crate::anim;
use egui::{ColorImage, TextureFilter, TextureHandle, TextureOptions, TextureWrapMode};
use std::time::Duration;

// Real-window reference texture
//
// `assets/layout-preview/window.png` is a 1320x840 reference capture.
// Bricks crop fixed rectangles at one uniform scale.
// Region map:
//   y   0.. 40  tab / title strip   FULL width
//   y  40.. 84  address bar         FULL width
//   y  84..130  command bar         content columns only (x >= 224)
//   y 130..812  content             content columns only
//   y 812..840  status bar          content columns only
//   x   0..224  navigation pane     y 84..840 (owns the bottom corner)
//   x 224..1320 content columns

include!("layout_editor/inc/layout_editor_01.rs");
include!("layout_editor/inc/layout_editor_02.rs");

//! Win11 Explorer shell, painted entirely by egui.
//!
//! No acrylic, no blur, no per-frame offscreen buffers: flat layers, 8px grid,
//! semantic colors, tabular numerals. Every list is virtual.

#![allow(clippy::too_many_arguments)]

use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontFamily, FontId, Id, Painter, Pos2,
    Rect, Response, Sense, Stroke, TextureHandle, Ui, ViewportCommand, Modifiers,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::anim;
use crate::app::{Clipboard, IndexChild, PropertiesView, RenameFailure, UiConfig};
use crate::backdrop::{Backdrop, BackdropConf, Material, MATERIALS};
use crate::coloricons::{ColorIcon, ColorIconCache};
use crate::monoicons::{MonoIcon, MonoIconCache};
use zenfile_core::model::*;
use crate::ops::{OpKind, OpQueue};
use crate::preview::{self, PreviewCache};
use crate::shortcuts::{Cmd, Shortcuts};
use crate::thumbs::ThumbCache;
use crate::theme::{Theme, ADDRESS_H, COMMAND_H, HEADER_H,
                   STATUS_H, TAB_MAX_W, TITLE_H, WINBTN_W, SASH_W,
                   PROP_W, PROP_H, PROP_TITLE_H, PROP_TAB_H, PROP_FOOT_H};

mod dialogs;
mod layout_editor;
#[cfg(feature = "plugins")]
mod plugins_page;
mod reader_page;
mod reader_latex;
mod reader_highlight;
mod reader_completion;
mod tasks_page;

include!("ui/inc/ui_01.rs");
include!("ui/inc/ui_02.rs");
include!("ui/inc/ui_03.rs");
include!("ui/inc/ui_04.rs");
include!("ui/inc/ui_05.rs");
include!("ui/inc/ui_06.rs");
include!("ui/inc/ui_07.rs");
include!("ui/inc/ui_08.rs");
include!("ui/inc/ui_09.rs");
include!("ui/inc/ui_10.rs");
include!("ui/inc/ui_11.rs");
include!("ui/inc/ui_12.rs");
include!("ui/inc/ui_13.rs");
include!("ui/inc/ui_14.rs");
include!("ui/inc/ui_15.rs");
include!("ui/inc/ui_16.rs");
include!("ui/inc/ui_17.rs");

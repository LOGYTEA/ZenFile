//! Fixed-size independent dialogs: Properties (常规 / 共享 / 安全) and the
//! file-operation progress window. Both are real OS viewports painted with the
//! shell's own primitives - semantic palette, Fluent icons, cards, hover fades.

#![allow(clippy::too_many_arguments)]

use super::*;
use crate::ops::OpUnit;
use crate::theme::{OP_W, OP_H_BAR, RENAME_FAIL_H, RENAME_FAIL_W};
use crate::app::RenameFailure;
use crate::{anim, opchart, sysinfo};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

include!("dialogs/inc/dialogs_01.rs");
include!("dialogs/inc/dialogs_02.rs");
include!("dialogs/inc/dialogs_03.rs");
include!("dialogs/inc/dialogs_04.rs");

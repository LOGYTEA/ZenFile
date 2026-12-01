//! Bounded data model: split tree, tabs, and a directory window.
//!
//! Red line: a tab owns its path/history/scroll/generation, never a full directory
//! snapshot. The directory model holds at most `MAX_ENTRIES` compact metadata rows;
//! rows outside the viewport are never painted.

use percent_encoding::{utf8_percent_encode, percent_decode_str, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Segoe MDL2 PUA glyphs needed by the state model (kept local so the core
/// component has no dependency on the shell's theme module).
mod ic {
    pub const FOLDER_FILL: char = '\u{E8D5}';
    pub const SDCARD: char = '\u{E7F1}';
    pub const PHOTO: char = '\u{E91B}';
    pub const VIDEO: char = '\u{E714}';
    pub const AUDIO: char = '\u{E8D6}';
    pub const DOCUMENT: char = '\u{E8A5}';
    pub const PACKAGE: char = '\u{E7B8}';
    pub const PAGE: char = '\u{E7C3}';
    pub const PC1: char = '\u{E977}';
    pub const FOLDER_OPEN: char = '\u{E838}';
    pub const HOME: char = '\u{E80F}';
    pub const STAR: char = '\u{E734}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const BROWSE_PHOTOS: char = '\u{E7C5}';
    pub const NETWORK: char = '\u{E968}';
}

// Physical split only: every shard is included in this same module scope.
include!("model/inc/types.rs");
include!("model/inc/layout.rs");
include!("model/inc/action.rs");
include!("model/inc/paths.rs");
include!("model/inc/tests.rs");

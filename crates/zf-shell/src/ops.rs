//! Bounded file-operation queue with atomic progress.
//!
//! Performance design (five target workloads)
//! ------------------------------------------
//! * Single large file: one `CopyFileExW` call. The kernel uses large, aligned
//!   chunks and copies attributes/timestamps/streams in the same operation;
//!   the progress callback keeps the percentage and speed moving.
//! * Single small file: one `CopyFileExW` call instead of the old
//!   `open + create + read/write + flush + metadata + set_permissions`
//!   sequence, i.e. 2-3 syscalls instead of 6-8.
//! * Many small / medium files: a bounded producer/consumer pipeline runs up
//!   to 4 files concurrently. Directory entries are classified with the
//!   cached `DirEntry::file_type()` (no extra stat), target directories are
//!   created once (HashSet cache), and no per-file permission round-trip.
//! * Many large files: the same pipeline overlaps I/O across files while each
//!   individual file still goes through the kernel fast path.
//! * Moving within one volume: `rename` short-circuits the whole tree. A
//!   directory move is O(1) - not a single file is read.
//!
//! The task queue is bounded (128 slots per worker), so a million-file tree
//! never materialises in memory. Pause / cancel are checked at every task and
//! inside the Win32 progress callback, so a multi-GB copy stops immediately.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::loader;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
include!("ops/inc/ops_01.rs");
include!("ops/inc/ops_02.rs");

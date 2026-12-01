//! `zenfile.index` — 全盘文件名索引引擎。
//!
//! 设计目标：一次后台扫描建立内存索引并落盘快照，之后所有查询都是纯内存
//! 操作（bigram 倒排 + 少量候选验证），不触碰磁盘，因此「秒搜」。
//!
//! 线程模型：
//!   * `RT.db`     RwLock<Db> —— 查询拿读锁，重建完成后一次性替换。
//!   * `RT.cfg`    Mutex<Config> —— 宿主通过 `zf_index_set` 逐项下发设置。
//!   * `RT.prog`   Mutex<Progress> —— 扫描进度 / 错误 / 是否需要重建。
//!   * `RT.stage`  Mutex<()> —— 「清空」与「扫描收尾提交」的互斥闸门，只护
//!     这两条会同时改动「内存索引 + 磁盘快照」的路径，见下。
//!   * `RT.running` / `RT.cancel` —— 原子标志，扫描线程可随时取消。
//!   * `RT.clear_gen` AtomicU64 —— 清空代号。扫描线程在启动时抓一份，
//!     收尾时比对：不相等说明扫描期间用户清空过索引，结果整体作废（不换入
//!     内存索引、也不写回快照），否则「清空后快照又被扫描写回来」。
//!
//! ## 锁序契约（HARD INVARIANT —— 改本文件前必读）
//!
//! 缺陷史（真机两次复现）：扫描进行中点「清空索引」，主窗口永久
//! `Responding=False`、CPU 冻结、快照文件删不掉。成因是三条路径以**相反
//! 方向**取锁：UI 每 500 ms 的 `status_json` / 700 ms 的 `dir_stats_json`
//! 是 `prog → db`，而 `clear_with` / `release_memory` / `load` /
//! `finish_scan` 是 `db → prog`。只要两边在任一时刻各自持着对方要的锁，
//! 就是硬死锁；再加上 Windows 的 `RwLock` 是**写者优先**（有写者在等时新
//! 读者也排队），一个慢写者就能把 UI 线程无限期挂在读锁上。
//!
//! 现在的契约只有一条，比任何「锁序表」都更强：
//!
//! ```text
//!   ① 任何临界区**只允许持有一把锁**：取到 → 拷贝 / 交换标量 → 立刻放掉。
//!      图上没有「持 A 等 B」的边，就不可能成环。这是本文件的默认写法。
//!   ② 万一将来必须同时持两把，唯一允许的顺序是
//!        prog → cfg → db          （db 最内层）
//!      且**禁止**在持有 `db` 时再去取 `prog` / `cfg` / `stage`。
//!   ③ `stage` 不是数据锁，是「清空」与「扫描收尾」这两条会同时改动
//!      「内存索引 + 磁盘快照」的路径之间的一次性闸门（`Mutex<()>`）。
//!      闸门内只允许 **O(1) 的动作**：
//!        * 一次 `db` 写锁 —— 而且只用它做 `mem::replace`（换索引）；
//!        * `fs::rename` / `fs::remove_file` 这类元数据操作（发布 / 删除快照）。
//!      **禁止**在 `stage` 内写数据（26 MB 快照必须在锁外写成 `X.tmp`，
//!      闸门里只做一次改名）；也**禁止**在 `stage` 内取 `prog` / `cfg` ——
//!      进度与配置是每帧被反复取的锁，把闸门和它们串起来只会制造排队。
//!      闸门与 `db.write` 的关系是同向的（两条路径都是「先闸门后写锁」），
//!      而且写锁只被 `mem::replace` 占用，所以这条边有界、不成环。
//!   ④ 面向 UI 线程的入口（`status_json` / `dir_stats_json`）**永不阻塞**：
//!      只用 `try_lock` / `try_read`，拿不到就立刻返回 `"state":"busy"`，
//!      宿主据此保持上一帧。UI 线程永远不允许在索引组件里排队等锁。
//!   ⑤ 世代（generation）：`clear_gen` 每次清空 +1。扫描收尾 / 快照载入
//!      都必须抓一份代号，并在 `stage` 内（发布前）比对：不一致就整份
//!      作废 —— 不换入内存、也不把快照文件发布到位。这条把「锁外落盘」
//!      留下的写回窗口彻底堵死。
//!   ⑥ 大块释放（`drop(Db)`、`Vec`）必须发生在锁外：写锁只用来
//!      `mem::replace`，否则几十 MB 的析构会把所有读者一起拖住。
//!
//! 全部代码避免 `unwrap` / `panic`：本 crate 以 `panic = "abort"` 编译，
//! 跨 FFI 的 panic 会终止整个宿主进程。

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

// 物理分片（include! 文本拼接，顺序与原单文件一致，语义零变化）。
include!("index/inc/index_body_01.rs");
include!("index/inc/index_body_02.rs");
// ---------------------------------------------------------------------------
// 纯函数单测（不需要真实磁盘扫描）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    include!("index/inc/index_tests_01.rs");
    include!("index/inc/index_tests_02.rs");
}

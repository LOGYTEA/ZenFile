
const STATE_SAVE_DEBOUNCE: Duration = Duration::from_millis(1500);
const STATE_WRITE_MUTEX_TIMEOUT_MS: u32 = 120;
/// mini 版不含菜单模糊：旧配置文件里的材质一律归零，避免出现「设置里没有
/// 入口、但菜单仍然模糊」的错位状态。
#[cfg(not(feature = "plugins"))]
fn menu_material_setting(_persisted: u8) -> u8 { Material::None.as_u8() }
#[cfg(feature = "plugins")]
fn menu_material_setting(persisted: u8) -> u8 { Material::from_u8(persisted).as_u8() }

const EXIT_SAVE_WAIT: Duration = Duration::from_millis(120);
const STATE_RETRY_INITIAL: Duration = Duration::from_millis(500);
const STATE_RETRY_MAX: Duration = Duration::from_secs(8);
const STATE_TEMP_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// How long a real exit may take before the process is ended unconditionally.
/// Covers the final state write and the tray teardown; anything longer means
/// the run loop is stranded and the user would see a headless process stacking
/// up in Task Manager.
const EXIT_WATCHDOG_GRACE: Duration = Duration::from_millis(1500);

/// Arm the one-shot exit watchdog. It runs on its own thread and is never
/// disarmed: reaching the end of the timer means the normal shutdown path gave
/// up, not that the app is still busy.
fn arm_exit_watchdog() {
    static ARMED: std::sync::Once = std::sync::Once::new();
    ARMED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("zenfile-exit-watchdog".to_string())
            .spawn(|| {
                std::thread::sleep(EXIT_WATCHDOG_GRACE);
                std::process::exit(0);
            });
        if let Err(error) = spawned {
            eprintln!("[ZenFile] failed to start the exit watchdog: {error}");
        }
    });
}

static STATE_WRITE_LOCK: Mutex<()> = Mutex::new(());
static STATE_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn should_persist_state(persist_paths: bool, hot_mode: bool) -> bool {
    persist_paths && !hot_mode
}

fn next_state_retry_delay(current: Duration) -> Duration {
    if current.is_zero() {
        STATE_RETRY_INITIAL
    } else {
        (current * 2).min(STATE_RETRY_MAX)
    }
}

/// Rebase a hot window's snapshot onto the latest state document. A field is
/// unchanged only when it equals the startup baseline; objects merge recursively
/// while every other JSON value (including arrays) is an atomic field.
fn merge_persisted_with_disk(
    current: serde_json::Value,
    baseline: &serde_json::Value,
    disk: serde_json::Value,
) -> serde_json::Value {
    if current == *baseline {
        return disk;
    }
    match (current, baseline, disk) {
        (serde_json::Value::Object(current), serde_json::Value::Object(baseline),
         serde_json::Value::Object(disk)) => {
            let mut merged = serde_json::Map::new();
            for (key, current_value) in current {
                let value = match disk.get(&key) {
                    Some(disk_value) => merge_persisted_with_disk(
                        current_value,
                        baseline.get(&key).unwrap_or(&serde_json::Value::Null),
                        disk_value.clone(),
                    ),
                    None => current_value,
                };
                merged.insert(key, value);
            }
            // Preserve forward-compatible fields unknown to this build.
            for (key, disk_value) in disk {
                merged.entry(key).or_insert(disk_value);
            }
            serde_json::Value::Object(merged)
        }
        (current, _, _) => current,
    }
}

/// Whether a handed-off hot window became the main shell or stayed detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotOwnership {
    Main,
    Detached,
}

impl HotOwnership {
    fn from_claim(claimed: Option<bool>) -> Self {
        if claimed == Some(true) { Self::Main } else { Self::Detached }
    }

    const fn persist_paths(self) -> bool {
        matches!(self, Self::Main)
    }

    const fn owns_tray(self) -> bool {
        matches!(self, Self::Main)
    }
}

/// Cancellation is deliberately just an atomic publication. The writer's RAII
/// guards own temp cleanup, and the next startup removes orphaned old temp files.
struct StateWriteControl {
    cancelled: AtomicBool,
}

impl StateWriteControl {
    fn new() -> Self {
        Self { cancelled: AtomicBool::new(false) }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn ensure_active(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            Err("state write cancelled".into())
        } else {
            Ok(())
        }
    }
}

struct StateWriteRequest {
    body: Persisted,
    /// Some only after a successful hot handoff. The worker must read and parse
    /// the latest state.json under the write lock before applying this baseline.
    merge_baseline: Option<serde_json::Value>,
    /// Ordinary snapshots write+rename only. The final exit snapshot opts into
    /// sync_all so it does not leave the writer busy after the UI has moved on.
    sync_all: bool,
    completion: std::sync::mpsc::Sender<Result<(), String>>,
    control: Arc<StateWriteControl>,
}

struct StateSaveTicket {
    generation: u64,
    receiver: std::sync::mpsc::Receiver<Result<(), String>>,
    control: Arc<StateWriteControl>,
}

impl StateSaveTicket {
    fn cancel(&self) {
        self.control.cancel();
    }
}

/// Bound ordinary persistence to one unfinished ticket. New changes only set
/// `dirty`; the next poll admits a fresh snapshot after this one completes.
#[derive(Default)]
struct StateSaveQueue {
    pending: Option<StateSaveTicket>,
}

impl StateSaveQueue {
    fn is_empty(&self) -> bool {
        self.pending.is_none()
    }

    fn pending_mut(&mut self) -> Option<&mut StateSaveTicket> {
        self.pending.as_mut()
    }

    fn push(&mut self, ticket: StateSaveTicket) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(ticket);
        true
    }

    fn take(&mut self) -> Option<StateSaveTicket> {
        self.pending.take()
    }

    fn cancel_pending(&mut self) {
        if let Some(ticket) = self.pending.take() {
            ticket.cancel();
        }
    }
}

/// One FIFO writer thread per process. Ordinary saves are admitted one at a
/// time; exit cancels the pending ordinary ticket before queuing its snapshot.
struct StateWriter {
    sender: std::sync::mpsc::Sender<StateWriteRequest>,
}

impl StateWriter {
    fn spawn(path: PathBuf) -> Self {
        cleanup_stale_state_temps(&path, SystemTime::now());
        let (sender, receiver) = std::sync::mpsc::channel::<StateWriteRequest>();
        let worker_path = path.clone();
        let spawned = std::thread::Builder::new()
            .name("zenfile-state-writer".into())
            .spawn(move || {
                while let Ok(request) = receiver.recv() {
                    if request.control.cancelled.load(Ordering::Acquire) {
                        let _ = request.completion.send(Err("state write cancelled".into()));
                        continue;
                    }
                    let result = (|| {
                        let snapshot = serde_json::to_value(&request.body).map_err(|error| {
                            format!("failed to serialize current state snapshot: {error}")
                        })?;
                        let body = serde_json::to_string_pretty(&snapshot).map_err(|error| {
                            format!("failed to serialize current state snapshot: {error}")
                        })?;
                        write_state_file_at_controlled(
                            &worker_path,
                            &body,
                            request.merge_baseline.as_ref(),
                            request.sync_all,
                            &request.control,
                        )
                    })();
                    let _ = request.completion.send(result);
                }
            });
        if let Err(error) = spawned {
            eprintln!("[ZenFile] failed to start state writer thread: {error}");
        }
        Self { sender }
    }

    fn enqueue(&self, body: Persisted, generation: u64) -> Result<StateSaveTicket, String> {
        self.enqueue_with_options(body, generation, None, false)
    }

    fn enqueue_with_options(
        &self,
        body: Persisted,
        generation: u64,
        merge_baseline: Option<serde_json::Value>,
        sync_all: bool,
    ) -> Result<StateSaveTicket, String> {
        let (completion, receiver) = std::sync::mpsc::channel();
        let control = Arc::new(StateWriteControl::new());
        self.sender
            .send(StateWriteRequest {
                body,
                merge_baseline,
                sync_all,
                completion,
                control: Arc::clone(&control),
            })
            .map_err(|_| "state writer thread is unavailable".to_string())?;
        Ok(StateSaveTicket {
            generation,
            receiver,
            control,
        })
    }
}

fn complete_before_deadline<T>(
    deadline: Instant,
    compute: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if Instant::now() >= deadline {
        return None;
    }
    let value = compute()?;
    if Instant::now() >= deadline {
        return None;
    }
    Some(value)
}

fn wait_for_state_save<T>(
    receiver: &mut std::sync::mpsc::Receiver<T>,
    deadline: Instant,
) -> Option<T> {
    receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
}

fn state_temp_path(path: &Path) -> PathBuf {
    let sequence = STATE_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state.json".to_string());
    path.with_file_name(format!(
        "{file_name}.{}.{sequence}.tmp",
        std::process::id()
    ))
}

fn state_temp_pid(target: &Path, candidate: &Path) -> Option<u32> {
    if candidate.extension().and_then(|ext| ext.to_str()) != Some("tmp") {
        return None;
    }
    let target_name = target.file_name()?.to_string_lossy();
    let candidate_name = candidate.file_name()?.to_string_lossy();
    let rest = candidate_name.strip_prefix(&format!("{target_name}."))?;
    let mut parts = rest.split('.');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let sequence = parts.next()?;
    if sequence.is_empty() || parts.next() != Some("tmp") || parts.next().is_some() {
        return None;
    }
    Some(pid)
}

#[cfg(windows)]
fn state_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Access denied still proves that the process exists.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let alive = GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(handle);
        alive
    }
}

#[cfg(not(windows))]
fn state_process_alive(pid: u32) -> bool {
    pid == std::process::id()
}

/// Remove only old temp files whose owning process is gone. A live PID is
/// always preserved, even when its temp file is older than the cutoff.
fn cleanup_stale_state_temps(target: &Path, now: SystemTime) {
    let Some(dir) = target.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
        return;
    };
    let cutoff = now
        .checked_sub(STATE_TEMP_MAX_AGE)
        .unwrap_or(std::time::UNIX_EPOCH);
    let Ok(entries) = std::fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let candidate = entry.path();
        if !entry.file_type().map(|kind| kind.is_file()).unwrap_or(false) {
            continue;
        }
        let Some(pid) = state_temp_pid(target, &candidate) else { continue; };
        if state_process_alive(pid) {
            continue;
        }
        let modified = match std::fs::metadata(&candidate).and_then(|meta| meta.modified()) {
            Ok(modified) => modified,
            Err(_) => continue,
        };
        if modified <= cutoff {
            let _ = std::fs::remove_file(&candidate);
        }
    }
}

struct TempFileGuard(Option<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(windows)]
struct NamedMutexGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for NamedMutexGuard {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by CreateMutexW and is owned solely by
        // this guard until Drop closes it exactly once. ReleaseMutex must run
        // first: another process may still hold a handle to the named object,
        // in which case CloseHandle alone leaves ownership with this thread.
        unsafe {
            use windows_sys::Win32::System::Threading::ReleaseMutex;
            let _ = ReleaseMutex(self.0);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn acquire_state_file_mutex() -> Result<Option<NamedMutexGuard>, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

    let name = std::ffi::OsStr::new("Local\\ZenFile_StateJson_Write")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // SAFETY: `name` is a valid NUL-terminated UTF-16 string and remains alive
    // for the CreateMutexW call. A null security attributes pointer requests
    // the default security descriptor.
    let handle: HANDLE = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
    if handle.is_null() {
        // SAFETY: GetLastError only reads thread-local state.
        let error = unsafe { GetLastError() };
        return Err(format!("CreateMutexW failed with Win32 error {error}"));
    }
    // SAFETY: `handle` is a live mutex handle owned by this function.
    let wait = unsafe { WaitForSingleObject(handle, STATE_WRITE_MUTEX_TIMEOUT_MS) };
    match wait {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(NamedMutexGuard(handle))),
        WAIT_TIMEOUT => {
            // SAFETY: no thread owns this handle after this close.
            unsafe { CloseHandle(handle); }
            Ok(None)
        }
        _ => {
            // SAFETY: GetLastError only reads thread-local state; the handle is
            // still owned here and is closed immediately afterwards.
            let error = unsafe { GetLastError() };
            unsafe { CloseHandle(handle); }
            Err(format!("WaitForSingleObject failed with Win32 error {error}"))
        }
    }
}

/// Atomically write one snapshot. Ordinary saves write+rename only; the final
/// exit save additionally syncs the temporary file before rename. The process
/// mutex and Windows named mutex serialize both threads and other processes.
fn write_state_file_at(path: &Path, body: &str) -> Result<(), String> {
    write_state_file_at_controlled(path, body, None, false, &StateWriteControl::new())
}

fn write_state_file_at_controlled(
    path: &Path,
    body: &str,
    merge_baseline: Option<&serde_json::Value>,
    sync_all: bool,
    control: &StateWriteControl,
) -> Result<(), String> {
    control.ensure_active()?;
    let _process_guard = STATE_WRITE_LOCK
        .lock()
        .map_err(|_| "state write mutex was poisoned".to_string())?;

    #[cfg(windows)]
    let _named_guard = match acquire_state_file_mutex()? {
        Some(guard) => guard,
        None => return Err("timed out waiting for the cross-process state write mutex".into()),
    };
    control.ensure_active()?;

    // Read + parse + recursive merge all happen on the writer thread while the
    // same locks that protect rename are held. Any failure is returned without
    // touching the target, so a corrupt/unreadable disk document can never make
    // the UI fall back to overwriting it with a stale prewarm snapshot.
    let merged_body;
    let body = if let Some(baseline) = merge_baseline {
        let latest_text = std::fs::read_to_string(path)
            .map_err(|error| format!("failed to read {} for merge: {error}", path.display()))?;
        let latest = serde_json::from_str::<serde_json::Value>(&latest_text)
            .map_err(|error| format!("failed to parse {} for merge: {error}", path.display()))?;
        let current = serde_json::from_str::<serde_json::Value>(body)
            .map_err(|error| format!("failed to parse current state snapshot for merge: {error}"))?;
        let merged = merge_persisted_with_disk(current, baseline, latest);
        merged_body = serde_json::to_string(&merged)
            .map_err(|error| format!("failed to serialize merged state snapshot: {error}"))?;
        merged_body.as_str()
    } else {
        body
    };
    control.ensure_active()?;

    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("failed to create {}: {error}", dir.display()))?;
    }

    use std::io::{ErrorKind, Write as _};
    let (tmp, mut file) = {
        let mut attempt = 0;
        loop {
            control.ensure_active()?;
            let candidate = state_temp_path(path);
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
                };
                options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
            }
            match options.open(&candidate) {
                Ok(file) => break (candidate, file),
                Err(error) if error.kind() == ErrorKind::AlreadyExists && attempt < 32 => {
                    attempt += 1;
                }
                Err(error) => {
                    return Err(format!("failed to create temporary state file: {error}"));
                }
            }
        }
    };
    let mut cleanup = TempFileGuard(Some(tmp.clone()));
    control.ensure_active()?;
    file.write_all(body.as_bytes())
        .map_err(|error| format!("failed to write temporary state file {}: {error}", tmp.display()))?;
    if sync_all {
        file.sync_all()
            .map_err(|error| format!("failed to sync temporary state file {}: {error}", tmp.display()))?;
    }
    // Cancellation is cooperative at syscall boundaries. Once write_all,
    // sync_all or rename has started it is not forcibly interrupted; the RAII
    // guard removes the temp file on every pre-rename error path.
    control.ensure_active()?;
    drop(file);
    control.ensure_active()?;
    std::fs::rename(&tmp, path)
        .map_err(|error| format!("failed to replace {}: {error}", path.display()))?;
    cleanup.0 = None;
    Ok(())
}

fn trim_due(suspended: bool, busy: bool, idle: Duration, since_trim: Duration) -> bool {
    !busy
        && since_trim >= Duration::from_secs(45)
        && (suspended || idle >= Duration::from_secs(12))
}

// ---------------------------------------------------------------------------
// 全盘索引：自动重建的门控判定（纯函数；单测见文件末尾 `index_gate_tests`）
// ---------------------------------------------------------------------------
//
// 宿主只在「周期到点 && 输入空闲 && 处于允许的时间段」三条同时成立时才自己
// 发起重建。三个条件都是**与**关系，任何一条不满足就整轮跳过——不排队、不
// 补扫，避免用户从会议/休眠回来后被连扫好几次。

/// 一帧的输入探针。单独成结构体是为了让 `frame_has_user_input` 可单测。
struct InputProbe {
    events: usize,
    pointer_delta: egui::Vec2,
    pointer_down: bool,
}

/// 本帧是否发生了键鼠输入（= 空闲计时该被重置）。
///
/// egui 的 `InputState::events` 只由窗口后端推入（指针移动、按键、滚轮、文本、
/// 拖放、焦点变化），宿主侧没有任何 `events.push`，所以「有事件」等价于「用户
/// 碰了键盘或鼠标」；纯重绘帧的 `events` 恒为空，不会被误判成活跃。
fn frame_has_user_input(p: InputProbe) -> bool {
    p.events > 0 || p.pointer_down || p.pointer_delta != egui::Vec2::ZERO
}

/// 严格的 `HH:MM` 解析，返回「当天第几分钟」。
///
/// 与插件 DLL 的 `index::parse_hhmm` 同一条规则（恰好 5 个 ASCII 字节、第 3 位
/// 是 `:`、小时 00–23、分钟 00–59）：`2:00` / `24:00` / `02:60` / 全角冒号一律
/// 非法。设置页用同一个函数做输入校验，免得「界面收下了、DLL 却不认」。
pub(crate) fn parse_hhmm(s: &str) -> Option<u32> {
    let b = s.trim().as_bytes();
    if b.len() != 5 || b[2] != b':' { return None; }
    if !b[0].is_ascii_digit() || !b[1].is_ascii_digit()
        || !b[3].is_ascii_digit() || !b[4].is_ascii_digit() { return None; }
    let h = (b[0] - b'0') as u32 * 10 + (b[1] - b'0') as u32;
    let m = (b[3] - b'0') as u32 * 10 + (b[4] - b'0') as u32;
    if h > 23 || m > 59 { return None; }
    Some(h * 60 + m)
}

/// 时间段门控：`now` 为本地时间「当天第几分钟」。
///
/// * 未开启 `auto_schedule` → 放行；
/// * 起止相等（如 02:00–02:00）→ 视为全天；
/// * `start < end` → 同一天窗口 `[start, end)`；
/// * `start > end` → **跨午夜**窗口，22:00–03:00 即 `now >= 22:00 || now < 03:00`。
///
/// 起点含、终点不含：22:00–03:00 在 02:59 允许、03:00 停止。配置非法（解析
/// 失败）时按「不限制」处理——宁可按周期扫，也不要因为输错一个字符让自动索引
/// 永久失效（用户根本不会去查这个）。
pub(crate) fn schedule_window_open(
    auto_schedule: bool, start: Option<u32>, end: Option<u32>, now: u32,
) -> bool {
    if !auto_schedule { return true; }
    let (Some(s), Some(e)) = (start, end) else { return true };
    if s == e { return true; }
    if s < e { now >= s && now < e } else { now >= s || now < e }
}

/// 空闲门控：`auto_idle` 关闭时放行；开启时要求「距最后一次键鼠输入 ≥
/// `idle_minutes` 分钟」**且**当前没有进行中的文件操作。
///
/// 这里的"空闲"是**本窗口空闲**：只统计 ZenFile 窗口内的键鼠事件（见
/// `frame_has_user_input`），用户切到别的程序里忙碌时本窗口照样算空闲。想知道
/// 系统级空闲得调 `GetLastInputInfo`，需要新依赖，本轮不做。
///
/// 复制 / 移动 / 删除 / 解压和全盘扫描抢同一批磁盘，前台操作还在跑就开扫只会
/// 让两边都变慢，所以 `ops` 一忙就一律不扫。
pub(crate) fn idle_gate_open(
    auto_idle: bool, since_input: Duration, idle_minutes: u64, ops_busy: bool,
) -> bool {
    if !auto_idle { return true; }
    if ops_busy { return false; }
    since_input >= Duration::from_secs(idle_minutes.saturating_mul(60))
}

/// 空闲门的真正起点：**最后一次本窗口键鼠输入**与**门控参数最后一次被改动**
/// 里更晚的那个。
///
/// 只用前者会在「刚打开开关 / 刚改 `idle_minutes`」时拿一个很旧的戳去比，
/// 空闲门第一帧就通过 → 立刻自动全盘重建；只用后者则用户一直在用电脑也照样
/// 开扫。取二者较晚的那个，两种情况都不会误判。
pub(crate) fn index_idle_origin(last_input: Instant, gate_at: Instant) -> Instant {
    if last_input > gate_at { last_input } else { gate_at }
}

/// 门控参数的签名：`tick_index` 每帧算一次，和上一帧的比较。
///
/// 用来判断「用户刚动过门控设置」。签名里只放**门控本身**的参数（空闲门、
/// 时间段门）：周期门有自己的时钟（`index_build_at`，每次重建都会归零），不需要
/// 参与比较；「启用 / 停用」这条边由 `sync_index_plugin` 与设置写入分支显式调用
/// `reset_index_idle` 处理。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct IndexGateSig {
    auto_idle: bool,
    idle_minutes: u64,
    auto_schedule: bool,
    start: Option<u32>,
    end: Option<u32>,
}

impl IndexGateSig {
    /// 门控参数是否与上次不同（`None` = 还没看到过，视为变化）。
    pub(crate) fn changed_from(self, prev: Option<Self>) -> bool {
        prev != Some(self)
    }
}

/// 周期门：距上次重建是否已超过 `interval_min` 分钟（0 = 只手动重建）。
pub(crate) fn interval_gate_open(interval_min: u64, since_build: Duration) -> bool {
    interval_min > 0 && since_build >= Duration::from_secs(interval_min.saturating_mul(60))
}

/// 三道门的汇总：**与**关系，全部满足才允许宿主自己发起重建。
///
/// `plugin_on` 合并了「插件启用」与 `auto_rebuild` 两个开关，`running` 保证
/// 扫描进行中不再叠一次。
pub(crate) fn index_auto_due(
    plugin_on: bool, running: bool, interval_due: bool, idle_ok: bool, window_ok: bool,
) -> bool {
    plugin_on && !running && interval_due && idle_ok && window_ok
}

/// 本地时间「当天第几分钟」。时间段门控只需要分钟精度。
fn local_minute_of_day() -> u32 {
    use chrono::Timelike;
    let t = chrono::Local::now().time();
    t.hour() * 60 + t.minute()
}

/// Translate a remappable command into the same Action the menus emit, so
/// shortcuts and mouse interactions can never drift apart.
fn cmd_action(cmd: Cmd, leaf: u64, index: usize) -> Action {
    match cmd {
        Cmd::NewTab => Action::NewTab { leaf, path: None },
        Cmd::NewWindow => Action::NewWindow { path: None },
        Cmd::DuplicateTab => Action::DuplicateTab { leaf, index },
        Cmd::DetachTab => Action::DetachTab { leaf, index },
        Cmd::CloseTab => Action::CloseTab { leaf, index },
        Cmd::CloseOtherTabs => Action::CloseOtherTabs { leaf, index },
        Cmd::CloseRightTabs => Action::CloseTabsRight { leaf, index },
        Cmd::NextTab => Action::ActivateRelative { leaf, delta: 1 },
        Cmd::PrevTab => Action::ActivateRelative { leaf, delta: -1 },
        Cmd::RefreshTab => Action::RefreshTab { leaf, index },
        Cmd::Back => Action::Back { leaf },
        Cmd::Forward => Action::Forward { leaf },
        Cmd::Up => Action::Up { leaf },
        Cmd::FocusAddress => Action::FocusAddress,
        Cmd::FocusSearch => Action::FocusSearch,
        Cmd::OpenSelected => Action::OpenSelected { leaf },
        Cmd::SelectAll => Action::SelectAll { leaf },
        Cmd::CopySel => Action::CopySel { leaf },
        Cmd::CutSel => Action::CutSel { leaf },
        Cmd::Paste => Action::Paste { leaf },
        Cmd::ShowProperties => Action::ShowPropertiesSelected { leaf },
        Cmd::DeleteSel => Action::DeleteSel { leaf },
        Cmd::RenameStart => Action::RenameStart { leaf, path: None },
        Cmd::Refresh => Action::Refresh { leaf },
        Cmd::NewFolder => Action::NewFolder { leaf },
        Cmd::CopyPath => Action::CopyPath { leaf },
        Cmd::OpenWith => Action::OpenWithCurrent { leaf },
        Cmd::ToggleHidden => Action::ToggleHidden,
        Cmd::ToggleProtected => Action::ToggleProtected,
        Cmd::OpenSettings => Action::OpenSettings,
        Cmd::ViewDetails => Action::SetViewMode(ViewMode::Details),
        Cmd::ViewList => Action::SetViewMode(ViewMode::List),
        Cmd::ViewIcons => Action::SetViewMode(ViewMode::Large),
        Cmd::TogglePreview => Action::TogglePreview,
        Cmd::Quit => Action::Quit,
    }
}

    /// 让「完全接管」的全局钩子和当前的接管方式一致。
    ///
    /// 只有 mode == 2 才装钩子；离开这个模式立刻卸掉——常驻一个全局钩子会
    /// 往每个带消息泵的进程里塞 DLL，不能当成默认状态。
fn sync_dialog_hook(app: &mut App) {
        let want = app.cfg.dialog_mode == 2;
        if want == crate::inject::hook_active() { return; }
        let ok = crate::inject::ensure_hook(want);
        crate::inject::set_hook_active(ok);
        if want && !ok {
            app.shell_feedback = Some((false, "无法注入：钩子 DLL 加载失败".to_string()));
        }
    }

    /// 重扫「注入应用」里的目录，记录每个目录里会弹文件框的组件。
fn rescan_inject(app: &mut App) {
        app.inject_scan = app.inject_dirs.iter()
            .map(|d| {
                let comps = crate::inject::scan(d);
                let names = comps.iter()
                    .map(|c| c.path.file_name().map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default())
                    .collect::<Vec<_>>();
                (d.clone(), names)
            })
            .collect();
    }

    /// 预览的键鼠输入：先在设置里捕获绑定，再判触发键。
    ///
    /// 遮罩打开时再按一次预览键 = 关闭；捕获状态下下一个键（或鼠标中键/
    /// 侧键）直接成为绑定，Esc 取消。
    fn handle_preview_input(app: &mut App, ctx: &Context) {
        // 淡出播完就真正移除（绘制那边只按 closing 算 alpha）。
        if let Some(p) = app.preview.as_ref() {
            if let Some(t) = p.closing {
                if t.elapsed().as_secs_f32() >= crate::ui::PREVIEW_EXIT_SECS {
                    app.preview = None;
                }
            }
        }
        if app.preview_capture {
            let mut picked: Option<u8> = None;
            let mut cancel = false;
            let mut events: Vec<egui::Event> = Vec::new();
            ctx.input(|i| events = i.events.clone());
            for ev in &events {
                match ev {
                    egui::Event::Key { key, pressed: true, .. } => {
                        if *key == egui::Key::Escape { cancel = true; }
                        else if let Some(c) = crate::previewkey::code_for_key(*key) {
                            picked = Some(c);
                        }
                    }
                    egui::Event::PointerButton { button, pressed: true, .. } => {
                        if let Some(c) = crate::previewkey::code_for_button(*button) {
                            picked = Some(c);
                        }
                    }
                    _ => {}
                }
            }
            if cancel {
                app.preview_capture = false;
                app.dirty = true;
            } else if let Some(code) = picked {
                app.cfg.preview_key = code;
                app.preview_capture = false;
                app.dirty = true;
            }
            return;
        }

        // 正在改名 / 输地址 / 搜索 / 有对话框时不抢键。
        let busy = app.rename.is_some() || app.address_editing || app.open_with.is_some()
            || app.confirm.is_some() || app.verify.is_some();
        if busy { return; }

        let code = app.cfg.preview_key;
        if code == 0 { return; }
        let hit = if let Some(k) = crate::previewkey::egui_key(code) {
            ctx.input(|i| i.key_pressed(k))
        } else if let Some(b) = crate::previewkey::egui_button(code) {
            ctx.input(|i| i.pointer.button_pressed(b))
        } else { false };
        if !hit { return; }

        if app.preview.is_some() {
            // 已在淡出：再按一次直接收尾，不再排队。
            let closing = app.preview.as_ref().map(|p| p.closing.is_some()).unwrap_or(false);
            app.preview = None;
            app.dirty = true;
            let _ = closing;
            return;
        }
        let entry = app.active_tab().and_then(|t| {
            let path = t.view.selection.iter().next()?.clone();
            t.view.entries.iter().find(|e| e.path == path).cloned()
        });
        if let Some(entry) = entry {
            app.preview = Some(crate::ui::PreviewState {
                entry, born: std::time::Instant::now(), closing: None,
            });
            app.dirty = true;
        }
    }



use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenCommand {
    ThisPc,
    Path(PathBuf),
}

pub fn command_path(raw: &str) -> OpenCommand {
    if raw.is_empty() { return OpenCommand::ThisPc; }
    OpenCommand::Path(PathBuf::from(raw))
}

pub fn command_bytes(command: &OpenCommand) -> Vec<u8> {
    match command {
        OpenCommand::ThisPc => Vec::new(),
        OpenCommand::Path(path) => {
            use std::os::windows::ffi::OsStrExt;
            let mut wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
            wide.push(0);
            wide.iter().flat_map(|u| u.to_le_bytes()).collect()
        }
    }
}

pub fn read_command(bytes: &[u8]) -> Option<OpenCommand> {
    if bytes.is_empty() { return Some(OpenCommand::ThisPc); }
    use std::os::windows::ffi::OsStringExt;
    let wide: Vec<u16> = bytes.as_chunks::<2>().0.iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    if wide.is_empty() || wide.last() != Some(&0) { return None; }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&wide[..wide.len() - 1]));
    Some(OpenCommand::Path(path))
}

pub fn ready_path(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.ready"))
}

pub fn command_file(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.cmd"))
}

pub fn claim_ready_file(dir: &Path, pid: u32) -> bool {
    std::fs::remove_file(ready_path(dir, pid)).is_ok()
}

pub fn write_command_file(dir: &Path, pid: u32, command: &OpenCommand) -> bool {
    let path = command_file(dir, pid);
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() { return false; }
    }
    let temp = path.with_extension("tmp");
    if std::fs::write(&temp, command_bytes(command)).is_err() { return false; }
    let _ = std::fs::remove_file(&path);
    std::fs::rename(temp, path).is_ok()
}

pub fn take_command_file(dir: &Path, pid: u32) -> Option<OpenCommand> {
    let path = command_file(dir, pid);
    let bytes = std::fs::read(&path).ok()?;
    let _ = std::fs::remove_file(path);
    read_command(&bytes)
}

pub fn dir() -> PathBuf {
    std::env::temp_dir().join(crate::edition::HOT_DIR)
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 { return false; }
    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() { return false; }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(handle);
        ok
    }
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool { pid == std::process::id() }

#[cfg(windows)]
fn allow_foreground(pid: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    unsafe { AllowSetForegroundWindow(pid) != 0 }
}

#[cfg(not(windows))]
fn allow_foreground(_pid: u32) -> bool { true }

static HOT_INSTANCE: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);

#[cfg(windows)]
pub fn claim_hot_instance() -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = std::ffi::OsStr::new(crate::edition::HOT_INSTANCE_MUTEX)
        .encode_wide().chain(std::iter::once(0)).collect::<Vec<_>>();
    unsafe {
        // Not initially owned: the handle's existence is the single-slot guard,
        // so closing it immediately frees the slot for the replacement process.
        let handle = CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr());
        if handle.is_null() { return false; }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return false;
        }
        if let Ok(mut slot) = HOT_INSTANCE.lock() { *slot = Some(handle as isize); }
        true
    }
}

#[cfg(windows)]
pub fn release_hot_instance() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    let handle = HOT_INSTANCE.lock().ok().and_then(|mut slot| slot.take());
    if let Some(handle) = handle {
        unsafe { CloseHandle(handle as HANDLE); }
    }
}

#[cfg(not(windows))]
pub fn release_hot_instance() {}

#[cfg(not(windows))]
pub fn claim_hot_instance() -> bool { true }

#[cfg(windows)]
pub fn spawn_hot() -> bool {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let Ok(exe) = std::env::current_exe() else { return false; };
    std::process::Command::new(exe)
        .arg("--hot")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok()
}

#[cfg(not(windows))]
pub fn spawn_hot() -> bool { false }

/// Atomically claim one ready hot window and hand it an open command.
/// Returns false when no live ready window exists.
pub fn try_claim(command: &OpenCommand) -> bool {
    let dir = dir();
    let Ok(entries) = std::fs::read_dir(&dir) else { return false; };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("ready") { continue; }
        let Some(pid) = path.file_stem().and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u32>().ok()) else { continue; };
        if !process_alive(pid) {
            let _ = std::fs::remove_file(path);
            continue;
        }
        // The launcher may be the only process allowed to grant foreground rights.
        if !allow_foreground(pid) { continue; }
        if !claim_ready_file(&dir, pid) { continue; }
        if write_command_file(&dir, pid, command) { return true; }
        let _ = std::fs::write(ready_path(&dir, pid), b"ready");
    }
    false
}

pub fn mark_ready(pid: u32) {
    let dir = dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(ready_path(&dir, pid), b"ready");
    }
}

fn has_ready_in(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false; };
    let mut found = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("ready") { continue; }
        let Some(pid) = path.file_stem().and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u32>().ok()) else { continue; };
        if process_alive(pid) { found = true; }
        else { let _ = std::fs::remove_file(path); }
    }
    found
}

/// Keep exactly one prewarmed window alive.
pub fn ensure_hot() {
    if !has_ready_in(&dir()) {
        // The consumed process still owns the slot for one more frame; retry
        // on a short thread instead of dropping the pool on that race.
        std::thread::spawn(|| {
            for _ in 0..20 {
                if has_ready_in(&dir()) { return; }
                if spawn_hot() { return; }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
    }
}

pub fn clear_ready(pid: u32) {
    let _ = std::fs::remove_file(ready_path(&dir(), pid));
}

pub fn take_command() -> Option<OpenCommand> {
    take_command_file(&dir(), std::process::id())
}

/// Readiness is published on the update after the first transparent frame was
/// submitted. The OS window stays visible throughout, so winit keeps dispatching
/// RedrawRequested and no synthetic visibility reset is necessary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotReadyPhase {
    Prewarming,
    AwaitingPresent,
    Ready,
}

/// Work produced by one update of the hot-window readiness state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotReadyUpdate {
    None,
    PublishReady,
}

/// Advances the readiness state machine by at most one phase per update.
pub fn advance_hot_ready_phase(phase: &mut HotReadyPhase) -> HotReadyUpdate {
    match *phase {
        HotReadyPhase::Prewarming => HotReadyUpdate::None,
        HotReadyPhase::AwaitingPresent => {
            *phase = HotReadyPhase::Ready;
            HotReadyUpdate::PublishReady
        }
        HotReadyPhase::Ready => HotReadyUpdate::None,
    }
}

impl HotReadyPhase {
    pub const fn new(hot_mode: bool) -> Self {
        if hot_mode { Self::Prewarming } else { Self::Ready }
    }

    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }

    pub const fn can_handoff(self) -> bool {
        self.is_ready()
    }

    /// Called after all draw commands for the first hot frame were submitted.
    pub fn on_frame_submitted(&mut self) {
        if matches!(self, Self::Prewarming) {
            *self = Self::AwaitingPresent;
        }
    }
}

const COMMAND_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(40);

/// Monotonic gate used by the command watcher. Keeping the deadline explicit
/// makes the rate limit testable without sleeping or relying on wall-clock
/// scheduling tolerance.
#[derive(Clone, Copy, Debug)]
struct CommandPollThrottle {
    next_poll: std::time::Instant,
}

impl CommandPollThrottle {
    fn new(now: std::time::Instant) -> Self {
        Self { next_poll: now }
    }

    fn allow(&mut self, now: std::time::Instant) -> bool {
        if now < self.next_poll {
            return false;
        }
        self.next_poll = now
            .checked_add(COMMAND_POLL_INTERVAL)
            .unwrap_or(now);
        true
    }
}

/// Watches the command file for a hidden prewarmed window. The command is still
/// consumed by `App::update`; this watcher only asks egui to run that update.
static COMMAND_WATCHER_STOPS: OnceLock<Mutex<Vec<Weak<AtomicBool>>>> = OnceLock::new();

pub struct CommandWatcher {
    dir: PathBuf,
    pid: u32,
    ctx: egui::Context,
    stop: Arc<AtomicBool>,
}

impl CommandWatcher {
    pub fn new(ctx: &egui::Context, dir: PathBuf, pid: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        COMMAND_WATCHER_STOPS
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .expect("command watcher stop registry poisoned")
            .push(Arc::downgrade(&stop));
        Self { dir, pid, ctx: ctx.clone(), stop }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn poll_once(&self) -> bool {
        if self.stop.load(Ordering::Acquire)
            || !command_file(&self.dir, self.pid).is_file()
        {
            return false;
        }
        self.ctx.request_repaint();
        true
    }
}

/// Stop every command watcher in this process. The worker observes the signal
/// within one poll interval; `poll_once` also checks it before touching disk.
pub fn stop_command_watcher() {
    if let Some(stops) = COMMAND_WATCHER_STOPS.get() {
        let mut stops = stops.lock().expect("command watcher stop registry poisoned");
        stops.retain(|stop| {
            if let Some(stop) = stop.upgrade() {
                stop.store(true, Ordering::Release);
                true
            } else {
                false
            }
        });
    }
}

/// Start the hidden-window watcher at most once for this process.
pub fn start_command_watcher(ctx: &egui::Context) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STARTED: AtomicBool = AtomicBool::new(false);

    if STARTED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return false;
    }
    let watcher = CommandWatcher::new(ctx, dir(), std::process::id());
    let spawned = std::thread::Builder::new()
        .name("zenfile-hot-command-watch".into())
        .spawn(move || {
            let mut throttle = CommandPollThrottle::new(std::time::Instant::now());
            loop {
                if watcher.stop.load(Ordering::Acquire) {
                    break;
                }
                if throttle.allow(std::time::Instant::now()) {
                    watcher.poll_once();
                }
                // Sleep on every iteration, including while a command is still
                // pending consumption, so the watcher never busy-spins.
                std::thread::sleep(COMMAND_POLL_INTERVAL);
            }
        });
    if spawned.is_err() {
        STARTED.store(false, Ordering::Release);
        return false;
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotHandoffAction {
    Title(String),
    AllowVisible,
    Visible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotHandoffPhase {
    Title,
    AwaitingTitle,
    AllowVisible,
    Visible,
    AwaitingPresent,
    RebuildReady,
    Complete,
}

/// Orders the viewport commands that turn a prewarmed window into the visible
/// shell, then defers creation of its replacement until this frame is presented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotHandoff {
    title: String,
    phase: HotHandoffPhase,
}

impl HotHandoff {
    /// Construct a handoff only after the transparent first frame presented.
    pub fn for_ready_phase(title: String, phase: HotReadyPhase) -> Option<Self> {
        phase.can_handoff().then_some(Self { title, phase: HotHandoffPhase::Title })
    }

    pub fn next_action(&mut self) -> Option<HotHandoffAction> {
        match self.phase {
            HotHandoffPhase::Title => {
                self.phase = HotHandoffPhase::AwaitingTitle;
                Some(HotHandoffAction::Title(self.title.clone()))
            }
            HotHandoffPhase::AwaitingTitle => {
                self.phase = HotHandoffPhase::AllowVisible;
                None
            }
            HotHandoffPhase::AllowVisible => {
                self.phase = HotHandoffPhase::Visible;
                Some(HotHandoffAction::AllowVisible)
            }
            HotHandoffPhase::Visible => {
                self.phase = HotHandoffPhase::AwaitingPresent;
                Some(HotHandoffAction::Visible)
            }
            _ => None,
        }
    }

    /// Called at the start of the next update, after the handoff frame present.
    pub fn on_frame_presented(&mut self) -> bool {
        if self.phase != HotHandoffPhase::AwaitingPresent {
            return false;
        }
        self.phase = HotHandoffPhase::RebuildReady;
        true
    }

    pub fn take_rebuild_request(&mut self) -> bool {
        if self.phase != HotHandoffPhase::RebuildReady {
            return false;
        }
        self.phase = HotHandoffPhase::Complete;
        true
    }

    pub const fn is_complete(&self) -> bool {
        matches!(self.phase, HotHandoffPhase::Complete)
    }
}

/// Complete a handoff only after its visibility frame has presented. The old
/// process must release the single-instance slot before asking for a replacement
/// hot window, otherwise another `ensure_hot` caller can lose the race.
pub fn complete_hot_handoff_after_present(
    handoff: &mut HotHandoff,
    release_instance: impl FnOnce(),
    ensure_hot: impl FnOnce(),
) -> bool {
    if !handoff.on_frame_presented() {
        return false;
    }
    release_instance();
    if handoff.take_rebuild_request() {
        ensure_hot();
    }
    handoff.is_complete()
}

#[cfg(windows)]
pub fn stop_hot() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    let Ok(entries) = std::fs::read_dir(dir()) else { return; };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("ready") { continue; }
        let Some(pid) = path.file_stem().and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u32>().ok()) else { continue; };
        unsafe {
            let handle: HANDLE = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                TerminateProcess(handle, 0);
                CloseHandle(handle);
            }
        }
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(not(windows))]
pub fn stop_hot() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_round_trips_this_pc_and_paths() {
        for command in [OpenCommand::ThisPc, OpenCommand::Path(PathBuf::from(r"D:\音乐 1"))] {
            let bytes = command_bytes(&command);
            assert_eq!(read_command(&bytes), Some(command));
        }
    }

    #[test]
    fn malformed_command_is_rejected() {
        assert!(read_command(b"x").is_none());
        assert!(read_command(&[b'x', 0, b'y', 0]).is_none());
    }

    #[test]
    fn ready_and_command_files_are_pid_scoped() {
        let dir = Path::new(r"C:\Temp");
        assert_eq!(ready_path(dir, 7), dir.join("7.ready"));
        assert_eq!(command_file(dir, 7), dir.join("7.cmd"));
        assert_ne!(ready_path(dir, 7), ready_path(dir, 8));
    }

    #[test]
    fn ready_file_can_only_be_claimed_once() {
        let dir = std::env::temp_dir().join(format!("zf-hot-claim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(ready_path(&dir, 7), b"ready").unwrap();
        assert!(claim_ready_file(&dir, 7));
        assert!(!claim_ready_file(&dir, 7));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn command_file_can_only_be_consumed_once() {
        let dir = std::env::temp_dir().join(format!("zf-hot-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let command = OpenCommand::Path(PathBuf::from(r"D:\a.txt"));
        assert!(write_command_file(&dir, 7, &command));
        assert_eq!(take_command_file(&dir, 7), Some(command));
        assert_eq!(take_command_file(&dir, 7), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn process_liveness_rejects_invalid_pids() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(0));
        assert!(!process_alive(u32::MAX));
    }

    #[test]
    fn hot_instance_slot_is_released_for_the_replacement() {
        // 互斥体是**进程级全局**的：真实运行的 ZenFile（含其预热窗口）会
        // 占着同一个槽位。那种情况下本测试断言的不是「代码坏了」而是
        // 「机器上有个正在运行的实例」，必须跳过，否则每次开着软件跑
        // 测试都会假失败。
        if !claim_hot_instance() {
            eprintln!("skip: another live ZenFile holds the hot slot");
            return;
        }
        assert!(!claim_hot_instance(), "a second hot window must be rejected");
        release_hot_instance();
        assert!(claim_hot_instance(), "replacement must be able to claim the slot");
        release_hot_instance();
    }

    #[test]
    fn ready_scan_ignores_dead_pids() {
        let dir = std::env::temp_dir().join(format!("zf-hot-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(ready_path(&dir, std::process::id()), b"ready").unwrap();
        std::fs::write(ready_path(&dir, u32::MAX), b"ready").unwrap();
        assert!(has_ready_in(&dir));
        assert!(!ready_path(&dir, u32::MAX).exists(), "dead ready file must be removed");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn command_watcher_wakes_context_and_leaves_consumption_to_update() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hot-watch-{}-{unique}",
            std::process::id(),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ctx = egui::Context::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let callback_wakes = Arc::clone(&wakes);
        ctx.set_request_repaint_callback(move |_| {
            callback_wakes.fetch_add(1, Ordering::Relaxed);
        });
        let watcher = CommandWatcher::new(&ctx, dir.clone(), 77);

        assert!(!watcher.poll_once(), "an absent command must not wake the UI");
        assert!(write_command_file(&dir, 77, &OpenCommand::ThisPc));
        assert!(watcher.poll_once(), "a command must wake the hidden UI");
        assert!(wakes.load(Ordering::Relaxed) > 0, "repaint was not requested");
        assert_eq!(
            take_command_file(&dir, 77),
            Some(OpenCommand::ThisPc),
            "the watcher must leave consumption to App::update",
        );
        assert!(!watcher.poll_once(), "the consumed command must stop waking the UI");

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stopped_command_watcher_does_not_request_repaint() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hot-watch-stopped-{}-{unique}",
            std::process::id(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let callback_wakes = Arc::clone(&wakes);
        ctx.set_request_repaint_callback(move |_| {
            callback_wakes.fetch_add(1, Ordering::Relaxed);
        });
        let watcher = CommandWatcher::new(&ctx, dir.clone(), 78);
        watcher.stop();
        assert!(write_command_file(&dir, 78, &OpenCommand::ThisPc));
        assert!(!watcher.poll_once(), "a stopped watcher must ignore pending commands");
        assert_eq!(wakes.load(Ordering::Relaxed), 0, "stop must prevent repaint requests");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn command_poll_throttle_caps_polls_at_25_per_second() {
        let start = std::time::Instant::now();
        let mut throttle = CommandPollThrottle::new(start);
        let polls = (0..1000)
            .filter(|millis| throttle.allow(start + std::time::Duration::from_millis(*millis)))
            .count();
        assert_eq!(polls, 25, "a pending command must not cause a busy-wait loop");
    }

    #[test]
    fn command_poll_throttle_rejects_bursts_between_intervals() {
        let start = std::time::Instant::now();
        let mut throttle = CommandPollThrottle::new(start);
        assert!(throttle.allow(start));
        assert!(!throttle.allow(start + std::time::Duration::from_millis(39)));
        assert!(throttle.allow(start + std::time::Duration::from_millis(40)));
        assert!(!throttle.allow(start + std::time::Duration::from_millis(79)));
        assert!(throttle.allow(start + std::time::Duration::from_millis(80)));
    }

    #[test]
    fn ready_is_published_on_the_update_after_the_first_frame() {
        let mut phase = HotReadyPhase::new(true);
        assert_eq!(advance_hot_ready_phase(&mut phase), HotReadyUpdate::None);
        assert_eq!(phase, HotReadyPhase::Prewarming);
        phase.on_frame_submitted();
        assert_eq!(phase, HotReadyPhase::AwaitingPresent);
        assert!(!phase.is_ready());
        assert!(!phase.can_handoff());

        assert_eq!(
            advance_hot_ready_phase(&mut phase),
            HotReadyUpdate::PublishReady
        );
        assert_eq!(phase, HotReadyPhase::Ready);
        assert!(phase.is_ready());
        assert!(phase.can_handoff());
        assert_eq!(advance_hot_ready_phase(&mut phase), HotReadyUpdate::None);
    }

    #[test]
    fn handoff_waits_an_update_between_title_and_visibility() {
        assert!(HotHandoff::for_ready_phase("ZenFile — Docs".into(), HotReadyPhase::Prewarming).is_none());
        assert!(HotHandoff::for_ready_phase("ZenFile — Docs".into(), HotReadyPhase::AwaitingPresent).is_none());
        let mut handoff = HotHandoff::for_ready_phase(
            "ZenFile — Docs".into(),
            HotReadyPhase::Ready,
        ).expect("first-frame presentation permits handoff");
        assert_eq!(handoff.next_action(), Some(HotHandoffAction::Title("ZenFile — Docs".into())));
        assert_eq!(handoff.next_action(), None, "title must reach winit before visibility changes");
        assert_eq!(handoff.next_action(), Some(HotHandoffAction::AllowVisible));
        assert_eq!(handoff.next_action(), Some(HotHandoffAction::Visible));
        assert_eq!(handoff.next_action(), None);
    }

    #[test]
    fn non_hot_phase_is_ready_without_frame_gating() {
        let mut phase = HotReadyPhase::new(false);
        assert_eq!(phase, HotReadyPhase::Ready);
        assert!(phase.is_ready());
        phase.on_frame_submitted();
        assert_eq!(phase, HotReadyPhase::Ready);
        assert_eq!(advance_hot_ready_phase(&mut phase), HotReadyUpdate::None);
        assert_eq!(advance_hot_ready_phase(&mut phase), HotReadyUpdate::None);
    }

    #[test]
    fn handoff_allows_visibility_before_requesting_viewport_show() {
        let mut handoff = HotHandoff::for_ready_phase("ZenFile — Docs".into(), HotReadyPhase::Ready).unwrap();
        assert_eq!(
            handoff.next_action(),
            Some(HotHandoffAction::Title("ZenFile — Docs".into())),
        );
        assert_eq!(handoff.next_action(), None);
        assert_eq!(handoff.next_action(), Some(HotHandoffAction::AllowVisible));
        assert_eq!(handoff.next_action(), Some(HotHandoffAction::Visible));
        assert_eq!(handoff.next_action(), None);
    }

    #[test]
    fn handoff_completion_releases_instance_before_rebuild() {
        use std::cell::RefCell;

        let events = RefCell::new(Vec::new());
        let mut handoff = HotHandoff::for_ready_phase("ZenFile — Docs".into(), HotReadyPhase::Ready).unwrap();
        assert!(!complete_hot_handoff_after_present(
            &mut handoff,
            || events.borrow_mut().push("release"),
            || events.borrow_mut().push("ensure"),
        ));
        assert!(handoff.next_action().is_some());
        assert!(handoff.next_action().is_none(), "title gets one update to reach winit");
        assert!(handoff.next_action().is_some());
        assert!(handoff.next_action().is_some());
        assert!(complete_hot_handoff_after_present(
            &mut handoff,
            || events.borrow_mut().push("release"),
            || events.borrow_mut().push("ensure"),
        ));
        assert_eq!(*events.borrow(), ["release", "ensure"]);
        assert!(handoff.is_complete());
    }

    #[test]
    fn handoff_defers_replacement_hot_window_until_present() {
        let mut handoff = HotHandoff::for_ready_phase("ZenFile — Docs".into(), HotReadyPhase::Ready).unwrap();
        assert!(!handoff.on_frame_presented(), "commands have not been sent yet");
        assert!(handoff.next_action().is_some());
        assert!(handoff.next_action().is_none(), "title gets one update to reach winit");
        assert!(handoff.next_action().is_some());
        assert!(!handoff.take_rebuild_request(), "must not rebuild in the handoff frame");
        assert!(!handoff.on_frame_presented(), "Visible(true) has not been sent yet");
        assert!(handoff.next_action().is_some(), "Visible(true) follows the title update");
        assert!(!handoff.take_rebuild_request(), "must not rebuild in the handoff frame");
        assert!(handoff.on_frame_presented());
        assert!(handoff.take_rebuild_request(), "the next presented frame may rebuild");
        assert!(!handoff.take_rebuild_request(), "rebuild must only be requested once");
        assert!(handoff.is_complete());
    }
}

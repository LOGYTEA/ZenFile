//! Video thumbnails, made in a separate process.
//!
//! Shell thumbnail providers are third-party decoders: they crash and hang on
//! damaged or unusual files, whoever wrote them, and a hang inside the
//! thumbnail worker stops every picture behind it. So the call that waits on
//! Windows' provider runs in `ZenFile.exe --thumb-host`, never in this
//! process:
//!
//! * A request past [`TIMEOUT`] means the host is stuck on that file. It is
//!   killed and the file counts as having no thumbnail; the next request starts
//!   a fresh host.
//! * A host that exits mid-request (a crash, or its idle exit racing the
//!   request) gets the request once more in a new host. Failing again, the file
//!   counts as having none.
//! * A host that can't start (blocked by policy or antivirus) isn't retried for
//!   [`SPAWN_COOLDOWN`], and files asked for meanwhile are not marked as having
//!   none.
//! * Hosts live in a job object that ends them when ZenFile ends, even one
//!   stuck in a decoder.
//! * A host with nothing to do for [`IDLE`] exits; the next request starts
//!   another.
//!
//! Transport is one JSON message per line over stdin/stdout; the picture comes
//! back compressed ([`crate::thumbdisk::encode`]) as hex. Only the background
//! thumbnail worker talks to it.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Starts ZenFile.exe as a thumbnail host only: no window, no tray, no app.
pub const HOST_ARG: &str = "--thumb-host";
/// Longest a thumbnail may take; a cold frame of a large 8K video takes a
/// few seconds.
const TIMEOUT: Duration = Duration::from_secs(8);
/// The host exits after this long without a request.
const IDLE: Duration = Duration::from_secs(60);
/// After a host failed to start, how long before trying again.
const SPAWN_COOLDOWN: Duration = Duration::from_secs(60);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    id: u64,
    path: PathBuf,
    max_side: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct Reply {
    id: u64,
    /// The compressed picture as hex, `None` when Windows has no thumbnail.
    picture: Option<String>,
}

/// Why no answer came about the file itself.
#[derive(Debug)]
pub enum HostError {
    /// The host process couldn't be started (or recently couldn't).
    #[allow(dead_code)]
    Unavailable(String),
}

// ───────────────────────── Host side ─────────────────────────

/// Entry point of `ZenFile.exe --thumb-host`: answers requests until ZenFile
/// closes its input or none comes for [`IDLE`].
pub fn run() {
    let (tx, rx) = std::sync::mpsc::channel::<Request>();
    let _ = std::thread::Builder::new()
        .name("thumb-host-in".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if let Ok(request) = serde_json::from_str::<Request>(&line) {
                    if tx.send(request).is_err() {
                        break;
                    }
                }
            }
        });
    let mut out = std::io::stdout().lock();
    while let Ok(request) = rx.recv_timeout(IDLE) {
        let picture = make(&request.path, request.max_side)
            .and_then(|t| crate::thumbdisk::encode(&t))
            .map(|bytes| to_hex(&bytes));
        let reply = Reply { id: request.id, picture };
        let Ok(line) = serde_json::to_string(&reply) else { continue };
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
}

fn make(path: &Path, max_side: u32) -> Option<crate::thumbdisk::Thumbnail> {
    let (rgba, w, h) = crate::loader::video_preview(path, max_side)?;
    Some(crate::thumbdisk::Thumbnail { width: w, height: h, rgba })
}

// ───────────────────────── ZenFile side ─────────────────────────

struct Host {
    child: Child,
    stdin: ChildStdin,
    replies: std::sync::mpsc::Receiver<Reply>,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct State {
    host: Option<Host>,
    next_id: u64,
    /// Until when not to try starting a host again.
    blocked_until: Option<Instant>,
}

/// The running host and its bookkeeping.
fn state() -> &'static std::sync::Mutex<State> {
    static STATE: OnceLock<std::sync::Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new(State::default()))
}

/// Windows' thumbnail for a video, from the host process. `Ok(None)` when the
/// file has none (unsupported format, no codec, or decoding it hung or crashed
/// twice).
pub fn video_thumbnail(path: &Path, max_side: u32)
    -> Result<Option<crate::thumbdisk::Thumbnail>, HostError> {
    // One request at a time: the lock is held until the answer is in.
    let Ok(mut guard) = state().lock() else {
        return Err(HostError::Unavailable("host state poisoned".into()));
    };
    ask(&mut guard, path, max_side)
}

fn ask(state: &mut State, path: &Path, max_side: u32)
    -> Result<Option<crate::thumbdisk::Thumbnail>, HostError> {
    for attempt in 0..2 {
        if state.host.is_none() {
            if state.blocked_until.is_some_and(|t| Instant::now() < t) {
                return Err(HostError::Unavailable("started recently and failed".into()));
            }
            match spawn() {
                Ok(host) => {
                    state.blocked_until = None;
                    state.host = Some(host);
                }
                Err(err) => {
                    state.blocked_until = Some(Instant::now() + SPAWN_COOLDOWN);
                    return Err(HostError::Unavailable(err));
                }
            }
        }
        state.next_id += 1;
        let id = state.next_id;
        let line = serde_json::to_string(&Request {
            id,
            path: path.to_path_buf(),
            max_side,
        })
        .map_err(|e| HostError::Unavailable(e.to_string()))?;
        let Some(host) = state.host.as_mut() else { continue };
        // A host that exited while idle fails the write: start a new one and
        // send once more.
        if writeln!(host.stdin, "{line}")
            .and_then(|()| host.stdin.flush())
            .is_err()
        {
            state.host = None;
            continue;
        }
        loop {
            match host.replies.recv_timeout(TIMEOUT) {
                Ok(reply) if reply.id == id => {
                    return Ok(reply
                        .picture
                        .and_then(|hex| from_hex(&hex))
                        .and_then(|bytes| crate::thumbdisk::decode(&bytes)));
                }
                // A late answer to a request given up on before.
                Ok(_) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // Stuck on this file: the host is ended and the file has
                    // no thumbnail this run.
                    state.host = None;
                    return Ok(None);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    // Crashed on this file, or its idle exit raced the request:
                    // once more.
                    state.host = None;
                    let _ = attempt;
                    break;
                }
            }
        }
    }
    Ok(None)
}

/// The command that starts a host: this executable with [`HOST_ARG`].
fn host_command() -> std::io::Result<Command> {
    let exe = std::env::current_exe()?;
    let mut command = Command::new(exe);
    command.arg(HOST_ARG);
    Ok(command)
}

fn spawn() -> Result<Host, String> {
    let mut child = host_command()
        .map_err(|e| e.to_string())?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .spawn()
        .map_err(|e| e.to_string())?;
    end_with_zenfile(&child);
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        return Err("no pipes to the thumbnail host".into());
    };
    let (tx, replies) = std::sync::mpsc::channel::<Reply>();
    std::thread::Builder::new()
        .name("thumb-host-read".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Ok(reply) = serde_json::from_str::<Reply>(&line) {
                    if tx.send(reply).is_err() {
                        break;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Host { child, stdin, replies })
}

/// The job hosts run in, created once and kept open until ZenFile exits (as a
/// raw value: handles aren't `Send`).
static JOB: OnceLock<Option<isize>> = OnceLock::new();

/// Puts the host in a job object that ends its processes when ZenFile's last
/// handle to it closes, which happens however ZenFile exits. Without it a host
/// stuck in a decoder would outlive ZenFile.
fn end_with_zenfile(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    let job = JOB.get_or_init(|| unsafe {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, SetInformationJobObject, JobObjectExtendedLimitInformation,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            // Keep the handle open anyway; assignment below is what matters.
        }
        Some(job as isize)
    });
    if let Some(job) = *job {
        let ok = unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                job as *mut std::ffi::c_void,
                child.as_raw_handle(),
            )
        };
        if ok == 0 {
            // Not fatal: the host still dies when its pipes close.
        }
    }
}

fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let bytes = [0u8, 1, 15, 16, 127, 128, 254, 255];
        assert_eq!(to_hex(&bytes), "00010f107f80feff");
        assert_eq!(from_hex(&to_hex(&bytes)).as_deref(), Some(&bytes[..]));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }
}

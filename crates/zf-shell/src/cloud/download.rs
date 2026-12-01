use super::provider::{CloudError, CloudManager, DownloadTarget, RemoteEntry};
use crate::ops::{control, Progress, CANCEL_TOKEN};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PART_SIZE: usize = 1024 * 1024;
const PART_SIZE_U64: u64 = PART_SIZE as u64;
const RESUME_VERSION: u32 = 1;
const MAX_RESUME_BYTES: u64 = 64 * 1024;
const PROGRESS_WINDOW: Duration = Duration::from_millis(16);
const DOWNLOAD_INACTIVITY_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TOTAL_TIMEOUT: Duration = super::http::DOWNLOAD_GLOBAL_TIMEOUT;
const DOWNLOAD_CONTROL_POLL: Duration = Duration::from_millis(40);
const DOWNLOAD_CHANNEL_CAPACITY: usize = 2;
const WORKER_STACK_BYTES: usize = 512 * 1024;
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct DownloadSpec {
    pub provider: String,
    pub remote_path: String,
    pub dest: PathBuf,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResumeRecord {
    pub version: u32,
    pub provider: String,
    pub remote_id: String,
    pub size: u64,
    pub etag: Option<String>,
    pub part_size: u64,
    pub completed_parts: Vec<u64>,
}

pub fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

pub fn resume_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_os_string();
    name.push(".zenfile-resume.json");
    PathBuf::from(name)
}

pub(crate) fn validate_download_spec(spec: &DownloadSpec) -> Result<(), String> {
    if zenfile_core::model::cloud_provider_root(&spec.provider).is_none() {
        return Err("云盘 Provider 标识无效".into());
    }
    let remote = spec.remote_path.strip_prefix('/').unwrap_or("");
    if remote.is_empty()
        || !spec.remote_path.starts_with('/')
        || zenfile_core::model::cloud_at(&spec.provider, remote).is_none()
    {
        return Err("云文件远程路径无效".into());
    }
    validate_destination(&spec.dest)
}

fn validate_destination(dest: &Path) -> Result<(), String> {
    let local_drive = match dest.components().next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => false,
    };
    let local_absolute = dest.is_absolute()
        && local_drive
        && !dest
            .components()
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir));
    if !local_absolute {
        return Err("下载目标必须是本地绝对路径".into());
    }
    let Some(name) = dest.file_name().and_then(|name| name.to_str()) else {
        return Err("下载目标文件名无效".into());
    };
    let invalid_chars = name.chars().any(|ch| {
        ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    });
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.starts_with("COM")
            && stem[3..].bytes().all(|byte| byte.is_ascii_digit())
            && matches!(stem.as_bytes().get(3), Some(b'1'..=b'9')))
        || (stem.starts_with("LPT")
            && stem[3..].bytes().all(|byte| byte.is_ascii_digit())
            && matches!(stem.as_bytes().get(3), Some(b'1'..=b'9')));
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
        || invalid_chars
        || reserved
    {
        return Err("下载目标文件名无效".into());
    }
    Ok(())
}

pub fn run(
    p: &Arc<Progress>,
    spec: &DownloadSpec,
    manager: &Arc<CloudManager>,
) -> Result<(), String> {
    validate_download_spec(spec)?;
    control(p)?;
    let session = manager
        .load_session(&spec.provider)
        .map_err(sanitize_cloud_error)?
        .ok_or_else(|| "请先登录云盘账号".to_owned())?;
    if session.provider != spec.provider {
        return Err("云盘登录账号与 Provider 不匹配".into());
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if session
        .expires_at
        .is_some_and(|expires_at| expires_at <= now)
    {
        return Err("云盘登录已过期，请重新登录".into());
    }
    let provider = manager
        .provider(&spec.provider)
        .ok_or_else(|| "云盘 Provider 暂不可用".to_owned())?;
    let remote = remote_entry_for_download(spec);
    let target = provider
        .download_target(&session, &remote)
        .map_err(sanitize_cloud_error)?;
    if target.size != spec.size {
        return Err("云文件大小已变化，请刷新后重试".into());
    }
    run_resolved(p, spec, &target)
}

fn remote_entry_for_download(spec: &DownloadSpec) -> RemoteEntry {
    let remote_path = spec.remote_path.trim_start_matches('/');
    RemoteEntry {
        id: remote_path.to_owned(),
        name: remote_path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned(),
        path: spec.remote_path.clone(),
        is_dir: false,
        size: spec.size,
        modified: 0,
    }
}

pub fn run_resolved(
    p: &Arc<Progress>,
    spec: &DownloadSpec,
    target: &DownloadTarget,
) -> Result<(), String> {
    run_resolved_with_budgets(
        p,
        spec,
        target,
        DOWNLOAD_INACTIVITY_TIMEOUT,
        DOWNLOAD_TOTAL_TIMEOUT,
    )
}

fn run_resolved_with_budgets(
    p: &Arc<Progress>,
    spec: &DownloadSpec,
    target: &DownloadTarget,
    inactivity_timeout: Duration,
    total_timeout: Duration,
) -> Result<(), String> {
    validate_download_spec(spec)?;
    if target.size != spec.size {
        return Err("云文件大小已变化，请刷新后重试".into());
    }
    let parent = spec
        .dest
        .parent()
        .ok_or_else(|| "下载目标目录无效".to_owned())?;
    fs::create_dir_all(parent).map_err(|_| "无法创建下载目录".to_owned())?;

    let part = part_path(&spec.dest);
    let resume = resume_path(&spec.dest);
    let part_len = match fs::metadata(&part) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == ErrorKind::NotFound => 0,
        Err(_) => return Err("无法读取下载进度文件".into()),
    };
    let loaded = load_resume(&resume, spec, target, part_len);
    let can_resume = target.supports_range
        && loaded
            .as_ref()
            .is_some_and(|record| completed_bytes(record).is_some_and(|bytes| bytes > 0));
    let mut record = if can_resume {
        loaded.expect("matching resume record was validated")
    } else {
        empty_record(spec, target)
    };
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&part)
        .map_err(|_| "无法打开下载进度文件".to_owned())?;

    let mut position = if can_resume {
        completed_bytes(&record).unwrap_or(0)
    } else {
        restart_file(&mut file, &mut record, p, &resume)?;
        0
    };
    file.seek(SeekFrom::Start(position))
        .map_err(|_| "无法定位下载进度文件".to_owned())?;
    p.done.store(position, Ordering::Relaxed);

    if position == spec.size {
        control(p)?;
        return finish_download(p, spec, file, &part, &resume);
    }

    control(p)?;
    let client = super::http::HttpClient::new().map_err(sanitize_cloud_error)?;
    let range = target.supports_range.then(|| format!("bytes={position}-"));
    let (status, content_range, body) =
        open_response(&client, target, range.as_deref(), total_timeout)?;
    let expected_content_range = range
        .as_ref()
        .map(|_| format!("bytes {position}-{}/{}", spec.size - 1, spec.size));
    let invalid_partial = range.is_some()
        && status == 206
        && content_range.as_deref() != expected_content_range.as_deref();

    if (range.is_some() && status == 416) || invalid_partial {
        drop(body);
        restart_file(&mut file, &mut record, p, &resume)?;
        position = 0;
        let (status, _, body) = open_response(&client, target, None, total_timeout)?;
        if status != 200 {
            return Err(sanitize_status(status));
        }
        return write_response(
            p,
            spec,
            file,
            body,
            record,
            &part,
            &resume,
            position,
            inactivity_timeout,
            total_timeout,
        );
    }

    match (range.as_deref(), status) {
        (Some(_), 206) => {}
        (Some(_), 200) => {
            restart_file(&mut file, &mut record, p, &resume)?;
            position = 0;
        }
        (None, 200) => {}
        _ => return Err(sanitize_status(status)),
    }
    write_response(
        p,
        spec,
        file,
        body,
        record,
        &part,
        &resume,
        position,
        inactivity_timeout,
        total_timeout,
    )
}

fn empty_record(spec: &DownloadSpec, target: &DownloadTarget) -> ResumeRecord {
    ResumeRecord {
        version: RESUME_VERSION,
        provider: spec.provider.clone(),
        remote_id: spec.remote_path.clone(),
        size: spec.size,
        etag: target.etag.clone(),
        part_size: PART_SIZE_U64,
        completed_parts: Vec::new(),
    }
}

fn load_resume(
    path: &Path,
    spec: &DownloadSpec,
    target: &DownloadTarget,
    part_len: u64,
) -> Option<ResumeRecord> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_RESUME_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RESUME_BYTES {
        return None;
    }
    let record: ResumeRecord = serde_json::from_slice(&bytes).ok()?;
    let remote_etag = target.etag.as_deref()?;
    if record.version != RESUME_VERSION
        || record.provider != spec.provider
        || record.remote_id != spec.remote_path
        || record.size != spec.size
        || record.etag.as_deref() != Some(remote_etag)
        || record.part_size != PART_SIZE_U64
        || part_len > spec.size
    {
        return None;
    }
    let part_count = spec.size.div_ceil(PART_SIZE_U64);
    if record.completed_parts.len() as u64 > part_count
        || record
            .completed_parts
            .iter()
            .enumerate()
            .any(|(index, part)| *part != index as u64)
    {
        return None;
    }
    let completed = (record.completed_parts.len() as u64).checked_mul(PART_SIZE_U64)?;
    if completed > part_len {
        return None;
    }
    Some(record)
}

fn completed_bytes(record: &ResumeRecord) -> Option<u64> {
    (record.completed_parts.len() as u64).checked_mul(record.part_size)
}

fn restart_file(
    file: &mut File,
    record: &mut ResumeRecord,
    p: &Arc<Progress>,
    resume: &Path,
) -> Result<(), String> {
    file.set_len(0)
        .and_then(|()| file.seek(SeekFrom::Start(0)))
        .map_err(|_| "无法重置下载进度文件".to_owned())?;
    record.completed_parts.clear();
    persist_resume_at(resume, record)?;
    p.done.store(0, Ordering::Relaxed);
    Ok(())
}

fn open_response(
    client: &super::http::HttpClient,
    target: &DownloadTarget,
    range: Option<&str>,
    total_timeout: Duration,
) -> Result<(u16, Option<String>, ureq::Body), String> {
    let range = range.map(str::to_owned);
    let mut headers: Vec<(&str, &str)> = target
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    if let Some(range) = &range {
        headers.push(("Range", range));
    }
    client
        .open_stream_with_status_with_global_timeout(&target.url, &headers, total_timeout)
        .map_err(sanitize_cloud_error)
}

enum DownloadEvent {
    Chunk(Vec<u8>),
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DownloadReadError {
    Cancelled,
    Interrupted,
    TimedOut,
}

fn download_read_error_text(error: DownloadReadError) -> String {
    match error {
        DownloadReadError::Cancelled => CANCEL_TOKEN.into(),
        DownloadReadError::Interrupted => "云盘下载连接中断".into(),
        DownloadReadError::TimedOut => "云盘下载超时，请检查网络后重试".into(),
    }
}

struct DownloadReader {
    events: Receiver<DownloadEvent>,
    buffered: Vec<u8>,
    buffered_at: usize,
    last_activity: Instant,
    deadline: Instant,
    inactivity_timeout: Duration,
    terminal: Arc<Mutex<Option<DownloadReadError>>>,
    _producer_done: Receiver<()>,
}

impl DownloadReader {
    fn start(
        body: ureq::Body,
        inactivity_timeout: Duration,
        total_timeout: Duration,
    ) -> Result<Self, String> {
        let (event_tx, events) = mpsc::sync_channel(DOWNLOAD_CHANNEL_CAPACITY);
        let (done_tx, producer_done) = mpsc::channel();
        let terminal = Arc::new(Mutex::new(None));
        let worker_terminal = Arc::clone(&terminal);
        let now = Instant::now();
        let deadline = now.checked_add(total_timeout).unwrap_or(now);
        let producer_deadline = deadline;
        std::thread::Builder::new()
            .name("zenfile-cloud-download-reader".into())
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || {
                let mut reader = body.into_reader();
                let mut buffer = vec![0_u8; PART_SIZE];
                let result = (|| -> Result<(), DownloadReadError> {
                    loop {
                        if Instant::now() >= producer_deadline {
                            return Err(DownloadReadError::TimedOut);
                        }
                        let read = match reader.read(&mut buffer) {
                            Ok(read) => read,
                            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                            Err(error) if error.kind() == ErrorKind::TimedOut => {
                                return Err(DownloadReadError::TimedOut);
                            }
                            Err(_) => return Err(DownloadReadError::Interrupted),
                        };
                        if read == 0 {
                            return Ok(());
                        }
                        if Instant::now() >= producer_deadline {
                            return Err(DownloadReadError::TimedOut);
                        }
                        if send_download_event(
                            &event_tx,
                            DownloadEvent::Chunk(buffer[..read].to_vec()),
                            producer_deadline,
                        )
                        .is_err()
                        {
                            return Err(if Instant::now() >= producer_deadline {
                                DownloadReadError::TimedOut
                            } else {
                                DownloadReadError::Interrupted
                            });
                        }
                    }
                })();
                if let Ok(mut guard) = worker_terminal.lock() {
                    *guard = result.err();
                }
                let _ = send_download_event(&event_tx, DownloadEvent::End, producer_deadline);
                let _ = done_tx.send(());
            })
            .map_err(|_| "无法启动云盘下载读取器".to_owned())?;
        Ok(Self {
            events,
            buffered: Vec::new(),
            buffered_at: 0,
            last_activity: now,
            deadline,
            inactivity_timeout,
            terminal,
            _producer_done: producer_done,
        })
    }

    fn terminal_error(&self) -> DownloadReadError {
        self.terminal
            .lock()
            .ok()
            .and_then(|terminal| *terminal)
            .unwrap_or(DownloadReadError::Interrupted)
    }

    fn read_exact_controlled(
        &mut self,
        p: &Arc<Progress>,
        output: &mut [u8],
    ) -> Result<(), DownloadReadError> {
        let mut written = 0;
        while written < output.len() {
            let was_paused = p.paused.load(Ordering::Relaxed);
            control(p).map_err(|_| DownloadReadError::Cancelled)?;
            if was_paused {
                self.last_activity = Instant::now();
            }
            if Instant::now() >= self.deadline {
                return Err(DownloadReadError::TimedOut);
            }
            if self.buffered_at < self.buffered.len() {
                let count = (output.len() - written)
                    .min(self.buffered.len() - self.buffered_at);
                output[written..written + count]
                    .copy_from_slice(&self.buffered[self.buffered_at..self.buffered_at + count]);
                self.buffered_at += count;
                written += count;
                continue;
            }

            let mut event = match self.events.try_recv() {
                Ok(event) => Some(event),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(self.terminal_error());
                }
            };
            if event.is_none() {
                let now = Instant::now();
                if now >= self.deadline {
                    return Err(DownloadReadError::TimedOut);
                }
                let inactivity_deadline = self
                    .last_activity
                    .checked_add(self.inactivity_timeout)
                    .unwrap_or(now);
                if now >= inactivity_deadline {
                    return Err(DownloadReadError::TimedOut);
                }
                let wake_at = self
                    .deadline
                    .min(inactivity_deadline)
                    .min(now + DOWNLOAD_CONTROL_POLL);
                let wait = wake_at.saturating_duration_since(now);
                if wait.is_zero() {
                    continue;
                }
                match self.events.recv_timeout(wait) {
                    Ok(received) => event = Some(received),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(self.terminal_error());
                    }
                }
            }
            match event {
                Some(DownloadEvent::Chunk(chunk)) => {
                    if Instant::now() >= self.deadline {
                        return Err(DownloadReadError::TimedOut);
                    }
                    self.buffered = chunk;
                    self.buffered_at = 0;
                    self.last_activity = Instant::now();
                }
                Some(DownloadEvent::End) => return Err(self.terminal_error()),
                None => {}
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn wait_for_producer(&self, timeout: Duration) -> bool {
        matches!(
            self._producer_done.recv_timeout(timeout),
            Ok(()) | Err(RecvTimeoutError::Disconnected)
        )
    }
}

fn send_download_event(
    sender: &SyncSender<DownloadEvent>,
    mut event: DownloadEvent,
    deadline: Instant,
) -> Result<(), ()> {
    loop {
        match sender.try_send(event) {
            Ok(()) => return Ok(()),
            Err(mpsc::TrySendError::Disconnected(_)) => return Err(()),
            Err(mpsc::TrySendError::Full(returned)) => event = returned,
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(());
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

#[allow(clippy::too_many_arguments)]
fn write_response(
    p: &Arc<Progress>,
    spec: &DownloadSpec,
    mut file: File,
    body: ureq::Body,
    mut record: ResumeRecord,
    part: &Path,
    resume: &Path,
    mut position: u64,
    inactivity_timeout: Duration,
    total_timeout: Duration,
) -> Result<(), String> {
    let mut reader = DownloadReader::start(body, inactivity_timeout, total_timeout)?;
    let mut pending = 0_u64;
    let mut last_publish = Instant::now();
    let result = (|| {
        let mut buffer = vec![0_u8; PART_SIZE];
        while position < spec.size {
            control(p)?;
            let want = (spec.size - position).min(PART_SIZE_U64) as usize;
            reader
                .read_exact_controlled(p, &mut buffer[..want])
                .map_err(download_read_error_text)?;
            control(p)?;
            file.write_all(&buffer[..want])
                .map_err(|_| "无法写入下载进度文件".to_owned())?;
            position += want as u64;
            pending += want as u64;
            let now = Instant::now();
            if now.duration_since(last_publish) >= PROGRESS_WINDOW || position == spec.size {
                p.done.fetch_add(pending, Ordering::Relaxed);
                pending = 0;
                last_publish = now;
            }
            if position.is_multiple_of(PART_SIZE_U64) {
                file.sync_all()
                    .map_err(|_| "无法同步下载进度文件".to_owned())?;
                record.completed_parts.push(position / PART_SIZE_U64 - 1);
                persist_resume_at(resume, &record)?;
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        if pending > 0 {
            p.done.fetch_add(pending, Ordering::Relaxed);
        }
        return Err(error);
    }
    finish_download(p, spec, file, part, resume)
}

fn finish_download(
    p: &Arc<Progress>,
    spec: &DownloadSpec,
    mut file: File,
    part: &Path,
    resume: &Path,
) -> Result<(), String> {
    control(p)?;
    file.flush()
        .and_then(|()| file.sync_all())
        .map_err(|_| "无法刷新下载文件".to_owned())?;
    let length = file
        .metadata()
        .map_err(|_| "无法校验下载文件长度".to_owned())?
        .len();
    if length != spec.size {
        return Err("下载文件长度与云端不一致".into());
    }
    drop(file);
    rename_new(part, &spec.dest)?;
    match fs::remove_file(resume) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => crate::notify::push("下载已完成，但无法清理续传记录".into(), false),
    }
    p.done.store(spec.size, Ordering::Relaxed);
    p.files_done.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn persist_resume_at(path: &Path, record: &ResumeRecord) -> Result<(), String> {
    let bytes = serde_json::to_vec(record).map_err(|_| "无法序列化下载续传记录".to_owned())?;
    let parent = path
        .parent()
        .ok_or_else(|| "下载续传记录目录无效".to_owned())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "下载续传记录文件名无效".to_owned())?;
    let temp = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let mut created = false;
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|_| "无法创建临时续传记录".to_owned())?;
        created = true;
        file.write_all(&bytes)
            .map_err(|_| "无法写入临时续传记录".to_owned())?;
        file.sync_all()
            .map_err(|_| "无法同步临时续传记录".to_owned())?;
        drop(file);
        fs::rename(&temp, path).map_err(|_| "无法更新下载续传记录".to_owned())?;
        Ok(())
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn rename_new(from: &Path, to: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
    let moved = unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), 0) };
    if moved != 0 {
        return Ok(());
    }
    let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    if code == 183 {
        Err("目标文件已存在，未覆盖".into())
    } else {
        Err("无法完成下载文件".into())
    }
}

fn sanitize_cloud_error(error: CloudError) -> String {
    match error {
        CloudError::AuthExpired => "云盘登录已过期，请重新登录".into(),
        CloudError::RateLimited => "云盘服务请求过于频繁，请稍后重试".into(),
        CloudError::Cancelled => CANCEL_TOKEN.into(),
        CloudError::Protocol(_) => "云盘服务返回无效响应".into(),
        CloudError::Network(_) => "云盘网络请求失败".into(),
        CloudError::Io(_) => "云盘下载存储操作失败".into(),
        CloudError::Unsupported(_) => "云盘服务不支持此下载".into(),
    }
}

fn sanitize_status(status: u16) -> String {
    match status {
        401 | 403 => "云盘登录已过期，请重新登录".into(),
        429 => "云盘服务请求过于频繁，请稍后重试".into(),
        400..=599 => format!("云盘服务返回 HTTP {status}"),
        _ => "云盘服务返回意外状态".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{OpKind, Progress, CANCEL_TOKEN};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const PART_SIZE: usize = 1024 * 1024;
    const FILE_SIZE: usize = 4 * 1024 * 1024;
    static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

    #[derive(Clone, Copy, Debug)]
    enum RangeMode {
        Partial,
        Full,
        Unsatisfiable,
        MalformedRange,
        WrongOffsetRange,
        MissingRange,
        WrongEndRange,
        WrongTotalRange,
    }

    fn deterministic_body(size: usize) -> Vec<u8> {
        let pattern = b"0123456789abcdef";
        (0..size)
            .map(|index| pattern[index % pattern.len()])
            .collect()
    }

    fn read_request(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let header_end = loop {
            let mut chunk = [0_u8; 1024];
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "test request ended before headers");
            request.extend_from_slice(&chunk[..read]);
            assert!(request.len() <= 16 * 1024, "test request headers too large");
            if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        String::from_utf8(request[..header_end].to_vec()).unwrap()
    }

    fn range_header(request: &str) -> Option<&str> {
        request.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("range").then(|| value.trim())
        })
    }

    fn range_server_with_mode(
        size: usize,
        mode: RangeMode,
        expected_requests: usize,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        thread::spawn(move || {
            let body = deterministic_body(size);
            for _ in 0..expected_requests {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                let range = range_header(&request).map(str::to_owned);
                captured.lock().unwrap().push(request);
                let (status, response_body, extra_headers) = match (mode, range.as_deref()) {
                    (RangeMode::Partial, Some(value)) => {
                        let start = value
                            .strip_prefix("bytes=")
                            .and_then(|value| value.strip_suffix('-'))
                            .and_then(|value| value.parse::<usize>().ok())
                            .unwrap_or_else(|| panic!("invalid test Range: {value}"));
                        assert!(start < size, "test Range starts beyond body");
                        (
                            "206 Partial Content".to_owned(),
                            body[start..].to_vec(),
                            vec![
                                format!("Content-Range: bytes {}-{}/{}", start, size - 1, size),
                                "Accept-Ranges: bytes".to_owned(),
                            ],
                        )
                    }
                    (RangeMode::MalformedRange, Some(_))
                    | (RangeMode::WrongOffsetRange, Some(_))
                    | (RangeMode::MissingRange, Some(_))
                    | (RangeMode::WrongEndRange, Some(_))
                    | (RangeMode::WrongTotalRange, Some(_)) => {
                        let start = range
                            .as_deref()
                            .and_then(|value| value.strip_prefix("bytes="))
                            .and_then(|value| value.strip_suffix('-'))
                            .and_then(|value| value.parse::<usize>().ok())
                            .unwrap_or_else(|| panic!("invalid test Range: {range:?}"));
                        let (response_body, content_range) = match mode {
                            RangeMode::WrongOffsetRange => (
                                vec![b'X'; size - start],
                                Some(format!("bytes 0-{}/{}", size - start - 1, size)),
                            ),
                            RangeMode::MissingRange => (body[start..].to_vec(), None),
                            RangeMode::WrongEndRange => (
                                body[start..].to_vec(),
                                Some(format!("bytes {}-{}/{}", start, size - 2, size)),
                            ),
                            RangeMode::WrongTotalRange => (
                                body[start..].to_vec(),
                                Some(format!("bytes {}-{}/{}", start, size - 1, size + 1)),
                            ),
                            _ => (body[start..].to_vec(), Some("bytes malformed".to_owned())),
                        };
                        let mut headers = Vec::new();
                        if let Some(content_range) = content_range {
                            headers.push(format!("Content-Range: {content_range}"));
                        }
                        ("206 Partial Content".to_owned(), response_body, headers)
                    }
                    (RangeMode::Full, _)
                    | (RangeMode::Partial, None)
                    | (RangeMode::MalformedRange, None)
                    | (RangeMode::WrongOffsetRange, None)
                    | (RangeMode::MissingRange, None)
                    | (RangeMode::WrongEndRange, None)
                    | (RangeMode::WrongTotalRange, None) => (
                        "200 OK".to_owned(),
                        body.clone(),
                        vec!["Accept-Ranges: bytes".to_owned()],
                    ),
                    (RangeMode::Unsatisfiable, Some(_)) => (
                        "416 Range Not Satisfiable".to_owned(),
                        Vec::new(),
                        vec![format!("Content-Range: bytes */{size}")],
                    ),
                    (RangeMode::Unsatisfiable, None) => (
                        "200 OK".to_owned(),
                        body.clone(),
                        vec!["Accept-Ranges: bytes".to_owned()],
                    ),
                };
                let mut response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nETag: \"etag-1\"\r\nConnection: close\r\n",
                    response_body.len()
                );
                for header in extra_headers {
                    response.push_str(&header);
                    response.push_str("\r\n");
                }
                response.push_str("\r\n");
                stream.write_all(response.as_bytes()).unwrap();
                stream.write_all(&response_body).unwrap();
                stream.flush().unwrap();
            }
        });
        (format!("http://{address}"), requests)
    }

    fn range_server(size: usize) -> (String, Arc<Mutex<Vec<String>>>) {
        range_server_with_mode(size, RangeMode::Partial, 1)
    }

    struct StalledServer {
        url: String,
        headers_ready: mpsc::Receiver<()>,
        release_body: mpsc::Sender<()>,
        handle: thread::JoinHandle<()>,
    }

    impl StalledServer {
        fn finish(self) {
            let _ = self.release_body.send(());
            self.handle.join().expect("join stalled test server");
        }
    }

    fn stalled_server() -> StalledServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (headers_ready_tx, headers_ready) = mpsc::channel();
        let (release_body, release_body_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _request = read_request(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {FILE_SIZE}\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(b"X").unwrap();
            stream.flush().unwrap();
            headers_ready_tx.send(()).unwrap();
            let _ = release_body_rx.recv_timeout(Duration::from_secs(5));
        });
        StalledServer {
            url: format!("http://{address}"),
            headers_ready,
            release_body,
            handle,
        }
    }

    fn unique_temp_dir() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "zf-task7-download-{}-{nonce}-{sequence}",
            std::process::id()
        ))
    }

    fn test_progress(kind: OpKind, total: u64) -> Arc<Progress> {
        Arc::new(Progress {
            id: 1,
            kind,
            label: "download".into(),
            detail: String::new(),
            started: Instant::now(),
            done: Arc::new(AtomicU64::new(0)),
            total,
            total_live: Arc::new(AtomicU64::new(0)),
            counting: AtomicBool::new(false),
            unit: crate::ops::OpUnit::Bytes,
            total_bytes: total,
            files_done: Arc::new(AtomicUsize::new(0)),
            files_total: 1,
            skipped: Arc::new(AtomicUsize::new(0)),
            finished: Arc::new(AtomicBool::new(false)),
            policy: Arc::new(Mutex::new(zenfile_core::model::CopyPolicy::Single)),
            effective_policy: Arc::new(Mutex::new(zenfile_core::model::CopyPolicy::Single)),
            auto_candidate: Arc::new(Mutex::new(None)),
            auto_tried: Arc::new(Mutex::new(Vec::new())),
            thread_limit: 1,
            finished_at: Arc::new(Mutex::new(None)),
            reported: AtomicBool::new(false),
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
        })
    }

    fn run_with_target(
        p: &Arc<Progress>,
        spec: &DownloadSpec,
        url: String,
        etag: Option<String>,
        supports_range: bool,
    ) -> Result<(), String> {
        let target = DownloadTarget {
            url,
            headers: Vec::new(),
            size: p.total,
            etag,
            supports_range,
        };
        run_resolved(p, spec, &target)
    }

    fn run_with_target_budgets(
        p: &Arc<Progress>,
        spec: &DownloadSpec,
        url: String,
        inactivity: Duration,
        total: Duration,
    ) -> Result<(), String> {
        let target = DownloadTarget {
            url,
            headers: Vec::new(),
            size: p.total,
            etag: None,
            supports_range: true,
        };
        run_resolved_with_budgets(p, spec, &target, inactivity, total)
    }

    fn seed_resume(dest: &std::path::Path, etag: &str) {
        seed_resume_with_etag(dest, Some(etag));
    }

    fn seed_resume_with_etag(dest: &std::path::Path, etag: Option<&str>) {
        std::fs::write(part_path(dest), vec![0_u8; PART_SIZE]).unwrap();
        std::fs::write(
            resume_path(dest),
            serde_json::to_vec(&ResumeRecord {
                version: 1,
                provider: "mock".into(),
                remote_id: "/readme.txt".into(),
                size: FILE_SIZE as u64,
                etag: etag.map(str::to_owned),
                part_size: PART_SIZE as u64,
                completed_parts: vec![0],
            })
            .unwrap(),
        )
        .unwrap();
    }

    fn spec_in(dir: &std::path::Path) -> DownloadSpec {
        DownloadSpec {
            provider: "mock".into(),
            remote_path: "/readme.txt".into(),
            dest: dir.join("file.bin"),
            size: FILE_SIZE as u64,
        }
    }

    #[test]
    fn download_writes_exact_bytes_and_removes_resume_record() {
        let (url, _requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);

        run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        assert_eq!(
            std::fs::metadata(&spec.dest).unwrap().len(),
            FILE_SIZE as u64
        );
        assert!(!part_path(&spec.dest).exists());
        assert!(!resume_path(&spec.dest).exists());
        assert_eq!(p.done.load(Ordering::Relaxed), FILE_SIZE as u64);
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_resume_uses_range_for_matching_etag() {
        let (url, requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        seed_resume(&spec.dest, "etag-1");

        run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

        let captured = requests.lock().unwrap();
        assert_eq!(range_header(&captured[0]), Some("bytes=1048576-"));
        assert_ne!(range_header(&captured[0]), Some("bytes=0-"));
        let bytes = std::fs::read(&spec.dest).unwrap();
        let expected = deterministic_body(FILE_SIZE);
        assert_eq!(bytes.len(), expected.len());
        assert!(
            bytes[PART_SIZE..] == expected[PART_SIZE..],
            "resumed suffix differs"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_resume_restarts_when_etag_changes() {
        let (url, requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        seed_resume(&spec.dest, "old-etag");

        run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

        assert_eq!(range_header(&requests.lock().unwrap()[0]), Some("bytes=0-"));
        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_resume_restarts_when_validator_is_missing() {
        let (url, requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        seed_resume_with_etag(&spec.dest, None);

        run_with_target(&p, &spec, url, None, true).unwrap();

        assert_eq!(range_header(&requests.lock().unwrap()[0]), Some("bytes=0-"));
        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancelled_download_keeps_part_and_resume_record() {
        let (url, _requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        p.cancelled.store(true, Ordering::Relaxed);

        let err = run_with_target(&p, &spec, url, None, true).unwrap_err();

        assert_eq!(err, CANCEL_TOKEN);
        assert!(part_path(&spec.dest).exists());
        assert!(resume_path(&spec.dest).exists());
        assert!(!spec.dest.exists());
        assert_eq!(p.files_done.load(Ordering::Relaxed), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn disconnected_reader_preserves_producer_timeout_classification() {
        let (event_tx, events) = mpsc::sync_channel(1);
        drop(event_tx);
        let (_done_tx, producer_done) = mpsc::channel();
        let terminal = Arc::new(Mutex::new(Some(DownloadReadError::TimedOut)));
        let now = Instant::now();
        let mut reader = DownloadReader {
            events,
            buffered: Vec::new(),
            buffered_at: 0,
            last_activity: now,
            deadline: now + Duration::from_secs(1),
            inactivity_timeout: Duration::from_secs(1),
            terminal,
            _producer_done: producer_done,
        };
        let p = test_progress(OpKind::Download, 1);

        let error = reader.read_exact_controlled(&p, &mut [0_u8; 1]).unwrap_err();

        assert_eq!(error, DownloadReadError::TimedOut);
    }

    #[test]
    fn stalled_download_cancel_returns_promptly() {
        let server = stalled_server();
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        let worker_progress = Arc::clone(&p);
        let worker_spec = spec.clone();
        let url = server.url.clone();
        let (result_tx, result_rx) = mpsc::channel();
        thread::spawn(move || {
            result_tx
                .send(run_with_target(
                    &worker_progress,
                    &worker_spec,
                    url,
                    None,
                    true,
                ))
                .unwrap();
        });

        server
            .headers_ready
            .recv_timeout(Duration::from_secs(5))
            .expect("receive stalled response headers");
        thread::sleep(Duration::from_millis(100));
        p.cancelled.store(true, Ordering::Relaxed);
        match result_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(result) => assert_eq!(result.unwrap_err(), CANCEL_TOKEN),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                server.finish();
                let late = result_rx.recv_timeout(Duration::from_secs(2));
                panic!("cancel did not interrupt stalled body read; late result: {late:?}");
            }
            Err(error) => panic!("download worker disconnected: {error}"),
        }
        server.finish();
        assert!(!spec.dest.exists());
        assert!(part_path(&spec.dest).exists());
        assert_eq!(p.files_done.load(Ordering::Relaxed), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stalled_download_without_cancel_returns_sanitized_timeout() {
        let server = stalled_server();
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        let started = Instant::now();

        let error = run_with_target_budgets(
            &p,
            &spec,
            server.url.clone(),
            Duration::from_millis(100),
            Duration::from_secs(1),
        )
        .unwrap_err();

        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(error, "云盘下载超时，请检查网络后重试");
        assert!(!error.contains("127.0.0.1"));
        server.finish();
        assert!(!spec.dest.exists());
        assert_eq!(p.files_done.load(Ordering::Relaxed), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stalled_body_producer_exits_at_independent_global_deadline() {
        let server = stalled_server();
        let client = super::super::http::HttpClient::new().unwrap();
        let (_status, _range, body) = client
            .open_stream_with_status_with_global_timeout(
                &server.url,
                &[],
                Duration::from_millis(300),
            )
            .unwrap();
        server
            .headers_ready
            .recv_timeout(Duration::from_secs(5))
            .expect("receive stalled response headers");
        let reader = DownloadReader::start(body, Duration::from_secs(5), Duration::from_millis(300));

        assert!(
            reader.unwrap().wait_for_producer(Duration::from_secs(1)),
            "blocked producer must exit when ureq's independent global deadline expires"
        );
        server.finish();
    }

    #[test]
    fn normal_download_passes_with_short_configurable_budgets() {
        let (url, _requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);

        run_with_target_budgets(
            &p,
            &spec,
            url,
            Duration::from_millis(100),
            Duration::from_secs(2),
        )
        .unwrap();

        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_range_200_restarts_instead_of_appending() {
        let (url, requests) = range_server_with_mode(FILE_SIZE, RangeMode::Full, 1);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        seed_resume(&spec.dest, "etag-1");

        run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

        assert_eq!(
            range_header(&requests.lock().unwrap()[0]),
            Some("bytes=1048576-")
        );
        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_invalid_content_range_restarts_without_range() {
        for mode in [
            RangeMode::MalformedRange,
            RangeMode::WrongOffsetRange,
            RangeMode::MissingRange,
            RangeMode::WrongEndRange,
            RangeMode::WrongTotalRange,
        ] {
            let (url, requests) = range_server_with_mode(FILE_SIZE, mode, 2);
            let dir = unique_temp_dir();
            std::fs::create_dir(&dir).unwrap();
            let spec = spec_in(&dir);
            let p = test_progress(OpKind::Download, FILE_SIZE as u64);
            seed_resume(&spec.dest, "etag-1");

            run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

            let captured = requests.lock().unwrap();
            assert_eq!(captured.len(), 2, "{mode:?} must trigger a safe restart");
            assert_eq!(range_header(&captured[0]), Some("bytes=1048576-"));
            assert!(range_header(&captured[1]).is_none());
            assert_eq!(
                std::fs::read(&spec.dest).unwrap(),
                deterministic_body(FILE_SIZE),
                "{mode:?} restart must produce exact deterministic output"
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn download_unsupported_range_restarts_without_range_header() {
        let (url, requests) = range_server_with_mode(FILE_SIZE, RangeMode::Unsatisfiable, 2);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        seed_resume(&spec.dest, "etag-1");

        run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

        let captured = requests.lock().unwrap();
        assert_eq!(range_header(&captured[0]), Some("bytes=1048576-"));
        assert!(range_header(&captured[1]).is_none());
        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_does_not_resume_without_range_support() {
        let (url, requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        seed_resume(&spec.dest, "etag-1");

        run_with_target(&p, &spec, url, Some("etag-1".into()), false).unwrap();

        assert!(range_header(&requests.lock().unwrap()[0]).is_none());
        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_malformed_resume_metadata_restarts_from_zero() {
        let (url, requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        std::fs::write(part_path(&spec.dest), vec![0_u8; PART_SIZE]).unwrap();
        std::fs::write(resume_path(&spec.dest), b"{malformed").unwrap();

        run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

        assert_eq!(range_header(&requests.lock().unwrap()[0]), Some("bytes=0-"));
        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_truncated_completed_part_restarts_from_zero() {
        let (url, requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        seed_resume(&spec.dest, "etag-1");
        File::create(part_path(&spec.dest))
            .unwrap()
            .set_len(17)
            .unwrap();

        run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();

        assert_eq!(range_header(&requests.lock().unwrap()[0]), Some("bytes=0-"));
        assert_eq!(
            std::fs::read(&spec.dest).unwrap(),
            deterministic_body(FILE_SIZE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn successful_final_rename_ignores_resume_cleanup_failure() {
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        let expected = deterministic_body(FILE_SIZE);
        std::fs::write(part_path(&spec.dest), &expected).unwrap();
        std::fs::create_dir(resume_path(&spec.dest)).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(part_path(&spec.dest))
            .unwrap();

        finish_download(
            &p,
            &spec,
            file,
            &part_path(&spec.dest),
            &resume_path(&spec.dest),
        )
        .expect("final rename is complete even when resume cleanup fails");

        assert_eq!(std::fs::read(&spec.dest).unwrap(), expected);
        assert!(!part_path(&spec.dest).exists());
        assert!(resume_path(&spec.dest).is_dir());
        assert_eq!(p.done.load(Ordering::Relaxed), FILE_SIZE as u64);
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_never_overwrites_existing_final_destination() {
        let (url, _requests) = range_server(FILE_SIZE);
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        std::fs::write(&spec.dest, b"keep-existing").unwrap();

        let error = run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap_err();

        assert!(!error.is_empty());
        assert_eq!(std::fs::read(&spec.dest).unwrap(), b"keep-existing");
        assert!(part_path(&spec.dest).exists());
        assert!(resume_path(&spec.dest).exists());
        assert_eq!(p.files_done.load(Ordering::Relaxed), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_transport_errors_are_sanitized() {
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);

        let error = run_with_target(
            &p,
            &spec,
            "http://127.0.0.1:1/file?token=do-not-leak".into(),
            None,
            true,
        )
        .unwrap_err();

        assert!(!error.contains("do-not-leak"));
        assert!(!error.contains("token"));
        assert!(!error.contains("127.0.0.1"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_remote_entry_uses_nested_remote_path_not_local_destination_name() {
        let spec = DownloadSpec {
            provider: "mock".into(),
            remote_path: "/docs/说明.txt".into(),
            dest: PathBuf::from(r"C:\Downloads\local-copy.bin"),
            size: 1024 * 1024,
        };

        let remote = remote_entry_for_download(&spec);

        assert_eq!(remote.id, "docs/说明.txt");
        assert_eq!(remote.name, "说明.txt");
        assert_eq!(remote.path, "/docs/说明.txt");
        assert!(!remote.is_dir);
        assert_eq!(remote.size, 1024 * 1024);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn download_run_resolves_nested_mock_file_from_remote_path() {
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let manager = Arc::new(CloudManager::with_vault(crate::cloud::creds::Vault::new(
            dir.join("vault"),
        )));
        manager.sessions.lock().unwrap().insert(
            "mock".into(),
            crate::cloud::provider::Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: None,
            },
        );
        let spec = DownloadSpec {
            provider: "mock".into(),
            remote_path: "/docs/说明.txt".into(),
            dest: dir.join("说明.txt"),
            size: 1024 * 1024,
        };
        let p = test_progress(OpKind::Download, spec.size);

        run(&p, &spec, &manager).unwrap();

        let bytes = std::fs::read(&spec.dest).unwrap();
        assert_eq!(bytes.len(), 1024 * 1024);
        assert_eq!(&bytes[..16], b"0123456789abcdef");
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn download_resume_record_never_contains_url_or_auth_headers() {
        let dir = unique_temp_dir();
        std::fs::create_dir(&dir).unwrap();
        let spec = spec_in(&dir);
        let p = test_progress(OpKind::Download, FILE_SIZE as u64);
        p.cancelled.store(true, Ordering::Relaxed);
        let target = DownloadTarget {
            url: "http://127.0.0.1:1/file?signature=url-secret".into(),
            headers: vec![("Authorization".into(), "Bearer header-secret".into())],
            size: FILE_SIZE as u64,
            etag: Some("etag-1".into()),
            supports_range: true,
        };

        assert_eq!(run_resolved(&p, &spec, &target).unwrap_err(), CANCEL_TOKEN);

        let record = std::fs::read(resume_path(&spec.dest)).unwrap();
        let text = String::from_utf8(record).unwrap();
        assert!(!text.contains("url-secret"));
        assert!(!text.contains("header-secret"));
        assert!(!text.contains("Authorization"));
        assert!(!text.contains("http://"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

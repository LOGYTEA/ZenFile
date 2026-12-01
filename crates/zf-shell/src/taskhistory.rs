//! Small, bounded local history store for the Task Manager history tab.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_POINTS: usize = 100_000;
const RECORD_EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TopProcess {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
    pub memory: u64,
    pub io: u64,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Point {
    pub at: u64,
    pub cpu: f32,
    pub memory_pct: f32,
    pub disk_read: u64,
    pub disk_write: u64,
    pub net_in: u64,
    pub net_out: u64,
    pub processes: usize,
    pub threads: u64,
    pub top: Vec<TopProcess>,
}

#[derive(Default)]
struct State {
    points: VecDeque<Point>,
    loaded: bool,
    last: Option<SystemTime>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn path() -> PathBuf {
    path_public()
}

pub fn path_public() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(std::env::temp_dir));
    base.join(crate::edition::PRODUCT).join("task_history.jsonl")
}

fn load(state: &mut State) {
    if state.loaded { return; }
    state.loaded = true;
    let Ok(file) = std::fs::File::open(path()) else { return };
    let cutoff = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(crate::taskprefs::get().history_days as u64 * 86_400);
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(point) = serde_json::from_str::<Point>(&line) else { continue };
        if point.at >= cutoff { state.points.push_back(point); }
    }
    while state.points.len() > MAX_POINTS { state.points.pop_front(); }
    state.last = state.points.back().map(|p| UNIX_EPOCH + Duration::from_secs(p.at));
}

pub fn points() -> Vec<Point> {
    let Ok(mut s) = state().lock() else { return Vec::new() };
    load(&mut s);
    s.points.iter().cloned().collect()
}

pub fn sample() {
    if !crate::taskprefs::get().history_enabled { return; }
    let now = SystemTime::now();
    {
        let Ok(mut s) = state().lock() else { return };
        load(&mut s);
        if s.last.map(|t| now.duration_since(t).unwrap_or_default() < RECORD_EVERY).unwrap_or(false) {
            return;
        }
        s.last = Some(now);
    }

    let hw = crate::sysmon::snapshot().unwrap_or_default();
    let proc = crate::procman::snapshot().unwrap_or_default();
    let mut top: Vec<TopProcess> = proc.procs.iter().map(|p| TopProcess {
        pid: p.pid, name: p.name.clone(), cpu: p.cpu, memory: p.mem, io: p.io_rate,
    }).collect();
    top.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal)
        .then(b.memory.cmp(&a.memory)));
    top.truncate(20);
    let point = Point {
        at: now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        cpu: proc.total_cpu,
        memory_pct: if proc.total_ram > 0 {
            proc.used_ram as f32 / proc.total_ram as f32 * 100.0
        } else { 0.0 },
        disk_read: hw.disks.iter().map(|d| d.read_bps).sum(),
        disk_write: hw.disks.iter().map(|d| d.write_bps).sum(),
        net_in: hw.nics.iter().map(|n| n.recv_bps).sum(),
        net_out: hw.nics.iter().map(|n| n.send_bps).sum(),
        processes: proc.procs.len(),
        threads: proc.procs.iter().map(|p| p.threads as u64).sum(),
        top,
    };
    let line = serde_json::to_string(&point).unwrap_or_default();
    if let Some(parent) = path().parent() { let _ = std::fs::create_dir_all(parent); }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path()) {
        let _ = writeln!(f, "{line}");
    }
    if let Ok(mut s) = state().lock() {
        s.points.push_back(point);
        while s.points.len() > MAX_POINTS { s.points.pop_front(); }
    }
}

pub fn clear() {
    let _ = std::fs::remove_file(path());
    if let Ok(mut s) = state().lock() {
        s.points.clear();
        s.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{Point, TopProcess};

    #[test]
    fn point_round_trips_without_losing_process_identity() {
        let p = Point {
            at: 1, cpu: 2.0, memory_pct: 3.0, disk_read: 4, disk_write: 5,
            net_in: 6, net_out: 7, processes: 1, threads: 2,
            top: vec![TopProcess { pid: 42, name: "x.exe".into(), cpu: 1.0, memory: 10, io: 0 }],
        };
        let s = serde_json::to_string(&p).unwrap();
        let back: Point = serde_json::from_str(&s).unwrap();
        assert_eq!(back.top[0].pid, 42);
        assert_eq!(back.top[0].name, "x.exe");
    }
}

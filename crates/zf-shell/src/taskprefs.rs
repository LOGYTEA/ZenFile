//! Persistent preferences for the built-in Task Manager page.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Prefs {
    pub refresh_secs: u32,
    pub animations: bool,
    pub hide_system: bool,
    pub history_enabled: bool,
    pub history_days: u32,
    pub nav_side: bool,
    pub compact: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            refresh_secs: 1,
            animations: true,
            hide_system: false,
            history_enabled: true,
            history_days: 7,
            nav_side: false,
            compact: false,
        }
    }
}

static PREFS: OnceLock<Mutex<Prefs>> = OnceLock::new();

fn state() -> &'static Mutex<Prefs> {
    PREFS.get_or_init(|| Mutex::new(load()))
}

fn path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(crate::edition::PRODUCT).join("task_manager.json")
}

fn load() -> Prefs {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn get() -> Prefs {
    state().lock().map(|p| p.clone()).unwrap_or_default()
}

pub fn update(f: impl FnOnce(&mut Prefs)) {
    let Ok(mut p) = state().lock() else { return };
    f(&mut *p);
    p.refresh_secs = p.refresh_secs.clamp(1, 30);
    p.history_days = p.history_days.clamp(1, 30);
    if let Some(parent) = path().parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path(), serde_json::to_string_pretty(&*p).unwrap_or_default());
}

pub fn refresh_interval() -> Duration {
    Duration::from_secs(get().refresh_secs.max(1) as u64)
}

#[cfg(test)]
mod tests {
    use super::Prefs;

    #[test]
    fn defaults_are_safe_and_light() {
        let p = Prefs::default();
        assert_eq!(p.refresh_secs, 1);
        assert!(p.history_enabled);
        assert!(!p.hide_system);
    }
}

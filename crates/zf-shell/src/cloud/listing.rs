use super::path::provider_name;
use super::provider::{CloudError, CloudManager, RemoteDir, RemoteEntry};
use super::PROVIDERS;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zenfile_core::model::{
    classify, cloud_child, cloud_provider_root, cloud_root, cloud_source, is_cloud, Entry,
};

#[cfg(test)]
use super::creds::Vault;
#[cfg(test)]
use super::provider::Session;

const MAX_LIST_ENTRIES: usize = 20_000;
const WORKER_STACK_BYTES: usize = 512 * 1024;
const LISTING_CACHE_CAPACITY: usize = 64;
const CACHE_TTL: Duration = Duration::from_secs(30);

type ListingCacheKey = (String, String);

struct ListingCacheValue {
    entries: Vec<Entry>,
    expires_at: Instant,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct ListingCache {
    entries: HashMap<ListingCacheKey, ListingCacheValue>,
    generation: u64,
    next_use: u64,
}

impl ListingCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get(&mut self, key: &ListingCacheKey, now: Instant) -> Option<Vec<Entry>> {
        if self.entries.get(key).is_some_and(|value| value.expires_at <= now) {
            self.entries.remove(key);
        }
        let value = self.entries.get_mut(key)?;
        self.next_use = self.next_use.wrapping_add(1);
        value.last_used = self.next_use;
        Some(value.entries.clone())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn insert(
        &mut self,
        key: ListingCacheKey,
        entries: Vec<Entry>,
        now: Instant,
    ) {
        self.insert_if_generation(key, entries, now, self.generation);
    }

    pub(crate) fn insert_if_generation(
        &mut self,
        key: ListingCacheKey,
        entries: Vec<Entry>,
        now: Instant,
        generation: u64,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        if !self.entries.contains_key(&key) && self.entries.len() >= LISTING_CACHE_CAPACITY {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, value)| value.last_used)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.next_use = self.next_use.wrapping_add(1);
        self.entries.insert(
            key,
            ListingCacheValue {
                entries,
                expires_at: now.checked_add(CACHE_TTL).unwrap_or(now),
                last_used: self.next_use,
            },
        );
        true
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

type ListSlot = Arc<Mutex<Option<Result<Vec<Entry>, CloudError>>>>;

pub struct ListJob {
    pub tab_id: u64,
    pub path: PathBuf,
    pub generation: u64,
    pub slot: ListSlot,
}

pub fn spawn_list(
    manager: Arc<CloudManager>,
    tab_id: u64,
    generation: u64,
    path: PathBuf,
) -> Result<ListJob, CloudError> {
    if !is_cloud(&path) {
        return Err(CloudError::Unsupported(
            "path is not a cloud directory".to_owned(),
        ));
    }
    let cache_key = (path != cloud_root())
        .then(|| cloud_source(&path))
        .flatten();
    let slot = Arc::new(Mutex::new(None));
    let cached = cache_key.as_ref().and_then(|key| {
        manager
            .listing_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(key, Instant::now())
    });
    if let Some(entries) = cached {
        if manager.cached_session_valid(&cache_key.as_ref().unwrap().0) {
            *slot.lock().unwrap_or_else(|error| error.into_inner()) = Some(Ok(entries));
        } else {
            manager.clear_cache();
            *slot.lock().unwrap_or_else(|error| error.into_inner()) =
                Some(Err(CloudError::AuthExpired));
        }
        return Ok(ListJob {
            tab_id,
            path,
            generation,
            slot,
        });
    }
    let cache_generation = manager
        .listing_cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .generation();
    let worker_slot = Arc::clone(&slot);
    let worker_path = path.clone();
    let worker_cache_key = cache_key.clone();
    thread::Builder::new()
        .name("zenfile-cloud-list".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let result = if worker_path == cloud_root() {
                Ok(cloud_root_entries())
            } else {
                list_provider(&manager, &worker_path)
            };
            if let (Ok(entries), Some(key)) = (&result, worker_cache_key) {
                manager.listing_cache
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert_if_generation(
                        key,
                        entries.clone(),
                        Instant::now(),
                        cache_generation,
                    );
            }
            if let Ok(mut guard) = worker_slot.lock() {
                *guard = Some(result);
            }
        })
        .map_err(|_| CloudError::Io("could not start cloud listing worker".to_owned()))?;
    Ok(ListJob {
        tab_id,
        path,
        generation,
        slot,
    })
}

pub fn accept_list_result(
    current_path: &Path,
    current_generation: u64,
    job_path: &Path,
    job_generation: u64,
) -> bool {
    current_path == job_path && current_generation == job_generation
}

pub fn entry_path(root: &Path, entry: &RemoteEntry) -> Option<PathBuf> {
    cloud_child(root, &entry.name)
}

fn cloud_root_entries() -> Vec<Entry> {
    PROVIDERS
        .iter()
        .filter_map(|descriptor| {
            Some(Entry {
                name: provider_name(descriptor.id).to_owned(),
                path: cloud_provider_root(descriptor.id)?,
                is_dir: true,
                size: 0,
                modified: 0,
                kind: classify(Path::new(descriptor.id), true),
                attributes: 0,
            })
        })
        .collect()
}

fn list_provider(manager: &CloudManager, path: &Path) -> Result<Vec<Entry>, CloudError> {
    let (provider_id, remote_path) = cloud_source(path)
        .ok_or_else(|| CloudError::Unsupported("invalid cloud provider path".to_owned()))?;
    let session = manager
        .load_session(&provider_id)?
        .ok_or(CloudError::AuthExpired)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if session
        .expires_at
        .is_some_and(|expires_at| expires_at <= now)
    {
        return Err(CloudError::AuthExpired);
    }
    let provider = manager
        .provider(&provider_id)
        .ok_or_else(|| CloudError::Unsupported("cloud provider is unavailable".to_owned()))?;
    let remote = provider.list(
        &session,
        &RemoteDir {
            provider: provider_id,
            path: remote_path,
        },
    )?;
    Ok(map_remote_entries(path, remote))
}

fn map_remote_entries(root: &Path, remote: Vec<RemoteEntry>) -> Vec<Entry> {
    remote
        .into_iter()
        .take(MAX_LIST_ENTRIES)
        .filter_map(|entry| {
            let path = entry_path(root, &entry)?;
            Some(Entry {
                name: entry.name.clone(),
                path,
                is_dir: entry.is_dir,
                size: entry.size,
                modified: entry.modified,
                kind: classify(Path::new(&entry.name), entry.is_dir),
                attributes: 0,
            })
        })
        .collect()
}

#[test]
fn stale_cloud_list_results_are_rejected() {
    let current = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
    assert!(accept_list_result(&current, 7, &current, 7));
    assert!(!accept_list_result(&current, 8, &current, 7));
    assert!(!accept_list_result(
        &current,
        7,
        &PathBuf::from("::{ZENFILE-CLOUD}:mock"),
        7
    ));
}

#[cfg_attr(not(test), allow(dead_code))]
fn assert_entries_eq(actual: &[Entry], expected: &[Entry]) {
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected) {
        assert_eq!(actual.name, expected.name);
        assert_eq!(actual.path, expected.path);
        assert_eq!(actual.is_dir, expected.is_dir);
        assert_eq!(actual.size, expected.size);
        assert_eq!(actual.modified, expected.modified);
        assert_eq!(actual.kind, expected.kind);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn cached_entry(name: &str) -> Entry {
    Entry {
        name: name.to_owned(),
        path: cloud_provider_root("mock").unwrap().join(name),
        is_dir: false,
        size: 1,
        modified: 2,
        kind: classify(Path::new(name), false),
        attributes: 0,
    }
}

#[test]
fn provider_directory_cache_hits_until_ttl_without_sleeps() {
    let mut cache = ListingCache::new();
    let key = ("mock".to_owned(), "/docs".to_owned());
    let entries = vec![cached_entry("cached.txt")];
    let now = Instant::now();

    cache.insert(key.clone(), entries.clone(), now);
    let hit = cache.get(&key, now).expect("fresh cache entry");
    assert_entries_eq(&hit, &entries);
    assert!(cache.get(&key, now + CACHE_TTL).is_none());
}

#[test]
fn provider_directory_cache_evicts_at_sixty_four_entries() {
    let mut cache = ListingCache::new();
    let now = Instant::now();
    for index in 0..=LISTING_CACHE_CAPACITY {
        cache.insert(
            ("mock".to_owned(), format!("/dir-{index}")),
            vec![cached_entry(&format!("entry-{index}.txt"))],
            now,
        );
    }

    assert_eq!(cache.len(), LISTING_CACHE_CAPACITY);
    assert!(cache
        .get(&("mock".to_owned(), "/dir-0".to_owned()), now)
        .is_none());
    assert!(cache
        .get(
            &("mock".to_owned(), format!("/dir-{LISTING_CACHE_CAPACITY}")),
            now
        )
        .is_some());
}

#[test]
fn provider_directory_cache_clear_rejects_older_worker_generation() {
    let mut cache = ListingCache::new();
    let key = ("mock".to_owned(), "/docs".to_owned());
    let now = Instant::now();
    let old_generation = cache.generation();
    cache.insert(key.clone(), vec![cached_entry("old.txt")], now);

    cache.clear();

    assert!(cache.generation() > old_generation);
    assert!(cache.get(&key, now).is_none());
    assert!(!cache.insert_if_generation(
        key,
        vec![cached_entry("stale.txt")],
        now,
        old_generation,
    ));
}

#[test]
fn cloud_provider_list_second_request_returns_completed_cache_hit() {
    let root = TempRoot::new();
    let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
    manager
        .store_session(
            "mock",
            Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: None,
            },
        )
        .unwrap();
    let path = cloud_provider_root("mock").unwrap();
    let first = spawn_list(Arc::clone(&manager), 1, 1, path.clone()).unwrap();
    let expected = await_list(first).unwrap();

    let hit = spawn_list(manager, 2, 2, path).unwrap();

    assert!(hit.slot.lock().unwrap().is_some(), "cache hit must be ready now");
    let hit_entries = await_list(hit).unwrap();
    assert_entries_eq(&hit_entries, &expected);
}

#[test]
fn cloud_provider_list_cache_is_not_served_after_session_expires() {
    let root = TempRoot::new();
    let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    manager
        .store_session(
            "mock",
            Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: Some(now),
            },
        )
        .unwrap();
    manager.listing_cache.lock().unwrap().insert(
        ("mock".into(), String::new()),
        vec![cached_entry("stale.txt")],
        Instant::now(),
    );

    let job = spawn_list(manager, 3, 3, cloud_provider_root("mock").unwrap()).unwrap();

    assert!(matches!(await_list(job), Err(CloudError::AuthExpired)));
}

#[test]
fn cloud_provider_list_cache_is_cleared_on_logout() {
    let root = TempRoot::new();
    let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
    manager
        .store_session(
            "mock",
            Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: None,
            },
        )
        .unwrap();
    let path = cloud_provider_root("mock").unwrap();
    let first = spawn_list(Arc::clone(&manager), 1, 1, path.clone()).unwrap();
    await_list(first).unwrap();
    assert_eq!(manager.listing_cache.lock().unwrap().len(), 1);

    manager.clear_session("mock").unwrap();

    assert_eq!(manager.listing_cache.lock().unwrap().len(), 0);
    let after_logout = spawn_list(manager, 2, 2, path).unwrap();
    assert!(matches!(await_list(after_logout), Err(CloudError::AuthExpired)));
}

#[test]
fn cloud_entries_map_to_virtual_paths_without_local_io() {
    let root = cloud_provider_root("mock").unwrap();
    let entry = RemoteEntry {
        id: "docs".into(),
        name: "文档".into(),
        path: "/docs".into(),
        is_dir: true,
        size: 0,
        modified: 0,
    };
    let path = entry_path(&root, &entry).unwrap();
    assert_eq!(cloud_source(&path), Some(("mock".into(), "文档".into())));
    assert!(entry_path(
        &root,
        &RemoteEntry {
            name: "../bad".into(),
            ..entry.clone()
        }
    )
    .is_none());
}

#[test]
fn cloud_root_lists_ten_provider_roots_without_session() {
    let manager = Arc::new(CloudManager::unavailable());
    let job = spawn_list(manager, 3, 11, cloud_root()).unwrap();
    assert_eq!(job.tab_id, 3);
    assert_eq!(job.generation, 11);
    assert_eq!(job.path, cloud_root());

    let entries = await_list(job).unwrap();
    assert_eq!(entries.len(), 10);
    let expected = [
        "pan123",
        "lanzou",
        "lanzou-plus",
        "xunlei",
        "guangya",
        "quark",
        "uc",
        "baidu",
        "139",
        "115",
    ];
    for (entry, provider) in entries.iter().zip(expected) {
        assert_eq!(entry.path, cloud_provider_root(provider).unwrap());
        assert!(entry.is_dir);
        assert_eq!(entry.size, 0);
        assert_eq!(entry.modified, 0);
    }
}

#[test]
fn cloud_provider_list_rejects_missing_session() {
    let root = TempRoot::new();
    let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
    let job = spawn_list(manager, 1, 1, cloud_provider_root("mock").unwrap()).unwrap();

    assert!(matches!(await_list(job), Err(CloudError::AuthExpired)));
}

#[test]
fn cloud_provider_list_rejects_expired_session() {
    let root = TempRoot::new();
    let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    manager
        .store_session(
            "mock",
            Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: Some(now),
            },
        )
        .unwrap();
    let job = spawn_list(manager, 1, 2, cloud_provider_root("mock").unwrap()).unwrap();

    assert!(matches!(await_list(job), Err(CloudError::AuthExpired)));
}

#[test]
fn cloud_provider_list_maps_mock_entries() {
    let root = TempRoot::new();
    let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
    manager
        .store_session(
            "mock",
            Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: None,
            },
        )
        .unwrap();
    let job = spawn_list(
        Arc::clone(&manager),
        1,
        3,
        cloud_provider_root("mock").unwrap(),
    )
    .unwrap();

    let entries = await_list(job).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "文档");
    assert_eq!(
        cloud_source(&entries[0].path),
        Some(("mock".into(), "文档".into()))
    );
    assert_eq!(entries[1].name, "readme.txt");
    assert_eq!(entries[1].size, 1024 * 1024);
    assert!(!entries[1].is_dir);

    let docs = spawn_list(manager, 1, 4, entries[0].path.clone()).unwrap();
    let docs = await_list(docs).unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].name, "说明.txt");
}

#[test]
fn cloud_provider_list_caps_mapped_entries_at_twenty_thousand() {
    let root = cloud_provider_root("mock").unwrap();
    let remote = (0..20_001)
        .map(|index| RemoteEntry {
            id: index.to_string(),
            name: format!("entry-{index}"),
            path: format!("/entry-{index}"),
            is_dir: false,
            size: index,
            modified: index as i64,
        })
        .collect();

    let entries = map_remote_entries(&root, remote);

    assert_eq!(entries.len(), 20_000);
    assert_eq!(entries[0].name, "entry-0");
    assert_eq!(entries[19_999].name, "entry-19999");
    assert_eq!(entries[19_999].size, 19_999);
    assert_eq!(entries[19_999].modified, 19_999);
}

#[cfg_attr(not(test), allow(dead_code))]
fn await_list(job: ListJob) -> Result<Vec<Entry>, CloudError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = job.slot.lock().unwrap().take();
        if let Some(result) = result {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "cloud list worker did not finish"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg_attr(not(test), allow(dead_code))]
struct TempRoot(PathBuf);

impl TempRoot {
    #[cfg_attr(not(test), allow(dead_code))]
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "zf-cloud-listing-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

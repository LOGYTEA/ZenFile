pub use crate::cloud::creds::CloudError;
use crate::cloud::creds::{StoredSession, Vault};
use crate::cloud::listing::ListingCache;
use crate::cloud::{AuthMethod, ProviderDescriptor, PROVIDERS};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(debug_assertions)]
use crate::cloud::mock::MockProvider;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDir {
    pub provider: String,
    pub path: String,
}

/// 登录输入。真实 provider 尚未接入，字段当前只由 mock 实现读取。
#[derive(Clone)]
pub enum AuthInput {
    Password {
        #[allow(dead_code)] account: String,
        #[allow(dead_code)] password: String,
    },
    Sms {
        #[allow(dead_code)] account: String,
        #[allow(dead_code)] code: String,
    },
    Cookie {
        #[allow(dead_code)] cookie: String,
    },
}

#[derive(Clone)]
pub struct Session {
    pub provider: String,
    pub account: String,
    pub secret: String,
    pub expires_at: Option<u64>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DownloadTarget {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub size: u64,
    pub etag: Option<String>,
    pub supports_range: bool,
}

pub trait Provider: Send + Sync {
    /// Provider key as registered in `CloudManager::providers`; part of the
    /// provider contract, consumed by diagnostics rather than the list path.
    #[allow(dead_code)]
    fn id(&self) -> &str;
    fn login(&self, method: AuthMethod, input: &AuthInput) -> Result<Session, CloudError>;
    fn list(&self, session: &Session, dir: &RemoteDir) -> Result<Vec<RemoteEntry>, CloudError>;
    fn download_target(
        &self,
        session: &Session,
        file: &RemoteEntry,
    ) -> Result<DownloadTarget, CloudError>;
}

pub struct CloudManager {
    vault: Option<Arc<Vault>>,
    providers: HashMap<&'static str, Arc<dyn Provider>>,
    pub(crate) sessions: Mutex<HashMap<String, Session>>,
    session_ops: Mutex<()>,
    pub(crate) listing_cache: Mutex<ListingCache>,
}

impl CloudManager {
    pub fn new() -> Result<Self, CloudError> {
        let appdata = std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| CloudError::Io("APPDATA is unavailable".to_owned()))?;
        let manager = Self::with_vault(Vault::new(appdata.join(crate::edition::PRODUCT).join("cloud")));
        #[cfg(debug_assertions)]
        if manager.provider("mock").is_none() {
            return Err(CloudError::Io(
                "could not start debug cloud mock".to_owned(),
            ));
        }
        Ok(manager)
    }

    pub fn with_vault(vault: Vault) -> Self {
        let providers: HashMap<&'static str, Arc<dyn Provider>> = HashMap::new();
        #[cfg(debug_assertions)]
        let providers = {
            let mut providers = providers;
            if let Ok(mock) = MockProvider::new() {
                providers.insert("mock", Arc::new(mock));
            }
            providers
        };
        Self {
            vault: Some(Arc::new(vault)),
            providers,
            sessions: Mutex::new(HashMap::new()),
            session_ops: Mutex::new(()),
            listing_cache: Mutex::new(ListingCache::new()),
        }
    }

    /// A fail-closed manager used when the encrypted vault cannot be started.
    /// It has no providers and never falls back to temporary or plaintext storage.
    pub fn unavailable() -> Self {
        Self {
            vault: None,
            providers: HashMap::new(),
            sessions: Mutex::new(HashMap::new()),
            session_ops: Mutex::new(()),
            listing_cache: Mutex::new(ListingCache::new()),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn descriptor(&self, id: &str) -> Option<&'static ProviderDescriptor> {
        PROVIDERS.iter().find(|descriptor| descriptor.id == id)
    }

    pub fn provider(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers.get(id).cloned()
    }

    pub(crate) fn cached_session_valid(&self, id: &str) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.sessions.lock().ok().is_some_and(|sessions| {
            sessions.get(id).is_some_and(|session| {
                session.provider == id
                    && session
                        .expires_at
                        .is_none_or(|expires_at| expires_at > now)
            })
        })
    }

    pub fn load_session(&self, id: &str) -> Result<Option<Session>, CloudError> {
        let vault = self.vault.as_ref().ok_or_else(unavailable_error)?;
        let _session_ops = self.lock_session_ops()?;
        let cached = self.lock_sessions()?.get(id).cloned();
        if let Some(session) = cached {
            return Ok(Some(session));
        }
        let Some(stored) = vault.load(id)? else {
            return Ok(None);
        };
        let session = Session {
            provider: stored.provider,
            account: stored.account,
            secret: stored.secret,
            expires_at: stored.expires_at,
        };
        self.lock_sessions()?.insert(id.to_owned(), session.clone());
        Ok(Some(session))
    }

    pub fn store_session(&self, id: &str, session: Session) -> Result<(), CloudError> {
        let vault = self.vault.as_ref().ok_or_else(unavailable_error)?;
        let _session_ops = self.lock_session_ops()?;
        if session.provider != id {
            return Err(CloudError::Protocol(
                "credential provider mismatch".to_owned(),
            ));
        }
        let stored = StoredSession {
            version: 1,
            provider: session.provider.clone(),
            account: session.account.clone(),
            secret: session.secret.clone(),
            expires_at: session.expires_at,
        };
        vault.save(&stored)?;
        self.lock_sessions()?.insert(id.to_owned(), session);
        self.clear_cache();
        Ok(())
    }

    pub fn clear_session(&self, id: &str) -> Result<(), CloudError> {
        let vault = self.vault.as_ref().ok_or_else(unavailable_error)?;
        let _session_ops = self.lock_session_ops()?;
        self.lock_sessions()?.remove(id);
        self.clear_cache();
        vault.remove(id)
    }

    pub(crate) fn clear_cache(&self) {
        self.listing_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    fn lock_session_ops(&self) -> Result<MutexGuard<'_, ()>, CloudError> {
        self.session_ops
            .lock()
            .map_err(|_| CloudError::Protocol("cloud session operation lock poisoned".to_owned()))
    }

    fn lock_sessions(&self) -> Result<MutexGuard<'_, HashMap<String, Session>>, CloudError> {
        self.sessions
            .lock()
            .map_err(|_| CloudError::Protocol("cloud session lock poisoned".to_owned()))
    }
}

fn unavailable_error() -> CloudError {
    CloudError::Io("cloud storage is unavailable".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::creds::Vault;
    use std::path::PathBuf;
    use std::sync::mpsc::RecvTimeoutError;
    use std::sync::{mpsc, Arc};
    use std::thread;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "zf-cloud-manager-test-{}-{nonce}",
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

    fn fake_session(provider: &str) -> Session {
        Session {
            provider: provider.to_owned(),
            account: "demo".to_owned(),
            secret: "session=demo".to_owned(),
            expires_at: None,
        }
    }

    fn assert_session_eq(actual: &Session, expected: &Session) {
        assert_eq!(actual.provider, expected.provider);
        assert_eq!(actual.account, expected.account);
        assert_eq!(actual.secret, expected.secret);
        assert_eq!(actual.expires_at, expected.expires_at);
    }

    fn assert_blocked_by_session_ops<T, F>(manager: Arc<CloudManager>, operation: F) -> T
    where
        T: Send + 'static,
        F: FnOnce(Arc<CloudManager>) -> Result<T, CloudError> + Send + 'static,
    {
        let session_ops = Arc::clone(&manager);
        let guard = session_ops.session_ops.lock().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            started_tx.send(()).unwrap();
            done_tx.send(operation(manager)).unwrap();
        });

        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("session operation did not start");
        assert!(
            matches!(
                done_rx.recv_timeout(Duration::from_millis(250)),
                Err(RecvTimeoutError::Timeout)
            ),
            "session operation completed while session_ops was held"
        );
        drop(guard);

        let result = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("session operation did not finish after session_ops was released");
        worker.join().unwrap();
        result.unwrap()
    }

    #[test]
    fn cloud_manager_load_session_waits_for_session_ops() {
        let root = TempRoot::new();
        let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
        let session = fake_session("mock");
        manager.store_session("mock", session.clone()).unwrap();
        manager.sessions.lock().unwrap().clear();

        let loaded = assert_blocked_by_session_ops(Arc::clone(&manager), |manager| {
            manager.load_session("mock")
        });
        assert_session_eq(&loaded.unwrap(), &session);
    }

    #[test]
    fn cloud_manager_store_session_waits_for_session_ops() {
        let root = TempRoot::new();
        let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
        let session = fake_session("mock");

        assert_blocked_by_session_ops(Arc::clone(&manager), |manager| {
            manager.store_session("mock", session)
        });
        let stored = manager.load_session("mock").unwrap().unwrap();
        assert_eq!(stored.provider, "mock");
        assert_eq!(stored.account, "demo");
        assert_eq!(stored.secret, "session=demo");
        assert_eq!(stored.expires_at, None);
    }

    #[test]
    fn cloud_manager_clear_session_waits_for_session_ops() {
        let root = TempRoot::new();
        let manager = Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())));
        manager.store_session("mock", fake_session("mock")).unwrap();

        assert_blocked_by_session_ops(Arc::clone(&manager), |manager| {
            manager.clear_session("mock")
        });
        assert!(manager.load_session("mock").unwrap().is_none());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn mock_provider_supports_login_list_and_download_contract() {
        let root = TempRoot::new();
        let manager = CloudManager::with_vault(Vault::new(root.0.clone()));
        let provider = manager.provider("mock").unwrap();
        let session = provider
            .login(
                AuthMethod::Password,
                &AuthInput::Password {
                    account: "demo".into(),
                    password: "demo".into(),
                },
            )
            .unwrap();
        let entries = provider
            .list(
                &session,
                &RemoteDir {
                    provider: "mock".into(),
                    path: String::new(),
                },
            )
            .unwrap();
        assert!(entries.iter().any(|e| e.is_dir && e.name == "文档"));
        let file = entries.iter().find(|e| !e.is_dir).unwrap();
        let target = provider.download_target(&session, file).unwrap();
        assert!(target.url.starts_with("http://127.0.0.1:"));
        assert!(target.size > 0);
        assert!(target.supports_range);
    }

    #[test]
    fn cloud_manager_persists_sessions_through_vault() {
        let root = TempRoot::new();
        let manager = CloudManager::with_vault(Vault::new(root.0.clone()));
        let session = fake_session("mock");
        manager.store_session("mock", session.clone()).unwrap();
        manager.sessions.lock().unwrap().clear();
        let loaded = manager.load_session("mock").unwrap().unwrap();
        assert_session_eq(&loaded, &session);
        manager.clear_session("mock").unwrap();
        assert!(manager.load_session("mock").unwrap().is_none());
    }

    #[test]
    fn cloud_manager_keeps_descriptors_without_real_adapters() {
        let root = TempRoot::new();
        let manager = CloudManager::with_vault(Vault::new(root.0.clone()));

        assert_eq!(PROVIDERS.len(), 10);
        for descriptor in PROVIDERS {
            assert_eq!(manager.descriptor(descriptor.id), Some(descriptor));
            assert!(manager.provider(descriptor.id).is_none());
        }
        assert!(manager.descriptor("unknown").is_none());
        assert!(manager.provider("unknown").is_none());
        #[cfg(debug_assertions)]
        assert_eq!(manager.provider("mock").unwrap().id(), "mock");
        #[cfg(not(debug_assertions))]
        assert!(manager.provider("mock").is_none());
    }

    #[test]
    fn cloud_manager_rejects_mismatched_and_invalid_session_ids() {
        let root = TempRoot::new();
        let manager = CloudManager::with_vault(Vault::new(root.0.clone()));

        let mismatch = manager.store_session("pan123", fake_session("lanzou"));
        assert!(matches!(mismatch, Err(CloudError::Protocol(_))));
        assert!(manager.sessions.lock().unwrap().is_empty());
        assert!(manager.vault.as_ref().unwrap().load("pan123").unwrap().is_none());

        let invalid = manager.store_session("../x", fake_session("../x"));
        assert!(matches!(invalid, Err(CloudError::Unsupported(_))));
        assert!(manager.sessions.lock().unwrap().is_empty());
        assert!(!root.0.join("accounts").exists());
    }

    #[test]
    fn cloud_manager_does_not_publish_session_before_vault_save() {
        let root = TempRoot::new();
        let blocker = root.0.join("not-a-directory");
        std::fs::write(&blocker, b"block").unwrap();
        let manager = CloudManager::with_vault(Vault::new(blocker));

        let result = manager.store_session("mock", fake_session("mock"));
        assert!(matches!(result, Err(CloudError::Io(_))));
        assert!(manager.sessions.lock().unwrap().is_empty());
    }

    #[test]
    fn cloud_manager_clears_memory_before_surfacing_vault_delete_error() {
        let root = TempRoot::new();
        let manager = CloudManager::with_vault(Vault::new(root.0.clone()));
        manager.store_session("mock", fake_session("mock")).unwrap();
        let account_path = root.0.join("accounts/mock.bin");
        std::fs::remove_file(&account_path).unwrap();
        std::fs::create_dir(&account_path).unwrap();

        let result = manager.clear_session("mock");
        assert!(matches!(result, Err(CloudError::Io(_))));
        assert!(!manager.sessions.lock().unwrap().contains_key("mock"));
        assert!(account_path.is_dir());
    }

    #[test]
    fn unavailable_cloud_manager_exposes_no_providers_and_rejects_sessions() {
        let manager = CloudManager::unavailable();

        assert!(manager.provider("mock").is_none());
        assert!(manager.provider("pan123").is_none());
        assert!(matches!(manager.load_session("mock"), Err(CloudError::Io(_))));
        assert!(matches!(
            manager.store_session("mock", fake_session("mock")),
            Err(CloudError::Io(_))
        ));
        assert!(matches!(manager.clear_session("mock"), Err(CloudError::Io(_))));
    }
}

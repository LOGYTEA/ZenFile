use super::provider::{AuthInput, CloudError, CloudManager, Session};
use super::{AuthMethod, PROVIDERS};
use std::sync::{Arc, Mutex};
use std::thread;

const WORKER_STACK_BYTES: usize = 512 * 1024;

fn store_spawn_error<T>(slot: &Mutex<Option<Result<T, CloudError>>>, message: &'static str) {
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Err(CloudError::Io(message.to_owned())));
    }
}

#[cfg(debug_assertions)]
const MOCK_AUTH_METHODS: &[AuthMethod] = &[AuthMethod::Password, AuthMethod::Sms];

#[derive(Default)]
pub struct CloudUiState {
    pub dialog: Option<CloudDialog>,
    pub login_job: Option<CloudLoginJob>,
    pub logout_confirm: Option<String>,
    pub last_error: Option<String>,
}

/// Deliberately has no `Debug`: the dialog owns credential fields.
pub struct CloudDialog {
    pub provider: String,
    pub method: AuthMethod,
    pub account: String,
    pub password: String,
    pub sms_code: String,
    pub cookie: String,
    pub busy: bool,
    pub submitted: bool,
}

/// Deliberately has no `Debug`: the worker owns credential fields and the UI
/// handle retains only non-secret job metadata.
pub struct CloudLoginJob {
    #[cfg_attr(not(test), allow(dead_code))]
    pub provider: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub method: AuthMethod,
    pub slot: Arc<Mutex<Option<Result<Session, CloudError>>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudAccountState {
    Unknown,
    Loading,
    LoggedOut,
    LoggedIn(String),
    Failed,
}

type CloudAccountsSlot =
    Arc<Mutex<Option<Result<Vec<(String, Result<Option<String>, CloudError>)>, CloudError>>>>;

pub struct CloudAccountsJob {
    pub slot: CloudAccountsSlot,
}

pub struct CloudSessionJob {
    pub provider: String,
    pub slot: Arc<Mutex<Option<Result<(), CloudError>>>>,
}

/// A save still owns its provider until the UI polls and removes the job.
pub(crate) fn pending_save_provider(store_job: Option<&CloudSessionJob>, provider: &str) -> bool {
    store_job.is_some_and(|job| job.provider == provider)
}


impl CloudUiState {
    pub fn open_provider(&mut self, provider: &str) {
        if !is_known_provider(provider) || self.dialog.is_some() {
            return;
        }
        let method = auth_methods(provider)
            .first()
            .copied()
            .unwrap_or(AuthMethod::Password);
        self.last_error = None;
        self.dialog = Some(CloudDialog {
            provider: provider.to_owned(),
            method,
            account: String::new(),
            password: String::new(),
            sms_code: String::new(),
            cookie: String::new(),
            busy: false,
            submitted: false,
        });
    }

    pub fn submit(&mut self, manager: Arc<CloudManager>) {
        if self.dialog.as_ref().is_some_and(|dialog| dialog.busy) {
            return;
        }
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        let provider = dialog.provider.clone();
        let method = dialog.method;
        let account = dialog.account.clone();
        let job = start_login(manager, dialog);
        self.login_job = Some(job);
        self.last_error = None;
        self.dialog = Some(CloudDialog {
            provider,
            method,
            account,
            password: String::new(),
            sms_code: String::new(),
            cookie: String::new(),
            busy: true,
            submitted: true,
        });
    }

    /// Takes one completed worker result. Success closes the dialog; failure
    /// keeps it open and publishes only fixed, non-secret error text.
    pub fn poll(&mut self) -> Option<Result<Session, CloudError>> {
        let result = self
            .login_job
            .as_ref()
            .and_then(|job| job.slot.lock().ok().and_then(|mut slot| slot.take()))?;
        self.login_job = None;
        match result {
            Ok(session) => {
                self.dialog = None;
                self.last_error = None;
                Some(Ok(session))
            }
            Err(error) => {
                let error = sanitize_login_error(error);
                if let Some(dialog) = self.dialog.as_mut() {
                    dialog.busy = false;
                    dialog.password.clear();
                    dialog.sms_code.clear();
                    dialog.cookie.clear();
                }
                self.last_error = Some(login_error_text(&error));
                Some(Err(error))
            }
        }
    }

    pub fn request_logout(&mut self, provider: &str) {
        if is_known_provider(provider) {
            self.logout_confirm = Some(provider.to_owned());
        }
    }

    pub fn cancel_logout(&mut self) {
        self.logout_confirm = None;
    }

    pub fn confirm_logout(&mut self, provider: &str) -> Option<String> {
        if self.logout_confirm.as_deref() == Some(provider) {
            self.logout_confirm.take()
        } else {
            None
        }
    }

    pub fn close(&mut self) {
        self.dialog = None;
        self.login_job = None;
        self.last_error = None;
    }

    pub fn is_busy(&self) -> bool {
        self.dialog.as_ref().is_some_and(|dialog| dialog.busy)
    }
}

pub fn auth_method_label(method: AuthMethod) -> &'static str {
    match method {
        AuthMethod::Password => "账号密码",
        AuthMethod::Sms => "短信验证码",
        AuthMethod::BrowserCookie => "浏览器 Cookie",
    }
}

pub fn auth_methods(provider: &str) -> &'static [AuthMethod] {
    if let Some(descriptor) = PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == provider)
    {
        return descriptor.auth_methods;
    }
    #[cfg(debug_assertions)]
    if provider == "mock" {
        return MOCK_AUTH_METHODS;
    }
    &[]
}

pub fn is_known_provider(provider: &str) -> bool {
    PROVIDERS.iter().any(|descriptor| descriptor.id == provider) || {
        #[cfg(debug_assertions)]
        {
            provider == "mock"
        }
        #[cfg(not(debug_assertions))]
        {
            false
        }
    }
}

pub fn browser_login_url(provider: &str) -> Option<&'static str> {
    PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == provider)
        .map(|descriptor| descriptor.login_url)
}

pub fn start_login(manager: Arc<CloudManager>, dialog: CloudDialog) -> CloudLoginJob {
    let provider = dialog.provider.clone();
    let method = dialog.method;
    let input = match dialog.method {
        AuthMethod::Password => AuthInput::Password {
            account: dialog.account,
            password: dialog.password,
        },
        AuthMethod::Sms => AuthInput::Sms {
            account: dialog.account,
            code: dialog.sms_code,
        },
        AuthMethod::BrowserCookie => AuthInput::Cookie {
            cookie: dialog.cookie,
        },
    };
    let slot = Arc::new(Mutex::new(None));
    let worker_slot = Arc::clone(&slot);
    let worker_provider = provider.clone();
    let spawn_result = thread::Builder::new()
        .name("zenfile-cloud-login".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let result = match manager.provider(&worker_provider) {
                Some(provider) => provider.login(method, &input),
                None => Err(CloudError::Unsupported(
                    "cloud provider is unavailable".to_owned(),
                )),
            }
            .map_err(sanitize_login_error);
            if let Ok(mut guard) = worker_slot.lock() {
                *guard = Some(result);
            }
        });
    if spawn_result.is_err() {
        store_spawn_error(&slot, "could not start cloud login worker");
    }
    CloudLoginJob {
        provider,
        method,
        slot,
    }
}

fn sanitize_login_error(error: CloudError) -> CloudError {
    match error {
        CloudError::AuthExpired | CloudError::RateLimited | CloudError::Cancelled => error,
        CloudError::Unsupported(_) => {
            CloudError::Unsupported("cloud provider unavailable".to_owned())
        }
        CloudError::Protocol(_) | CloudError::Network(_) | CloudError::Io(_) => {
            CloudError::Protocol("cloud login failed".to_owned())
        }
    }
}

pub fn login_error_text(error: &CloudError) -> String {
    match error {
        CloudError::AuthExpired => "登录失败：账号、密码、验证码或 Cookie 无效".to_owned(),
        CloudError::RateLimited => "登录失败：请求过于频繁，请稍后重试".to_owned(),
        CloudError::Cancelled => "登录已取消".to_owned(),
        CloudError::Unsupported(_) => "该云盘暂未支持登录".to_owned(),
        CloudError::Protocol(_) | CloudError::Network(_) | CloudError::Io(_) => {
            "登录失败：无法连接云服务或响应无效，请稍后重试".to_owned()
        }
    }
}

pub fn spawn_account_load(manager: Arc<CloudManager>, providers: Vec<String>) -> CloudAccountsJob {
    let slot = Arc::new(Mutex::new(None));
    let worker_slot = Arc::clone(&slot);
    let spawn_result = thread::Builder::new()
        .name("zenfile-cloud-accounts".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let accounts = providers
                .into_iter()
                .map(|provider| {
                    let account = manager
                        .load_session(&provider)
                        .map(|session| session.map(|session| session.account));
                    (provider, account)
                })
                .collect();
            if let Ok(mut guard) = worker_slot.lock() {
                *guard = Some(Ok(accounts));
            }
        });
    if spawn_result.is_err() {
        store_spawn_error(&slot, "could not start cloud account worker");
    }
    CloudAccountsJob { slot }
}

pub fn spawn_store_session(manager: Arc<CloudManager>, session: Session) -> CloudSessionJob {
    let provider = session.provider.clone();
    let slot = Arc::new(Mutex::new(None));
    let worker_slot = Arc::clone(&slot);
    let worker_provider = provider.clone();
    let spawn_result = thread::Builder::new()
        .name("zenfile-cloud-session-save".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let result = manager.store_session(&worker_provider, session);
            if let Ok(mut guard) = worker_slot.lock() {
                *guard = Some(result);
            }
        });
    if spawn_result.is_err() {
        store_spawn_error(&slot, "could not start cloud session worker");
    }
    CloudSessionJob { provider, slot }
}

pub fn spawn_clear_session(manager: Arc<CloudManager>, provider: String) -> CloudSessionJob {
    let slot = Arc::new(Mutex::new(None));
    let worker_slot = Arc::clone(&slot);
    let worker_provider = provider.clone();
    let spawn_result = thread::Builder::new()
        .name("zenfile-cloud-session-clear".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let result = manager.clear_session(&worker_provider);
            if let Ok(mut guard) = worker_slot.lock() {
                *guard = Some(result);
            }
        });
    if spawn_result.is_err() {
        store_spawn_error(&slot, "could not start cloud session worker");
    }
    CloudSessionJob { provider, slot }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::creds::Vault;
    use crate::cloud::{AuthMethod, CloudError, CloudManager, Session, PROVIDERS};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("zf-cloud-ui-test-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn manager() -> Arc<CloudManager> {
        let root = TempRoot::new();
        Arc::new(CloudManager::with_vault(Vault::new(root.0.clone())))
    }

    #[test]
    fn spawn_error_is_published_to_worker_slot() {
        let slot: Mutex<Option<Result<(), CloudError>>> = Mutex::new(None);
        store_spawn_error(&slot, "worker failed");
        assert!(matches!(
            slot.lock().unwrap().as_ref(),
            Some(Err(CloudError::Io(message))) if message.as_str() == "worker failed"
        ));
    }

    fn dialog(provider: &str, method: AuthMethod) -> CloudDialog {
        CloudDialog {
            provider: provider.to_owned(),
            method,
            account: "demo".into(),
            password: "demo".into(),
            sms_code: "123456".into(),
            cookie: "session=demo".into(),
            busy: false,
            submitted: false,
        }
    }

    fn await_login(
        slot: Arc<Mutex<Option<Result<Session, CloudError>>>>,
    ) -> Result<Session, CloudError> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let result = slot.lock().unwrap().take();
            if let Some(result) = result {
                return result;
            }
            assert!(
                Instant::now() < deadline,
                "cloud login worker did not finish"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn cloud_auth_methods_follow_provider_declaration() {
        assert_eq!(auth_method_label(AuthMethod::Password), "账号密码");
        assert_eq!(auth_method_label(AuthMethod::Sms), "短信验证码");
        assert_eq!(
            auth_method_label(AuthMethod::BrowserCookie),
            "浏览器 Cookie"
        );
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn cloud_login_failure_keeps_dialog_open_and_redacts_secret() {
        let secret = "session=demo";
        let slot = Arc::new(Mutex::new(Some(Err(CloudError::Protocol(format!(
            "provider echoed {secret}"
        ))))));
        let mut state = CloudUiState::default();
        state.dialog = Some(CloudDialog {
            busy: true,
            submitted: true,
            ..dialog("mock", AuthMethod::BrowserCookie)
        });
        state.login_job = Some(CloudLoginJob {
            provider: "mock".into(),
            method: AuthMethod::BrowserCookie,
            slot,
        });

        assert!(state.poll().is_some());
        assert!(state.dialog.as_ref().is_some_and(|d| !d.busy));
        let rendered = state.last_error.as_deref().unwrap_or_default();
        assert!(!rendered.contains(secret));
        assert!(!rendered.contains("provider echoed"));
    }

    #[test]
    fn cloud_open_provider_rejects_unknown_ids() {
        let mut state = CloudUiState::default();
        state.open_provider("unknown");
        assert!(
            state.dialog.is_none(),
            "unknown provider must not open a dialog"
        );
    }

    #[test]
    fn cloud_open_provider_accepts_known_ids_and_debug_mock_only() {
        let mut state = CloudUiState::default();
        state.open_provider("pan123");
        assert_eq!(
            state.dialog.as_ref().map(|dialog| dialog.provider.as_str()),
            Some("pan123")
        );
        state.close();

        state.open_provider("mock");
        #[cfg(debug_assertions)]
        assert_eq!(
            state.dialog.as_ref().map(|dialog| dialog.provider.as_str()),
            Some("mock")
        );
        #[cfg(not(debug_assertions))]
        assert!(state.dialog.is_none(), "release must not expose mock login");
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn cloud_login_unsupported_error_redacts_secret_everywhere() {
        let secret = "session=top-secret-value";
        let mut state = CloudUiState::default();
        state.dialog = Some(CloudDialog {
            busy: true,
            submitted: true,
            ..dialog("mock", AuthMethod::BrowserCookie)
        });
        state.login_job = Some(CloudLoginJob {
            provider: "mock".into(),
            method: AuthMethod::BrowserCookie,
            slot: Arc::new(Mutex::new(Some(Err(CloudError::Unsupported(format!(
                "provider echoed {secret}"
            )))))),
        });

        let error = match state.poll().expect("worker result") {
            Ok(_) => panic!("login must fail"),
            Err(error) => error,
        };
        let debug = format!("{error:?}");
        let display = error.to_string();
        let rendered = state.last_error.as_deref().unwrap_or_default();
        for text in [&debug, &display, rendered] {
            assert!(!text.contains(secret), "secret leaked through {text}");
        }
        assert!(matches!(
            error,
            CloudError::Unsupported(message) if message == "cloud provider unavailable"
        ));
    }

    #[test]
    fn cloud_auth_method_availability_matches_each_descriptor() {
        for descriptor in PROVIDERS {
            assert_eq!(auth_methods(descriptor.id), descriptor.auth_methods);
            if descriptor.auth_methods == [AuthMethod::BrowserCookie] {
                assert!(!auth_methods(descriptor.id).contains(&AuthMethod::Password));
                assert!(!auth_methods(descriptor.id).contains(&AuthMethod::Sms));
            }
        }
        assert!(auth_methods("unknown").is_empty());
    }

    #[test]
    fn cloud_start_login_accepts_mock_credentials() {
        let job = start_login(manager(), dialog("mock", AuthMethod::Password));
        assert_eq!(job.provider, "mock");
        assert_eq!(job.method, AuthMethod::Password);
        let session = await_login(job.slot).expect("valid mock credentials must log in");
        assert_eq!(session.provider, "mock");
        assert_eq!(session.account, "demo");
    }

    #[test]
    fn cloud_start_login_rejects_invalid_credentials() {
        let mut input = dialog("mock", AuthMethod::Password);
        input.password = "wrong".into();
        let job = start_login(manager(), input);
        assert!(matches!(
            await_login(job.slot),
            Err(CloudError::AuthExpired)
        ));
    }

    #[test]
    fn cloud_start_login_reports_missing_provider() {
        let job = start_login(manager(), dialog("missing-provider", AuthMethod::Password));
        assert!(matches!(
            await_login(job.slot),
            Err(CloudError::Unsupported(_))
        ));
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn cloud_dialog_secrets_are_cleared_immediately_after_spawn() {
        let mut state = CloudUiState::default();
        state.dialog = Some(dialog("mock", AuthMethod::Password));
        state.submit(manager());

        let current = state.dialog.as_ref().expect("dialog stays open while busy");
        assert!(current.busy);
        assert!(current.submitted);
        assert!(current.password.is_empty());
        assert!(current.sms_code.is_empty());
        assert!(current.cookie.is_empty());
        assert_eq!(current.account, "demo");
    }

    #[test]
    fn cloud_logout_request_and_cancel_only_change_confirmation_state() {
        let mut state = CloudUiState::default();

        state.request_logout("mock");
        assert_eq!(state.logout_confirm.as_deref(), Some("mock"));
        state.cancel_logout();
        assert!(state.logout_confirm.is_none());

        state.request_logout("unknown");
        assert!(state.logout_confirm.is_none());
    }

    #[test]
    fn cloud_logout_confirm_requires_the_pending_provider_and_consumes_it() {
        let mut state = CloudUiState::default();
        state.request_logout("mock");

        assert_eq!(state.confirm_logout("pan123"), None);
        assert_eq!(state.logout_confirm.as_deref(), Some("mock"));
        assert_eq!(state.confirm_logout("mock").as_deref(), Some("mock"));
        assert!(state.logout_confirm.is_none());
        assert_eq!(state.confirm_logout("mock"), None);
    }

    #[test]
    fn cloud_pending_save_provider_matches_only_unpolled_same_provider() {
        let job = CloudSessionJob {
            provider: "pan123".into(),
            slot: Arc::new(Mutex::new(None)),
        };
        assert!(pending_save_provider(Some(&job), "pan123"));
        assert!(!pending_save_provider(Some(&job), "lanzou"));
        assert!(!pending_save_provider(None, "pan123"));
    }

    #[test]
    fn cloud_session_save_worker_persists_before_returning() {
        let root = TempRoot::new();
        let manager = Arc::new(CloudManager::with_vault(Vault::new(
            root.0.join("new-cloud-vault"),
        )));
        let session = Session {
            provider: "mock".into(),
            account: "demo".into(),
            secret: "session=demo".into(),
            expires_at: None,
        };
        let job = spawn_store_session(Arc::clone(&manager), session);
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            if let Some(result) = job.slot.lock().unwrap().take() {
                break result;
            }
            assert!(
                Instant::now() < deadline,
                "session save worker did not finish"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        result.unwrap();
        assert_eq!(
            manager.load_session("mock").unwrap().unwrap().account,
            "demo"
        );
    }

    #[test]
    fn cloud_browser_urls_use_only_the_static_provider_allowlist() {
        let expected = [
            ("pan123", "https://user.123pan.cn/centerlogin"),
            ("lanzou", "https://pc.woozooo.com/account.php?action=login"),
            ("lanzou-plus", "https://www.ilanzou.com/"),
            ("xunlei", "https://pan.xunlei.com/login/"),
            ("guangya", "https://www.guangyapan.com/"),
            ("quark", "https://pan.quark.cn/"),
            ("uc", "https://drive.uc.cn/"),
            ("baidu", "https://pan.baidu.com/"),
            ("139", "https://yun.139.com/w/#/"),
            ("115", "https://115.com/"),
        ];
        for (provider, url) in expected {
            assert_eq!(browser_login_url(provider), Some(url));
        }
        assert_eq!(browser_login_url("https://example.invalid/"), None);
        assert_eq!(browser_login_url("unknown"), None);
        assert_eq!(browser_login_url("mock"), None);
    }
}

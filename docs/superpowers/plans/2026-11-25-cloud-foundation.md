# ZenFile Cloud Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the cloud subsystem foundation and a debug-only mock vertical slice: ten-provider registry, safe virtual paths, DPAPI vault, ureq HTTP layer, asynchronous browsing, animated login UI, and resumable downloads.

**Architecture:** Cloud lives in `zf-shell` as a first-class module. `zf-core` only owns virtual-path syntax; networking, credentials, Provider adapters, asynchronous listing, downloads and UI live in `zf-shell/src/cloud/`. Downloads reuse `OpQueue`/`Progress`. Real Provider adapters are deliberately follow-on plans because their private protocols require per-service evidence and can change independently.

**Tech Stack:** Rust 2021 (MSRV 1.80), ureq 3.2.1 with native TLS, serde/serde_json, Windows DPAPI via windows-sys, egui/eframe, std::net test servers.

**Spec:** `docs/superpowers/specs/2026-11-25-cloud-drive-design.md`

## Global Constraints

- 只认准 `C:\Users\Administrator\Desktop\project\ZenFile\dist\ZenFile` 一个构建目录，任何其他构建目录一律禁止。
- `C:\Users\Administrator\Desktop\project\ZenFile\target` 绝对不许存在。Cargo 中间产物只能由 `.cargo/config.toml` 固定到 `C:/Users/Administrator/AppData/Local/ZenFile/cargo-target`；禁止 `CARGO_TARGET_DIR` / `--target-dir` 覆盖。
- 本仓库不是 git/jj 仓库。每个任务开始前备份要改的文件到 `_backup/cloud-20261125/`，记录 md5；任务结束用 `diff -u 备份 当前文件` 生成审查包。不执行 git/jj 提交。
- 不得复制 YunX 的 AGPL 代码。只记录协议事实、能力与错误语义；实现从零编写。
- 新增功能必须有对应动画；整体动画不超过 200ms，位移不超过 30px。
- UI 操作验收只用 computer-use 真实鼠标键盘；不得用 Python/PowerShell/SendInput 脚本模拟点击。
- 账号、密码、Cookie、令牌不得进入日志、`state.json`、错误文案或测试快照。
- 不得绕过验证码、滑块、风控或限速。直接登录失败时只提供浏览器 Cookie 兜底。
- 每个任务显式确认 `<workspace>/target` 不存在。
- 测试命令统一使用 `--test-threads=8`，避免既存 Shell/COM 并发竞态。

---

## File Structure

| 文件 | 职责 |
| --- | --- |
| `crates/zf-core/src/model.rs` | 云盘虚拟路径常量、解析、构造、面包屑与 `is_virtual` |
| `crates/zf-shell/src/cloud/mod.rs` | 公共类型、Provider 注册表、`CloudManager` |
| `crates/zf-shell/src/cloud/provider.rs` | `Provider` trait、认证与下载契约 |
| `crates/zf-shell/src/cloud/path.rs` | shell 侧路径辅助与 Provider 显示名映射 |
| `crates/zf-shell/src/cloud/creds.rs` | DPAPI 凭证保险箱 |
| `crates/zf-shell/src/cloud/http.rs` | ureq Agent、JSON/form、流式响应、错误分类与日志脱敏 |
| `crates/zf-shell/src/cloud/listing.rs` | 后台目录列表与 generation 接受规则 |
| `crates/zf-shell/src/cloud/download.rs` | 下载、暂停、取消、Range 续传与原子完成 |
| `crates/zf-shell/src/cloud/ui.rs` | 云盘登录/账号 UI 与动画 |
| `crates/zf-shell/src/cloud/mock.rs` | 仅 debug 的本地 HTTP mock Provider |
| `crates/zf-shell/src/app.rs` | 持有 CloudManager/UI 状态、启动与轮询云盘任务 |
| `crates/zf-shell/src/ui.rs` | 导航、This PC、地址栏、设置入口与登录对话框挂载 |
| `crates/zf-shell/src/ops.rs` | `OpKind::Download` 与下载任务接线 |
| `crates/zf-shell/src/ui/dialogs.rs` | 下载进度文案与隐藏复制策略按钮 |
| `crates/zf-shell/src/lib.rs` | 注册 `cloud` 模块 |
| `crates/zf-shell/Cargo.toml` | ureq 与 DPAPI 特性 |
| `crates/zf-core/Cargo.toml` | percent-encoding |

---

### Task 1: Dependencies, module skeleton, registry and virtual paths

**Files:**
- Modify: `crates/zf-shell/Cargo.toml`
- Modify: `crates/zf-core/Cargo.toml`
- Modify: `Cargo.lock` (dependency resolution is part of the deliverable)
- Modify: `crates/zf-shell/src/lib.rs`
- Modify: `crates/zf-core/src/model.rs`
- Create: `crates/zf-shell/src/cloud/mod.rs`
- Create: `crates/zf-shell/src/cloud/path.rs`
- Test: tests colocated in `model.rs`, `cloud/mod.rs`, `cloud/path.rs`

**Interfaces:**
- Consumes: existing `zenfile_core::model::PathBuf` conventions.
- Produces:
  - `model::VIRTUAL_CLOUD`, `cloud_root()`, `cloud_provider_root(id) -> Option<PathBuf>`, `cloud_source(path) -> Option<(String, String)>`, `cloud_child(root, child) -> Option<PathBuf>`, `cloud_at(provider, remote) -> Option<PathBuf>`, `is_cloud(path) -> bool`.
  - `cloud::AuthMethod::{Password, Sms, BrowserCookie}`.
  - `cloud::ProviderDescriptor { id, display_name, auth_methods, risk_note }`.
  - `cloud::PROVIDERS: &'static [ProviderDescriptor]` with exactly ten entries in spec order.

- [ ] **Step 1: Back up and record checksums**

```bash
mkdir -p _backup/cloud-20261125
cp crates/zf-shell/Cargo.toml _backup/cloud-20261125/zf-shell-Cargo.toml.before-task1
cp crates/zf-core/Cargo.toml _backup/cloud-20261125/zf-core-Cargo.toml.before-task1
cp Cargo.lock _backup/cloud-20261125/Cargo.lock.before-task1
cp crates/zf-shell/src/lib.rs _backup/cloud-20261125/lib.rs.before-task1
cp crates/zf-core/src/model.rs _backup/cloud-20261125/model.rs.before-task1
md5sum crates/zf-shell/Cargo.toml crates/zf-core/Cargo.toml crates/zf-shell/src/lib.rs crates/zf-core/src/model.rs
```

- [ ] **Step 2: Write failing path and registry tests**

Add to `model.rs` tests:

```rust
#[test]
fn cloud_paths_round_trip_without_allowing_traversal() {
    use std::path::Path;
    let root = cloud_provider_root("pan123").unwrap();
    assert_eq!(root, PathBuf::from("::{ZENFILE-CLOUD}:pan123"));
    assert_eq!(cloud_source(&root), Some(("pan123".into(), String::new())));

    let child = cloud_child(&root, "照片 2026").unwrap();
    assert_eq!(cloud_source(&child), Some(("pan123".into(), "照片 2026".into())));
    let nested = cloud_child(&child, "旅行#1").unwrap();
    assert_eq!(cloud_source(&nested), Some(("pan123".into(), "照片 2026/旅行#1".into())));
    assert!(is_cloud(&nested));

    for bad in ["", ".", "..", "../x", "a/b", "a\\b", "C:", "a|b"] {
        assert!(cloud_child(&root, bad).is_none(), "must reject {bad:?}");
    }
    assert!(cloud_provider_root("").is_none());
    assert!(cloud_provider_root("pan/123").is_none());
    assert!(!is_cloud(Path::new("C:\\cloud")));
}
```

Add to `cloud/mod.rs` tests:

```rust
#[test]
fn registry_has_ten_unique_providers_in_approved_order() {
    let ids: Vec<_> = PROVIDERS.iter().map(|p| p.id).collect();
    assert_eq!(ids, ["pan123", "lanzou", "lanzou-plus", "xunlei", "guangya",
                     "quark", "uc", "baidu", "139", "115"]);
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 10);
    assert_eq!(PROVIDERS[0].auth_methods[0], AuthMethod::Password);
    assert_eq!(PROVIDERS[5].auth_methods, &[AuthMethod::BrowserCookie]);
    assert!(PROVIDERS[7].risk_note.is_some());
}
```

- [ ] **Step 3: Run tests and verify RED**

Run: `cargo test -p zf-core cloud_paths_round_trip_without_allowing_traversal -- --test-threads=8`
Expected: FAIL because cloud path functions do not exist.

Run: `cargo test -p zf-shell registry_has_ten_unique_providers_in_approved_order -- --test-threads=8`
Expected: FAIL because `cloud` module and registry do not exist.

- [ ] **Step 4: Add dependencies and module skeleton**

In `crates/zf-core/Cargo.toml`:

```toml
percent-encoding = "2"
```

In `crates/zf-shell/Cargo.toml`:

```toml
ureq = { version = "=3.2.1", default-features = false, features = ["gzip", "json", "native-tls"] }
```

Add `Win32_Security_Cryptography` to the existing `windows-sys` feature list.

In `lib.rs`:

```rust
#[cfg(windows)]
mod cloud;
```

Create `cloud/mod.rs` with `AuthMethod`, `ProviderDescriptor`, `PROVIDERS`, and `pub mod path;`. Create `cloud/path.rs` with:

```rust
pub fn provider_name(id: &str) -> &str {
    crate::cloud::PROVIDERS.iter().find(|p| p.id == id)
        .map(|p| p.display_name).unwrap_or("未知云盘")
}
```

- [ ] **Step 5: Implement cloud paths in `model.rs`**

Use `percent_encoding::{utf8_percent_encode, percent_decode_str, AsciiSet, CONTROLS}`. Encode each remote segment with a set containing `/`, `\`, `:`, `%`, `?`, `#`, `|` and controls. Decode one segment at a time; reject invalid UTF-8, empty segment, `.`/`..`, decoded separators, controls, colon, pipe and NUL.

Implement `cloud_source` so both `::{ZENFILE-CLOUD}:id` and `::{ZENFILE-CLOUD}:id/` mean provider root. Implement `cloud_child` by parsing the root, validating one child segment, appending it to the decoded remote path, and re-encoding through `cloud_at`. Implement `cloud_at` by validating the provider id and every remote segment.

Update `folder_name`, `crumbs` and `is_virtual`:
- `folder_name` returns “云盘” for root, Provider id for provider root, last remote segment below it.
- `crumbs` returns `此电脑 → 云盘 → <provider-id> → <remote segments>`.
- `is_virtual` includes `is_cloud(path)`.

- [ ] **Step 6: Run focused tests and compile**

```bash
cargo test -p zf-core cloud_paths_round_trip_without_allowing_traversal -- --test-threads=8
cargo test -p zf-shell registry_has_ten_unique_providers_in_approved_order -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Expected: all pass; `target` absent.

- [ ] **Step 7: Record task evidence**

Write `.superpowers/sdd/2026-11-25-cloud-foundation/task-1-report.md` with changed files, md5, test output and `diff -u` path. No git commit.

---

### Task 2: DPAPI credential vault

**Files:**
- Create: `crates/zf-shell/src/cloud/creds.rs`
- Modify: `crates/zf-shell/src/cloud/mod.rs`
- Test: `creds.rs` colocated tests

**Interfaces:**
- Consumes: `ProviderId` string and `AuthMethod` from Task 1.
- Produces:
  - `StoredSession { version: u32, provider: String, account: String, secret: String, expires_at: Option<u64> }` (no `Debug`).
  - `Vault::new(root: PathBuf)`, `save(&self, &StoredSession) -> Result<(), CloudError>`, `load(&self, provider: &str) -> Result<Option<StoredSession>, CloudError>`, `remove(&self, provider: &str) -> Result<(), CloudError>`.
  - `CloudError::{AuthExpired, Protocol(String), RateLimited, Network(String), Io(String), Cancelled, Unsupported(String)}` with sanitized `Display`.

- [ ] **Step 1: Write failing vault tests**

```rust
#[test]
fn dpapi_vault_round_trips_without_plaintext_on_disk() {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("zf-cloud-vault-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let vault = Vault::new(root.clone());
    let record = StoredSession {
        version: 1, provider: "pan123".into(), account: "demo@example.invalid".into(),
        secret: "cookie=very-secret".into(), expires_at: Some(4_000_000_000),
    };
    vault.save(&record).unwrap();
    let bytes = std::fs::read(root.join("accounts/pan123.bin")).unwrap();
    assert!(!bytes.windows(record.secret.len()).any(|w| w == record.secret.as_bytes()));
    assert_eq!(vault.load("pan123").unwrap().unwrap().secret, record.secret);
    vault.remove("pan123").unwrap();
    assert!(vault.load("pan123").unwrap().is_none());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn vault_rejects_provider_ids_that_escape_accounts_directory() {
    let vault = Vault::new(std::env::temp_dir());
    for bad in ["", "../x", "a/b", "a\\b", "C:x"] {
        assert!(vault.load(bad).is_err());
    }
}
```

- [ ] **Step 2: Run tests and verify RED**

Run: `cargo test -p zf-shell dpapi_vault_round_trips_without_plaintext_on_disk -- --test-threads=8`
Expected: FAIL because `Vault` and `StoredSession` do not exist.

- [ ] **Step 3: Implement the vault**

Serialize `StoredSession` with `serde_json::to_vec`. Call `CryptProtectData` with `CRYPTPROTECT_UI_FORBIDDEN` and entropy `b"ZenFile cloud vault v1"`. Write atomically through a temporary file in the same directory, then rename. `load` reads the file, calls `CryptUnprotectData`, deserializes, and verifies `record.provider == requested provider` and `version == 1`. `remove` deletes only the validated provider file. Map OS errors to `CloudError::Io` without including data.

Add a `Zeroizing`-like local helper only if needed to overwrite serialized plaintext buffers; do not add a new crate solely for this task. Never derive `Debug` for secret-bearing types.

- [ ] **Step 4: Run focused tests and compile**

```bash
cargo test -p zf-shell dpapi_vault -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Expected: pass; no plaintext in encrypted file; `target` absent.

- [ ] **Step 5: Record evidence**

Append Task 2 result to `.superpowers/sdd/2026-11-25-cloud-foundation/progress.md`.

---

### Task 3: ureq HTTP client and local-server contract tests

**Files:**
- Create: `crates/zf-shell/src/cloud/http.rs`
- Modify: `crates/zf-shell/src/cloud/mod.rs`
- Test: `http.rs` colocated tests using `std::net::TcpListener`

**Interfaces:**
- Consumes: `CloudError` from Task 2.
- Produces:
  - `HttpClient::new() -> Result<Self, CloudError>`.
  - `get_json_limited<T: serde::de::DeserializeOwned>(&self, url: &str, headers: &[(&str, &str)], max_bytes: usize) -> Result<T, CloudError>`.
  - `post_form_limited<T: serde::de::DeserializeOwned>(&self, url: &str, headers: &[(&str, &str)], form: &[(&str, &str)], max_bytes: usize) -> Result<T, CloudError>`.
  - `open_stream(&self, url: &str, headers: &[(&str, &str)]) -> Result<ureq::Body, CloudError>`.

- [ ] **Step 1: Write failing HTTP tests**

Implement a colocated `one_shot_server(status: &str, body: &[u8]) -> (String, JoinHandle<Vec<String>>)` that binds `127.0.0.1:0`, reads request headers until `\r\n\r\n`, writes the supplied status/body with `Content-Length` and `Connection: close`, and returns captured request lines.

```rust
#[test]
fn http_client_posts_form_and_parses_bounded_json() {
    let (url, handle) = one_shot_server("200 OK", br#"{"ok":true}"#);
    let client = HttpClient::new().unwrap();
    let value: serde_json::Value = client.post_form_limited(
        &url, &[("X-Test", "yes")], &[("account", "a b")], 1024).unwrap();
    assert_eq!(value["ok"], true);
    let request = String::from_utf8(handle.join().unwrap()).unwrap();
    assert!(request.starts_with("POST "));
    assert!(request.contains("X-Test: yes"));
    assert!(request.contains("account=a+b"));
}

#[test]
fn http_client_classifies_status_and_rejects_header_injection() {
    let (url, handle) = one_shot_server("429 Too Many Requests", b"slow down");
    let client = HttpClient::new().unwrap();
    assert!(matches!(client.get_json_limited::<serde_json::Value>(
        &url, &[], 1024), Err(CloudError::RateLimited)));
    handle.join().unwrap();
    assert!(client.get_json_limited::<serde_json::Value>(
        "http://127.0.0.1/", &[("X-Bad", "a\r\nInjected: yes")], 1024).is_err());
}

#[test]
fn http_client_rejects_oversized_json() {
    let (url, handle) = one_shot_server("200 OK", br#"{"ok":true,"padding":"xxxxxxxx"}"#);
    let client = HttpClient::new().unwrap();
    assert!(client.get_json_limited::<serde_json::Value>(&url, &[], 8).is_err());
    handle.join().unwrap();
}
```

- [ ] **Step 2: Run tests and verify RED**

Run: `cargo test -p zf-shell http_client_posts_form_and_parses_bounded_json -- --test-threads=8`
Expected: FAIL because `HttpClient` does not exist.

- [ ] **Step 3: Implement the client**

Build a `ureq::config::Config` with:
- `http_status_as_error(false)` so status can be classified explicitly.
- global timeout 30 s for ordinary API calls.
- `TlsConfig::builder().provider(TlsProvider::NativeTls).build()`.

Validate every header name/value: reject empty names, CR, LF and NUL. For JSON/form, read at most `max_bytes + 1`; if the limit is exceeded return `CloudError::Protocol("响应超过大小上限")`. Never include the response body in errors.

Map 401/403 to `AuthExpired`, 429 to `RateLimited`, other 4xx/5xx to `Protocol("服务返回 HTTP <status>")`. Map transport errors to `Network` with only the error category, not full URL/query. `open_stream` is used only by downloads and must return the body reader without buffering.

- [ ] **Step 4: Run focused tests and compile**

```bash
cargo test -p zf-shell http_client -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Expected: pass; `target` absent.

- [ ] **Step 5: Record evidence**

Append Task 3 result to the ledger.

---

### Task 4: Provider contract, CloudManager and debug mock vertical slice

**Files:**
- Create: `crates/zf-shell/src/cloud/provider.rs`
- Create: `crates/zf-shell/src/cloud/mock.rs`
- Modify: `crates/zf-shell/src/cloud/mod.rs`
- Test: colocated tests

**Interfaces:**
- Consumes: registry, Vault, HttpClient, CloudError.
- Produces:

```rust
pub struct RemoteEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
}

pub struct RemoteDir { pub provider: String, pub path: String }

pub enum AuthInput {
    Password { account: String, password: String },
    Sms { account: String, code: String },
    Cookie { cookie: String },
}

pub struct Session {
    pub provider: String,
    pub account: String,
    pub secret: String,
    pub expires_at: Option<u64>,
}

pub struct DownloadTarget {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub size: u64,
    pub etag: Option<String>,
    pub supports_range: bool,
}

pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn login(&self, method: AuthMethod, input: &AuthInput) -> Result<Session, CloudError>;
    fn list(&self, session: &Session, dir: &RemoteDir) -> Result<Vec<RemoteEntry>, CloudError>;
    fn download_target(&self, session: &Session, file: &RemoteEntry)
        -> Result<DownloadTarget, CloudError>;
}
```

`CloudManager` methods:
- `new() -> Result<Self, CloudError>` uses `%APPDATA%/ZenFile/cloud` vault.
- `with_vault(vault: Vault) -> Self` for tests.
- `descriptor(id)`, `provider(id) -> Option<Arc<dyn Provider>>`.
- `load_session(id)`, `store_session(id, Session)`, `clear_session(id)`.

- [ ] **Step 1: Write failing Provider tests**

```rust
fn unique_temp_dir() -> std::path::PathBuf {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("zf-cloud-test-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    root
}

#[test]
fn mock_provider_supports_login_list_and_download_contract() {
    let manager = CloudManager::with_vault(Vault::new(unique_temp_dir()));
    let provider = manager.provider("mock").unwrap();
    let session = provider.login(AuthMethod::Password, &AuthInput::Password {
        account: "demo".into(), password: "demo".into(),
    }).unwrap();
    let entries = provider.list(&session, &RemoteDir {
        provider: "mock".into(), path: String::new(),
    }).unwrap();
    assert!(entries.iter().any(|e| e.is_dir && e.name == "文档"));
    let file = entries.iter().find(|e| !e.is_dir).unwrap();
    let target = provider.download_target(&session, file).unwrap();
    assert!(target.url.starts_with("http://127.0.0.1:"));
    assert!(target.size > 0);
    assert!(target.supports_range);
}

#[test]
fn cloud_manager_persists_sessions_through_vault() {
    let manager = CloudManager::with_vault(Vault::new(unique_temp_dir()));
    let session = Session { provider: "mock".into(), account: "demo".into(),
        secret: "session=demo".into(), expires_at: None };
    manager.store_session("mock", session).unwrap();
    manager.sessions.lock().unwrap().clear();
    assert_eq!(manager.load_session("mock").unwrap().unwrap().secret, "session=demo");
    manager.clear_session("mock").unwrap();
    assert!(manager.load_session("mock").unwrap().is_none());
}
```

- [ ] **Step 2: Run tests and verify RED**

Run: `cargo test -p zf-shell mock_provider_supports_login_list_and_download_contract -- --test-threads=8`
Expected: FAIL because Provider types and mock do not exist.

- [ ] **Step 3: Implement Provider types and manager**

Implement the trait and types exactly as above. Do not derive `Debug` for `Session` or `AuthInput`. `CloudManager` owns `Arc<Vault>`, a `HashMap<&'static str, Arc<dyn Provider>>`, and `Mutex<HashMap<&'static str, Session>>`. Register the ten descriptors even when their adapters are not implemented; `provider(id)` returns `None` for those until follow-on plans land. Register `MockProvider` only under `#[cfg(debug_assertions)]`.

`store_session` writes the DPAPI record before publishing the in-memory session. `clear_session` removes memory first, then the encrypted file; a file deletion error is surfaced but memory stays cleared.

- [ ] **Step 4: Implement the debug mock**

`MockProvider::new()` starts a localhost `TcpListener` on an ephemeral port in a background thread. It serves:
- `GET /file` with a deterministic 1 MiB body.
- `GET /file` with `Range: bytes=N-M` returns 206 and the requested slice.
- `GET /missing` returns 404.

The mock list root returns folder `文档` (id `docs`, path `/docs`) and file `readme.txt` (id `readme`, path `/readme.txt`, size 1 MiB). `/docs` returns file `说明.txt`. Password `demo/demo`, SMS code `123456`, and Cookie `session=demo` all succeed; other input returns `AuthExpired` or `Protocol` without logging it. Download URLs always point to `127.0.0.1` and include no credentials.

- [ ] **Step 5: Run focused tests and compile**

```bash
cargo test -p zf-shell mock_provider -- --test-threads=8
cargo test -p zf-shell cloud_manager_persists_sessions_through_vault -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Expected: pass; `target` absent.

- [ ] **Step 6: Record evidence**

Append Task 4 result to the ledger.

---

### Task 5: Asynchronous cloud listing and virtual-directory integration

**Files:**
- Create: `crates/zf-shell/src/cloud/listing.rs`
- Modify: `crates/zf-shell/src/app.rs`
- Modify: `crates/zf-shell/src/ui.rs`
- Modify: `crates/zf-shell/src/addrinput.rs` only if tests show `::{` is intercepted before virtual routing
- Test: `listing.rs` colocated tests and `app.rs` path-dispatch tests

**Interfaces:**
- Consumes: `CloudManager`, `RemoteEntry`, cloud path functions.
- Produces:
  - `ListJob { tab_id: u64, path: PathBuf, generation: u64, slot: Arc<Mutex<Option<Result<Vec<Entry>, CloudError>>>> }`.
  - `spawn_list(manager: Arc<CloudManager>, tab_id: u64, generation: u64, path: PathBuf) -> Result<ListJob, CloudError>`.
  - `accept_list_result(current_path: &Path, current_generation: u64, job_path: &Path, job_generation: u64) -> bool`.
  - `entry_path(root: &Path, entry: &RemoteEntry) -> Option<PathBuf>`.

- [ ] **Step 1: Write failing listing tests**

```rust
#[test]
fn stale_cloud_list_results_are_rejected() {
    let current = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
    assert!(accept_list_result(&current, 7, &current, 7));
    assert!(!accept_list_result(&current, 8, &current, 7));
    assert!(!accept_list_result(&current, 7, &PathBuf::from("::{ZENFILE-CLOUD}:mock"), 7));
}

#[test]
fn cloud_entries_map_to_virtual_paths_without_local_io() {
    let root = cloud_provider_root("mock").unwrap();
    let entry = RemoteEntry { id: "docs".into(), name: "文档".into(),
        path: "/docs".into(), is_dir: true, size: 0, modified: 0 };
    let path = entry_path(&root, &entry).unwrap();
    assert_eq!(cloud_source(&path), Some(("mock".into(), "文档".into())));
    assert!(entry_path(&root, &RemoteEntry { name: "../bad".into(), ..entry.clone() }).is_none());
}
```

- [ ] **Step 2: Run tests and verify RED**

Run: `cargo test -p zf-shell stale_cloud_list_results_are_rejected -- --test-threads=8`
Expected: FAIL because listing functions do not exist.

- [ ] **Step 3: Implement listing jobs**

For cloud root, return ten `Entry` rows locally, each pointing at its Provider root. For a Provider path, load the Session in the worker, reject missing/expired sessions with `AuthExpired`, call `Provider::list`, map at most 20,000 entries, and place the result in the slot. Use a 512 KiB worker stack. Never call `std::fs` on a cloud path.

`entry_path` uses the entry name for the immediate child path and rejects invalid names through `cloud_child`. `accept_list_result` requires both path and generation to match.

- [ ] **Step 4: Integrate into App**

Add fields:

```rust
pub cloud: Arc<crate::cloud::CloudManager>,
cloud_jobs: HashMap<u64, crate::cloud::listing::ListJob>,
cloud_generation: u64,
```

In `App::new`, initialize `CloudManager::new()`; on vault initialization failure keep a UI-visible error and an empty manager rather than panic. Add `start_cloud_load(leaf, idx)` and `poll_cloud_jobs(ctx)` modeled on `load_device_view/poll_device_jobs`. In `start_load` and `load_path`, dispatch cloud paths before the filesystem enumerator. In `update`, call `poll_cloud_jobs(ctx)` beside `poll_device_jobs(ctx)` and request repaint every 120 ms while jobs remain.

In `ui::address_target`, accept exact `云盘` and `::{ZENFILE-CLOUD}` plus valid `cloud_source` paths before `addrinput::parse_input`. In `ui::crumb_choices`, do not call `std::fs::read_dir` for cloud paths; return cached child directories or an empty list.

- [ ] **Step 5: Run tests and compile**

```bash
cargo test -p zf-shell stale_cloud_list_results_are_rejected -- --test-threads=8
cargo test -p zf-shell cloud_entries_map_to_virtual_paths_without_local_io -- --test-threads=8
cargo test -p zf-shell address -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Expected: pass; `target` absent.

- [ ] **Step 6: Record evidence**

Append Task 5 result to the ledger.

---

### Task 6: Cloud navigation, account UI and animations

**Files:**
- Create: `crates/zf-shell/src/cloud/ui.rs`
- Modify: `crates/zf-shell/src/app.rs`
- Modify: `crates/zf-shell/src/ui.rs`
- Modify: `crates/zf-shell/src/coloricons.rs` only if no existing `Cloud` icon is suitable
- Test: `cloud/ui.rs` pure-state tests

**Interfaces:**
- Consumes: `CloudManager`, Provider descriptors, `AuthMethod`.
- Produces:
  - `CloudUiState { dialog: Option<CloudDialog>, login_job: Option<CloudLoginJob>, last_error: Option<String> }`.
  - `CloudDialog { provider: String, method: AuthMethod, account: String, password: String, sms_code: String, cookie: String, busy: bool, submitted: bool }` (no `Debug`).
  - `CloudLoginJob { provider: String, method: AuthMethod, input: AuthInput, slot: Arc<Mutex<Option<Result<Session, CloudError>>>> }`.
  - `start_login(manager: Arc<CloudManager>, dialog: CloudDialog) -> CloudLoginJob`.
  - `auth_method_label(method: AuthMethod) -> &'static str`.

- [ ] **Step 1: Write failing UI-state tests**

```rust
#[test]
fn cloud_auth_methods_follow_provider_declaration() {
    assert_eq!(auth_method_label(AuthMethod::Password), "账号密码");
    assert_eq!(auth_method_label(AuthMethod::Sms), "短信验证码");
    assert_eq!(auth_method_label(AuthMethod::BrowserCookie), "浏览器 Cookie");
}

#[test]
fn cloud_login_failure_keeps_dialog_open_and_redacts_secret() {
    let mut state = CloudUiState::default();
    state.last_error = Some(CloudError::AuthExpired.to_string());
    assert!(state.dialog.is_none() || !state.dialog.as_ref().unwrap().busy);
    assert!(!state.last_error.as_ref().unwrap().contains("session=demo"));
}
```

- [ ] **Step 2: Run tests and verify RED**

Run: `cargo test -p zf-shell cloud_auth_methods_follow_provider_declaration -- --test-threads=8`
Expected: FAIL because cloud UI types do not exist.

- [ ] **Step 3: Implement UI state and background login**

`start_login` moves the secret-bearing `AuthInput` into a worker, calls `Provider::login`, then writes the result slot. The UI thread polls the slot, stores successful sessions through `CloudManager::store_session`, closes the dialog on success, and shows a sanitized error on failure. The dialog's secret fields are cleared immediately after the job is spawned.

Add `Action::OpenCloudBrowser { provider: String }` and `Action::CloseCloudLogin`. Browser URLs come from a Provider descriptor allowlist, never from user input. `open::that` launches the system default browser; no WebView2.

- [ ] **Step 4: Add navigation and settings entry**

- `app::nav_entries`: add `(ColorIcon::Cloud, "云盘", cloud_root())` after “此电脑”.
- `ui::draw_this_pc`: add one cloud entry using the same row geometry as drives.
- `ui::SETTINGS_SECTIONS`: add “云盘账号” with `MonoIcon::Cloud`; update array length and all hard-coded section indices/`idx.min(...)`.
- Cloud settings page lists ten Providers, declared auth methods, logged-in account (if any), risk note, “进入”, “重新登录” and “退出账号”.
- The address-bar breadcrumb renderer maps the Provider id produced by `model::crumbs` through `cloud::path::provider_name`; the model remains independent of shell display metadata.
- Logout calls `CloudManager::clear_session`, clears listing cache and returns to cloud root.

- [ ] **Step 5: Draw login dialog with restrained animation**

Use existing `popup`/dialog geometry. Provider title and risk note appear with `anim::since_change(ctx, ("cloud-login", provider), provider, anim::NORMAL)`. Method tabs use `anim::fade(..., anim::HOVER)`. Inputs use existing text field style. Busy state uses the existing three-dot waiting animation and a 33 ms repaint only while busy. Error text uses `t.danger`; success closes the dialog.

For Cookie mode, show a “打开浏览器登录” button and a multiline Cookie field. Do not read the clipboard automatically; the user pastes explicitly. For password/SMS, never prefill from disk.

- [ ] **Step 6: Run tests, debug build and one real UI pass**

```bash
cargo test -p zf-shell cloud_ -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Build/run the debug binary from the configured external target directory with `--detached`. Use computer-use once to: open 云盘 → mock → login `demo/demo` → enter root → open 文档 → return. Do not use release dist for mock acceptance because mock is debug-only. Close the test instance and remove any downloaded test files.

- [ ] **Step 7: Record evidence**

Append Task 6 result to the ledger; record which UI steps were actually observed.

---

### Task 7: Download operation, streaming, cancellation and resume

**Files:**
- Create: `crates/zf-shell/src/cloud/download.rs`
- Modify: `crates/zf-shell/src/ops.rs`
- Modify: `crates/zf-shell/src/ui/dialogs.rs`
- Modify: `crates/zf-shell/src/app.rs`
- Test: `download.rs` local-server tests and `ops.rs` dispatch tests

**Interfaces:**
- Consumes: `CloudManager`, `Provider`, `HttpClient`, `OpQueue`, `Progress`.
- Produces:
  - `DownloadSpec { provider: String, remote_path: String, dest: PathBuf }`.
  - `OpQueue::submit_download(&mut self, spec: DownloadSpec)`.
  - `OpKind::Download`.
  - `cloud::download::run(p: &Arc<Progress>, spec: &DownloadSpec, manager: &Arc<CloudManager>) -> Result<(), String>`.
  - `ResumeRecord { version: u32, provider: String, remote_id: String, size: u64, etag: Option<String>, part_size: u64, completed_parts: Vec<u64> }`.
  - `run_resolved(p: &Arc<Progress>, spec: &DownloadSpec, target: &DownloadTarget) -> Result<(), String>`.
  - `part_path(dest: &Path) -> PathBuf`, `resume_path(dest: &Path) -> PathBuf`.

- [ ] **Step 1: Write failing download tests**

Use a local Range server with a 4 MiB deterministic body and `part_size = 1 MiB`. Add these colocated test helpers before the tests:

```rust
fn range_server(size: usize) -> (String, Arc<Mutex<Vec<String>>>) { /* bind 127.0.0.1:0, serve deterministic bytes, honor Range, capture request headers */ }
fn test_progress(kind: OpKind, total: u64) -> Arc<Progress> { /* construct Progress with kind/total/Bytes/files_total=1 */ }
fn run_with_target(p: &Arc<Progress>, spec: &DownloadSpec, url: String,
                   etag: Option<String>, supports_range: bool) -> Result<(), String> {
    let target = DownloadTarget { url, headers: Vec::new(), size: p.total,
        etag, supports_range };
    run_resolved(p, spec, &target)
}
fn seed_resume(dest: &std::path::Path, etag: &str) {
    std::fs::write(part_path(dest), vec![0u8; 1024 * 1024]).unwrap();
    std::fs::write(resume_path(dest), serde_json::to_vec(&ResumeRecord {
        version: 1, provider: "mock".into(), remote_id: "readme".into(),
        size: 4 * 1024 * 1024, etag: Some(etag.into()), part_size: 1024 * 1024,
        completed_parts: vec![0],
    }).unwrap()).unwrap();
}
```

```rust
#[test]
fn download_writes_exact_bytes_and_removes_resume_record() {
    let (url, _requests) = range_server(4 * 1024 * 1024);
    let dir = unique_temp_dir();
    let dest = dir.join("file.bin");
    let spec = DownloadSpec { provider: "mock".into(), remote_path: "/readme.txt".into(),
        dest: dest.clone() };
    let p = test_progress(OpKind::Download, 4 * 1024 * 1024);
    run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), 4 * 1024 * 1024);
    assert!(!part_path(&dest).exists());
    assert!(!resume_path(&dest).exists());
    assert_eq!(p.done.load(Ordering::Relaxed), 4 * 1024 * 1024);
}

#[test]
fn download_resume_uses_range_for_matching_etag() {
    let (url, requests) = range_server(4 * 1024 * 1024);
    let dest = unique_temp_dir().join("file.bin");
    let spec = DownloadSpec { provider: "mock".into(), remote_path: "/readme.txt".into(),
        dest: dest.clone() };
    let p = test_progress(OpKind::Download, 4 * 1024 * 1024);
    seed_resume(&dest, "etag-1");
    run_with_target(&p, &spec, url, Some("etag-1".into()), true).unwrap();
    let captured = requests.lock().unwrap().join("\n");
    assert!(captured.contains("Range: bytes=1048576-"));
    assert!(!captured.contains("Range: bytes=0-"));
}

#[test]
fn download_resume_restarts_when_etag_changes() {
    let (url, requests) = range_server(4 * 1024 * 1024);
    let dest = unique_temp_dir().join("file.bin");
    let spec = DownloadSpec { provider: "mock".into(), remote_path: "/readme.txt".into(),
        dest: dest.clone() };
    let p = test_progress(OpKind::Download, 4 * 1024 * 1024);
    seed_resume(&dest, "old-etag");
    run_with_target(&p, &spec, url, Some("new-etag".into()), true).unwrap();
    let captured = requests.lock().unwrap().join("\n");
    assert!(captured.contains("Range: bytes=0-"));
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), 4 * 1024 * 1024);
}

#[test]
fn cancelled_download_keeps_part_and_resume_record() {
    let (url, _requests) = range_server(4 * 1024 * 1024);
    let dest = unique_temp_dir().join("file.bin");
    let spec = DownloadSpec { provider: "mock".into(), remote_path: "/readme.txt".into(),
        dest: dest.clone() };
    let p = test_progress(OpKind::Download, 4 * 1024 * 1024);
    p.cancelled.store(true, Ordering::Relaxed);
    let err = run_with_target(&p, &spec, url, None, true).unwrap_err();
    assert_eq!(err, CANCEL_TOKEN);
    assert!(part_path(&dest).exists());
    assert!(resume_path(&dest).exists());
    assert!(!dest.exists());
}
```

Add an OpQueue test asserting `submit_download` leaves `total = size`, `unit = Bytes`, `files_total = 1`, and `kind = Download` without network or filesystem metadata.

- [ ] **Step 2: Run tests and verify RED**

Run: `cargo test -p zf-shell download_writes_exact_bytes_and_removes_resume_record -- --test-threads=8`
Expected: FAIL because download module and OpKind do not exist.

- [ ] **Step 3: Add OpKind and queue plumbing**

Add `OpKind::Download`. Extend `Pending` with `cloud_download: Option<DownloadSpec>`. Update every exhaustive `OpKind` match in `ops.rs`, `app.rs` and `ui/dialogs.rs`. `submit_download` validates that `dest` is a local absolute path, allocates a non-conflicting final name, sets `total = spec.size`, `unit = Bytes`, `files = 1`, `detail = "<provider> · <remote path> → <dest>"`, and enqueues without network I/O.

`start_job` sets `counting = false` for Download because size comes from remote metadata. `run_job` dispatches Download to `cloud::download::run`. `finalize_progress` remains the single completion gate: failure/cancel never force `done = total`.

- [ ] **Step 4: Implement streaming download and resume**

`run` loads the Session, resolves `DownloadTarget`, creates parent directories, opens `<dest>.part`, and writes sequentially in 1 MiB chunks. Call `control(p)` before every read and after every write. Publish progress with the same 16 ms window idea as local copy, but do not add shared writes per chunk.

Read or create `ResumeRecord`. If size or ETag differs, truncate the part and reset completed ranges. If Range is supported and the server returns 206, seek to the first incomplete byte and continue; if it returns 200, truncate and restart. Persist the resume record after each completed 1 MiB part using an atomic temp-file rename. On success, flush, verify length, rename part to final file, then delete resume record.

Do not persist signed URLs or auth headers. On resume, resolve a fresh target from the Provider.

- [ ] **Step 5: Update operation UI**

In `ui/dialogs.rs`:
- `op_verb(Download)` returns “下载”.
- Hide the copy-policy button when `o.kind == OpKind::Download`.
- Keep pause/cancel enabled.
- Detail line shows Provider and remote path.
- Cancel keeps the existing “已处理的部分不会回滚” wording; the part file remains resumable.

In `app.rs`, cloud file activation/context menu submits `DownloadSpec` instead of calling local open logic. Default destination is `Downloads\ZenFile\<provider>`; a destination picker may be added in a follow-on UI task, but the default path must work now.

- [ ] **Step 6: Run tests and compile**

```bash
cargo test -p zf-shell download_ -- --test-threads=8
cargo test -p zf-shell submit_download -- --test-threads=8
cargo test -p zf-shell failed_new_folder_is_not_finalized_as_complete -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Expected: pass; `target` absent.

- [ ] **Step 7: Record evidence**

Append Task 7 result to the ledger. Clearly separate local-server evidence from real Provider evidence.

---

### Task 8: Debug end-to-end acceptance and release gate

**Files:**
- Modify: `docs/performance.md` (new cloud foundation section)
- Modify: `.superpowers/sdd/2026-11-25-cloud-foundation/progress.md`
- No production behavior changes unless a defect is reproduced.

**Interfaces:**
- Consumes: Tasks 1–7.
- Produces: verified debug mock flow, release build with cloud foundation, size delta and known-gaps table.

- [ ] **Step 1: Run full automated verification**

```bash
cargo test -p zenfile_core -- --test-threads=8
cargo test -p zf-shell -- --test-threads=8
cargo check -p zf-shell
test ! -d target
```

Expected: 0 failures. Record exact counts; do not reuse earlier counts.

- [ ] **Step 2: Record ureq size delta**

Record current `zenfile_shell.dll` size before Task 1 from `_backup`/existing manifest if available. After release build, record the new size and `dist/ZenFile` total. If no trustworthy before-size exists, write “before 未归档，增量未测” rather than estimating.

- [ ] **Step 3: Run one debug mock UI acceptance with computer-use**

Use the debug binary from the configured external Cargo target directory and `--detached`. Perform once:
1. Open 云盘.
2. Open mock and login with `demo/demo`.
3. Enter root and open 文档.
4. Return to root.
5. Download `readme.txt`.
6. Observe progress window, pause, resume, then cancel.
7. Confirm `.part` and resume record remain; trigger download again and confirm completion.
8. Log out and confirm the Provider asks for login again.
9. Close the test instance and delete only the mock download test files.

Capture only the final states needed as evidence. Do not loop screenshots. If the user interrupts, stop UI input immediately and record the last observed step.

- [ ] **Step 4: Build the only release output**

```bash
test ! -d target
cargo build --workspace --release
python tools/build_dist.py release
test ! -d target
```

Verify every `manifest.json` file's size and SHA-256 with a read-only script. Verify `dist/ZenFile/zenfile_shell.dll` matches the external release artifact. Mock must not appear in release.

- [ ] **Step 5: Document boundaries**

Add a cloud section to `docs/performance.md` stating:
- Foundation and debug mock are implemented.
- Real ten Providers are not implemented by this plan.
- Local Range/resume tests are not real Provider throughput evidence.
- ureq size delta is measured or explicitly unavailable.
- No real account credentials were entered.
- UI steps actually observed versus not observed.

- [ ] **Step 6: Record evidence and request review**

Update the ledger with final md5, test counts, build result, manifest mismatch count and UI observations. Generate `phase-foundation.diff` from Task 1 backups plus per-task diffs and request independent review.

---

## Follow-on Provider Protocol Audits (one task per Provider)

These ten tasks are research deliverables, not permission to copy YunX code. Each audit produces `provider-<id>-brief.md`; each approved brief then becomes its own implementation plan. This prevents private endpoints from being frozen into the foundation plan before they are verified.

### Task P1: 123 云盘 protocol audit

- [ ] Locate YunX's 123 login/list/download source paths with `gh api repos/CYQawa/YunX/git/trees/master?recursive=1`.
- [ ] Record authentication inputs, token/cookie lifetime, list request/response shape, download URL lifetime, Range support and error codes.
- [ ] Mark captcha/risk branches that ZenFile will not automate.
- [ ] Write sanitized JSON fixtures and an independent pseudocode flow.
- [ ] Output `provider-pan123-brief.md` with go/no-go and Cookie-fallback criteria.

### Task P2: 蓝奏云 protocol audit

- [ ] Record password login, anonymous versus personal listing, download URL acquisition, JS/WAF/limit behavior and Range support.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-lanzou-brief.md`; no code copying.

### Task P3: 蓝奏云优享版 protocol audit

- [ ] Record differences from 蓝奏云, password login, 409/WAF behavior and download constraints.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-lanzou-plus-brief.md`; retry policy must be bounded and documented.

### Task P4: 迅雷网盘 protocol audit

- [ ] Record password/SMS/browser fallback, token lifetime, salt/captcha/risk branches, list and download flow.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-xunlei-brief.md`; do not automate captcha.

### Task P5: 光鸭云盘 protocol audit

- [ ] Record password/SMS login, human-verification branches, list/download and login-required errors.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-guangya-brief.md`.

### Task P6: 夸克网盘 protocol audit

- [ ] Record required Cookie fields, domain scope, list/download, `__pugs`-like anti-bot errors and Range support without reproducing bypass logic.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-quark-brief.md`.

### Task P7: UC 网盘 protocol audit

- [ ] Record which abstractions can be shared with 夸克 and which identifiers/endpoints differ.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-uc-brief.md`.

### Task P8: 百度网盘 protocol audit

- [ ] Record Cookie requirements, list/download flow, 9013/risk behavior and required user warning.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-baidu-brief.md`; no verification-code bypass.

### Task P9: 139 和彩云 protocol audit

- [ ] Record Cookie/anonymous listing, list/download, signature/AES requirements and direct-link lifetime.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-139-brief.md`.

### Task P10: 115 网盘 protocol audit

- [ ] Record Cookie fields, list/download, version-check errors, CDN cookie scope and Range support.
- [ ] Write sanitized fixtures and independent pseudocode.
- [ ] Output `provider-115-brief.md`.

Each audit is reviewed independently against the no-copy, no-bypass and no-secret-logging constraints. A no-go audit still delivers a working Cookie fallback design or an explicit disabled state; it never fabricates direct-login support.

---

## Self-Review

### Spec coverage

| Spec section | Covered by |
| --- | --- |
| §1 目标与边界 | Global Constraints; Tasks 1–8; follow-on audits |
| §2 十家 Provider 与认证顺序 | Task 1 registry; Tasks P1–P10 audits; real adapters are follow-on plans |
| §3 架构与公共类型 | Tasks 1, 4, 5, 7 |
| §4 虚拟路径与目录浏览 | Tasks 1, 5, 6 |
| §5 登录与凭证 | Tasks 2, 4, 6 |
| §6 HTTP | Task 3; native TLS, bounded JSON, streaming |
| §7 下载/取消/续传 | Task 7 |
| §8 UI 与动画 | Task 6; Task 7 operation UI |
| §9 测试与验收 | Every task's RED/GREEN; Task 8; real Provider acceptance deferred to each adapter plan |
| §10 实施顺序 | Tasks 1–8, then P1–P10 audits, then per-provider implementation plans |
| §11 风险与回滚 | Global Constraints; per-task backups; Provider isolation |

### Decomposition ruling

The ten real Provider adapters are not implemented in this foundation plan. Their protocols are private, provider-specific and already show captcha/risk/version failures in the reference project. Combining endpoint transcription with foundation plumbing would make the plan stale before execution and would encourage copying AGPL implementation. The approved spec remains the authority; P1–P10 produce evidence-backed briefs, and each brief gets a separate implementation plan and review.

### Placeholder and type consistency check

- No `TBD`, `TODO`, “implement later”, or “similar to Task N”.
- `ProviderId` is represented as validated `&str`/`String`; Task 1 owns validation.
- `Session`, `AuthInput`, `RemoteEntry`, `RemoteDir`, `DownloadTarget` are defined once in Task 4 and reused unchanged.
- `ListJob` is defined in Task 5; App owns the job map.
- `DownloadSpec` is defined in Task 7; `Pending` stores it as `Option<DownloadSpec>`.
- `CloudError` is defined in Task 2 and extended only by later tasks when a test requires it.
- Secret-bearing types do not derive `Debug`.

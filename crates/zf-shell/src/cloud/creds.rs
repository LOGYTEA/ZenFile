use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

const VAULT_VERSION: u32 = 1;
const MAX_VAULT_BYTES: u64 = 64 * 1024;
const DPAPI_ENTROPY: &[u8] = b"ZenFile cloud vault v1";
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
pub struct StoredSession {
    pub version: u32,
    pub provider: String,
    pub account: String,
    pub secret: String,
    pub expires_at: Option<u64>,
}

/// Error payloads are sanitized at construction; never attach credentials,
/// response bodies, or raw OS error strings.
#[derive(Debug)]
pub enum CloudError {
    AuthExpired,
    Protocol(String),
    /// HTTP 429 的映射目标；`classify_status` 已产出，服务端限流时才会触发。
    #[allow(dead_code)]
    RateLimited,
    Network(String),
    Io(String),
    /// 用户取消的映射目标；取消路径当前直接返回 `Ok`，保留给后续中断点。
    #[allow(dead_code)]
    Cancelled,
    Unsupported(String),
}

impl fmt::Display for CloudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthExpired => f.write_str("cloud authentication expired"),
            Self::Protocol(message)
            | Self::Network(message)
            | Self::Io(message)
            | Self::Unsupported(message) => f.write_str(message),
            Self::RateLimited => f.write_str("cloud provider rate limited"),
            Self::Cancelled => f.write_str("cloud operation cancelled"),
        }
    }
}

pub struct Vault {
    root: PathBuf,
}

impl Vault {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn save(&self, session: &StoredSession) -> Result<(), CloudError> {
        let path = self.account_path(&session.provider)?;
        let encrypted = {
            let plaintext = SecretBuffer(serde_json::to_vec(session).map_err(|_| {
                CloudError::Protocol("could not serialize credential record".into())
            })?);
            protect_data(&plaintext.0)?
        };
        let accounts_dir = self.root.join("accounts");
        fs::create_dir_all(&accounts_dir)
            .map_err(|_| CloudError::Io("could not create cloud account directory".into()))?;

        let temp_path = accounts_dir.join(format!(
            ".{}.{}.{}.tmp",
            session.provider,
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let mut temp_created = false;
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .map_err(|_| CloudError::Io("could not create temporary credential file".into()))?;
            temp_created = true;
            file.write_all(&encrypted)
                .map_err(|_| CloudError::Io("could not write encrypted credential file".into()))?;
            file.sync_all()
                .map_err(|_| CloudError::Io("could not sync encrypted credential file".into()))?;
            drop(file);
            fs::rename(&temp_path, &path).map_err(|_| {
                CloudError::Io("could not replace encrypted credential file".into())
            })?;
            Ok(())
        })();
        if result.is_err() && temp_created {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    pub fn load(&self, provider: &str) -> Result<Option<StoredSession>, CloudError> {
        let path = self.account_path(provider)?;
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => {
                return Err(CloudError::Io(
                    "could not read encrypted credential file".into(),
                ))
            }
        };
        let mut encrypted = Vec::new();
        file.take(MAX_VAULT_BYTES + 1)
            .read_to_end(&mut encrypted)
            .map_err(|_| CloudError::Io("could not read encrypted credential file".into()))?;
        if encrypted.len() as u64 > MAX_VAULT_BYTES {
            return Err(CloudError::Protocol(
                "credential record is too large".into(),
            ));
        }
        if encrypted.is_empty() {
            return Err(CloudError::Protocol("invalid credential record".into()));
        }
        let plaintext = unprotect_data(&encrypted)?;
        let session: StoredSession = serde_json::from_slice(&plaintext.0)
            .map_err(|_| CloudError::Protocol("invalid credential record".into()))?;
        if session.version != VAULT_VERSION {
            return Err(CloudError::Protocol(
                "unsupported credential record version".into(),
            ));
        }
        if session.provider != provider {
            return Err(CloudError::Protocol("credential provider mismatch".into()));
        }
        Ok(Some(session))
    }

    pub fn remove(&self, provider: &str) -> Result<(), CloudError> {
        let path = self.account_path(provider)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err(CloudError::Io(
                "could not remove encrypted credential file".into(),
            )),
        }
    }

    fn account_path(&self, provider: &str) -> Result<PathBuf, CloudError> {
        validate_provider(provider)?;
        Ok(self.root.join("accounts").join(format!("{provider}.bin")))
    }
}

fn validate_provider(provider: &str) -> Result<(), CloudError> {
    let mut bytes = provider.bytes();
    let valid_first = bytes
        .next()
        .map(|byte| byte.is_ascii_alphanumeric())
        .unwrap_or(false);
    if !valid_first
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(CloudError::Unsupported("invalid cloud provider id".into()));
    }
    Ok(())
}

struct SecretBuffer(Vec<u8>);

impl Drop for SecretBuffer {
    fn drop(&mut self) {
        zeroize(&mut self.0);
    }
}

fn zeroize(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn protect_data(input: &[u8]) -> Result<Vec<u8>, CloudError> {
    let input_len = u32::try_from(input.len())
        .map_err(|_| CloudError::Protocol("credential record is too large".into()))?;
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: input_len,
        pbData: input.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut output: CRYPT_INTEGER_BLOB = unsafe { std::mem::zeroed() };
    let protected = unsafe {
        CryptProtectData(
            &input_blob,
            std::ptr::null(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if protected == 0 {
        if !output.pbData.is_null() {
            if output.cbData > 0 {
                unsafe {
                    zeroize(std::slice::from_raw_parts_mut(
                        output.pbData,
                        output.cbData as usize,
                    ));
                }
            }
            unsafe {
                LocalFree(output.pbData as HLOCAL);
            }
        }
        return Err(CloudError::Io("DPAPI encryption failed".into()));
    }

    if output.pbData.is_null() {
        if output.cbData == 0 {
            return Ok(Vec::new());
        }
        return Err(CloudError::Io(
            "DPAPI encryption returned invalid data".into(),
        ));
    }
    let encrypted =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as HLOCAL);
    }
    Ok(encrypted)
}

fn unprotect_data(input: &[u8]) -> Result<SecretBuffer, CloudError> {
    let input_len = u32::try_from(input.len())
        .map_err(|_| CloudError::Protocol("credential record is too large".into()))?;
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: input_len,
        pbData: input.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut output: CRYPT_INTEGER_BLOB = unsafe { std::mem::zeroed() };
    let unprotected = unsafe {
        CryptUnprotectData(
            &input_blob,
            std::ptr::null_mut(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if unprotected == 0 {
        if !output.pbData.is_null() {
            if output.cbData > 0 {
                unsafe {
                    zeroize(std::slice::from_raw_parts_mut(
                        output.pbData,
                        output.cbData as usize,
                    ));
                }
            }
            unsafe {
                LocalFree(output.pbData as HLOCAL);
            }
        }
        return Err(CloudError::Io("DPAPI decryption failed".into()));
    }

    if output.pbData.is_null() {
        if output.cbData == 0 {
            return Ok(SecretBuffer(Vec::new()));
        }
        return Err(CloudError::Io(
            "DPAPI decryption returned invalid data".into(),
        ));
    }
    let plaintext = unsafe {
        let copied = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        zeroize(std::slice::from_raw_parts_mut(
            output.pbData,
            output.cbData as usize,
        ));
        LocalFree(output.pbData as HLOCAL);
        copied
    };
    Ok(SecretBuffer(plaintext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestRoot {
        path: PathBuf,
    }

    impl TestRoot {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("zf-cloud-vault-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn fake_session(provider: &str) -> StoredSession {
        StoredSession {
            version: 1,
            provider: provider.to_owned(),
            account: "demo@example.invalid".to_owned(),
            secret: "cookie=very-secret".to_owned(),
            expires_at: Some(4_000_000_000),
        }
    }

    fn assert_session_eq(actual: &StoredSession, expected: &StoredSession) {
        assert_eq!(actual.version, expected.version);
        assert_eq!(actual.provider, expected.provider);
        assert_eq!(actual.account, expected.account);
        assert_eq!(actual.secret, expected.secret);
        assert_eq!(actual.expires_at, expected.expires_at);
    }

    #[test]
    fn dpapi_vault_round_trips_without_plaintext_on_disk() {
        let root = TestRoot::new();
        let vault = Vault::new(root.path.clone());
        let record = fake_session("pan123");

        vault.save(&record).unwrap();
        vault.save(&record).unwrap();
        let record_path = root.path.join("accounts/pan123.bin");
        let encrypted = std::fs::read(&record_path).unwrap();
        assert!(!encrypted
            .windows(record.secret.len())
            .any(|window| window == record.secret.as_bytes()));

        let loaded = vault.load("pan123").unwrap().unwrap();
        assert_session_eq(&loaded, &record);

        vault.remove("pan123").unwrap();
        assert!(vault.load("pan123").unwrap().is_none());
        assert!(!record_path.exists());
    }

    #[test]
    fn vault_rejects_provider_ids_that_escape_accounts_directory() {
        let root = TestRoot::new();
        let sentinel = root.path.join("keep.bin");
        std::fs::write(&sentinel, b"keep").unwrap();
        let vault = Vault::new(root.path.clone());

        for bad in ["", "../x", "a/b", "a\\b", "C:x"] {
            assert!(matches!(vault.load(bad), Err(CloudError::Unsupported(_))));
            assert!(matches!(
                vault.save(&fake_session(bad)),
                Err(CloudError::Unsupported(_))
            ));
            assert!(matches!(vault.remove(bad), Err(CloudError::Unsupported(_))));
        }

        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
        assert_eq!(std::fs::read_dir(&root.path).unwrap().count(), 1);
    }

    #[test]
    fn dpapi_vault_rejects_provider_mismatch() {
        let root = TestRoot::new();
        let vault = Vault::new(root.path.clone());
        vault.save(&fake_session("lanzou")).unwrap();
        std::fs::rename(
            root.path.join("accounts/lanzou.bin"),
            root.path.join("accounts/pan123.bin"),
        )
        .unwrap();

        assert!(matches!(vault.load("pan123"), Err(CloudError::Protocol(_))));
    }

    #[test]
    fn dpapi_vault_rejects_unsupported_version() {
        let root = TestRoot::new();
        let vault = Vault::new(root.path.clone());
        let mut record = fake_session("pan123");
        record.version = 2;
        vault.save(&record).unwrap();

        assert!(matches!(vault.load("pan123"), Err(CloudError::Protocol(_))));
    }

    #[test]
    fn dpapi_vault_rejects_oversized_file_before_decryption() {
        let root = TestRoot::new();
        let vault = Vault::new(root.path.clone());
        let accounts = root.path.join("accounts");
        std::fs::create_dir_all(&accounts).unwrap();
        std::fs::write(accounts.join("pan123.bin"), vec![0_u8; 64 * 1024 + 1]).unwrap();

        match vault.load("pan123") {
            Err(CloudError::Protocol(message)) => {
                assert_eq!(message, "credential record is too large");
            }
            Ok(_) => panic!("oversized vault file must not load"),
            Err(error) => panic!("oversized vault file must fail before DPAPI, got {error:?}"),
        }
    }

    #[test]
    fn dpapi_vault_remove_missing_file_is_success() {
        let root = TestRoot::new();
        let vault = Vault::new(root.path.clone());

        vault.remove("pan123").unwrap();
        vault.remove("pan123").unwrap();
        assert!(vault.load("pan123").unwrap().is_none());

        vault.save(&fake_session("pan123")).unwrap();
        vault.remove("pan123").unwrap();
        vault.remove("pan123").unwrap();
        assert!(vault.load("pan123").unwrap().is_none());
    }

    #[test]
    fn dpapi_vault_accepts_provider_ids_matching_task1_rule() {
        let root = TestRoot::new();
        let vault = Vault::new(root.path.clone());
        let record = fake_session("A-1_z");

        vault.save(&record).unwrap();
        let loaded = vault.load("A-1_z").unwrap().unwrap();
        assert_session_eq(&loaded, &record);
        vault.remove("A-1_z").unwrap();
    }
}

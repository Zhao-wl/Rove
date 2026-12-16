//! Encrypted credential storage (Windows DPAPI), `env:VAR_NAME` resolution, and secret redaction.
//!
//! API keys are encrypted per Windows user via `CryptProtectData` with
//! `CRYPTPROTECT_UI_FORBIDDEN` and stored in `%APPDATA%\Rove\ai-secrets.bin`.
//! No plaintext API key is ever written to disk or emitted in diagnostics/logs.

use crate::config::{parse_env_prefix, KeySource, CONFIG_DIR_NAME};
use rove_base::{Error, Result};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

/// Filename for the DPAPI-encrypted secret map (`%APPDATA%\Rove\ai-secrets.bin`).
pub const SECRETS_FILE_NAME: &str = "ai-secrets.bin";

/// Binary header prefix identifying Rove's v1 DPAPI-encrypted secrets blob.
const BLOB_MAGIC: &[u8; 5] = b"RVAS\x01";

/// Application-scoped optional entropy mixed into DPAPI encryption/decryption.
#[cfg(windows)]
const DPAPI_ENTROPY: &[u8] = b"Rove.AiSecrets.v1";

/// Replacement token used by [`redact`] whenever a secret appears in text.
pub const REDACTED: &str = "[REDACTED]";

/// Manages DPAPI-encrypted API keys in `%APPDATA%\Rove\ai-secrets.bin`
/// (or an injected path for unit tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretStore {
    path: PathBuf,
}

impl SecretStore {
    /// Creates a [`SecretStore`] backed by a specific file path (useful for tests).
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Resolves `%APPDATA%\Rove\ai-secrets.bin` from an injectable environment lookup.
    pub fn path_from_env(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        let appdata = env("APPDATA").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(appdata)
                .join(CONFIG_DIR_NAME)
                .join(SECRETS_FILE_NAME),
        )
    }

    /// Returns the default secrets file path (`%APPDATA%\Rove\ai-secrets.bin`).
    pub fn default_path() -> Option<PathBuf> {
        Self::path_from_env(|key| std::env::var_os(key))
    }

    /// Opens the default per-user [`SecretStore`].
    pub fn open_default() -> Result<Self> {
        let path = Self::default_path().ok_or(Error::NotFound)?;
        Ok(Self::new(path))
    }

    /// Returns the backing file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stores (or updates) the secret for `profile_id` encrypted with Windows DPAPI.
    pub fn set(&self, profile_id: &str, secret: &str) -> Result<()> {
        let id = profile_id.trim();
        let trimmed = secret.trim();
        if id.is_empty() || trimmed.is_empty() {
            return Err(Error::InvalidInput);
        }
        let mut map = self.load_map()?;
        map.insert(id.to_string(), trimmed.to_string());
        self.save_map(&map)
    }

    /// Retrieves the decrypted secret for `profile_id`, or `Ok(None)` if not stored.
    pub fn get(&self, profile_id: &str) -> Result<Option<String>> {
        let id = profile_id.trim();
        if id.is_empty() {
            return Ok(None);
        }
        let map = self.load_map()?;
        Ok(map.get(id).cloned())
    }

    /// Removes the secret for `profile_id`, returning `true` if one existed.
    pub fn remove(&self, profile_id: &str) -> Result<bool> {
        let id = profile_id.trim();
        if id.is_empty() {
            return Ok(false);
        }
        let mut map = self.load_map()?;
        let removed = map.remove(id).is_some();
        if removed {
            self.save_map(&map)?;
        }
        Ok(removed)
    }

    /// Returns `true` if a DPAPI secret is stored for `profile_id`.
    pub fn has(&self, profile_id: &str) -> Result<bool> {
        Ok(self.get(profile_id)?.is_some())
    }

    /// Lists profile IDs currently present in the encrypted store.
    pub fn list_profile_ids(&self) -> Result<Vec<String>> {
        let map = self.load_map()?;
        Ok(map.into_keys().collect())
    }

    /// Handles a raw user input from the AI configuration UI:
    /// - If `input` starts with `env:` (case-insensitive), returns [`KeySource::EnvVar`] without
    ///   storing anything in DPAPI;
    /// - Otherwise, encrypts and stores `input` under `profile_id` and returns [`KeySource::Dpapi`].
    pub fn store_user_input(&self, profile_id: &str, input: &str) -> Result<KeySource> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(Error::InvalidInput);
        }
        if let Some(var_name) = parse_env_prefix(trimmed) {
            if var_name.is_empty() {
                return Err(Error::InvalidInput);
            }
            return Ok(KeySource::EnvVar(var_name.to_string()));
        }
        self.set(profile_id, trimmed)?;
        Ok(KeySource::Dpapi)
    }

    /// Resolves a secret for `profile_id` according to `source` using the process environment.
    pub fn resolve_secret(&self, profile_id: &str, source: &KeySource) -> Result<Option<String>> {
        self.resolve_secret_with_env(profile_id, source, |name| std::env::var(name).ok())
    }

    /// Resolves a secret for `profile_id` using an injectable environment lookup (for tests).
    pub fn resolve_secret_with_env(
        &self,
        profile_id: &str,
        source: &KeySource,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<String>> {
        match source {
            KeySource::EnvVar(raw_name) => {
                let var_name = parse_env_prefix(raw_name).unwrap_or(raw_name.trim());
                if var_name.is_empty() {
                    return Ok(None);
                }
                Ok(env(var_name)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()))
            }
            KeySource::Dpapi => {
                let Some(stored) = self.get(profile_id)? else {
                    return Ok(None);
                };
                if let Some(var_name) = parse_env_prefix(&stored) {
                    if var_name.is_empty() {
                        return Ok(None);
                    }
                    return Ok(env(var_name)
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty()));
                }
                Ok(Some(stored))
            }
        }
    }

    fn load_map(&self) -> Result<BTreeMap<String, String>> {
        let raw = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(err) => return Err(err.into()),
        };
        if raw.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ciphertext = raw.strip_prefix(BLOB_MAGIC).ok_or(Error::InvalidInput)?;
        let mut plaintext = dpapi_decrypt(ciphertext)?;
        let parsed = serde_json::from_slice::<BTreeMap<String, String>>(&plaintext)
            .map_err(|_| Error::InvalidInput);
        zeroize_bytes(&mut plaintext);
        parsed
    }

    fn save_map(&self, map: &BTreeMap<String, String>) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut plaintext = serde_json::to_vec(map).map_err(|_| Error::InvalidInput)?;
        let encrypted = dpapi_encrypt(&plaintext);
        zeroize_bytes(&mut plaintext);
        let ciphertext = encrypted?;

        let mut payload = Vec::with_capacity(BLOB_MAGIC.len() + ciphertext.len());
        payload.extend_from_slice(BLOB_MAGIC);
        payload.extend_from_slice(&ciphertext);

        let tmp_name = format!(
            ".{}.{}.tmp",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(SECRETS_FILE_NAME),
            std::process::id()
        );
        let tmp_path = self.path.with_file_name(tmp_name);
        fs::write(&tmp_path, &payload)?;
        if let Err(err) = fs::rename(&tmp_path, &self.path) {
            let write_res = fs::write(&self.path, &payload);
            let _ = fs::remove_file(&tmp_path);
            write_res.map_err(|_| Error::from(err))?;
        }
        Ok(())
    }
}

/// Resolves a secret using the default per-user [`SecretStore`] (`%APPDATA%\Rove\ai-secrets.bin`)
/// and the process environment.
pub fn resolve_secret(profile_id: &str, source: &KeySource) -> Result<Option<String>> {
    match source {
        KeySource::EnvVar(_) => {
            // EnvVar resolution does not require %APPDATA% to exist.
            let dummy = SecretStore::new(PathBuf::new());
            dummy.resolve_secret(profile_id, source)
        }
        KeySource::Dpapi => {
            let store = SecretStore::open_default()?;
            store.resolve_secret(profile_id, source)
        }
    }
}

/// Replaces every occurrence of `secret` inside `text` with `[REDACTED]`.
///
/// Guarantees API keys never appear in logs, error messages, or probe diagnostics.
pub fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    let mut out = text.replace(secret, REDACTED);
    let trimmed = secret.trim();
    if !trimmed.is_empty() && trimmed != secret {
        out = out.replace(trimmed, REDACTED);
    }
    out
}

/// Redacts multiple secret values from `text`.
pub fn redact_many<'a>(text: &str, secrets: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            out = redact(&out, secret);
        }
    }
    out
}

fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned mutable reference to a byte we exclusively own.
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Encrypts `plaintext` with Windows DPAPI bound to the current Windows user
/// (`CRYPTPROTECT_UI_FORBIDDEN`).
#[cfg(windows)]
pub fn dpapi_encrypt(plaintext: &[u8]) -> Result<Vec<u8>> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    struct LocalMem(*mut core::ffi::c_void);
    impl Drop for LocalMem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by CryptProtectData and must be freed via LocalFree.
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.0)));
                }
            }
        }
    }

    let len = u32::try_from(plaintext.len()).map_err(|_| Error::InvalidInput)?;
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: plaintext.as_ptr().cast_mut(),
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut output_blob = CRYPT_INTEGER_BLOB::default();

    // SAFETY: All input pointers live for the duration of the call; `output_blob.pbData` is freed
    // immediately via `LocalMem` on scope exit.
    unsafe {
        CryptProtectData(
            &input_blob,
            PCWSTR::null(),
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output_blob,
        )
        .map_err(|e| Error::Io {
            kind: std::io::ErrorKind::Other,
            message: format!("DPAPI CryptProtectData failed: {e}"),
        })?;

        let _guard = LocalMem(output_blob.pbData.cast());
        let slice = std::slice::from_raw_parts(output_blob.pbData, output_blob.cbData as usize);
        Ok(slice.to_vec())
    }
}

/// Decrypts a Windows DPAPI ciphertext produced by [`dpapi_encrypt`] (`CRYPTPROTECT_UI_FORBIDDEN`).
#[cfg(windows)]
pub fn dpapi_decrypt(ciphertext: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    struct LocalMem(*mut core::ffi::c_void, usize);
    impl Drop for LocalMem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` points to `self.1` plaintext bytes allocated by CryptUnprotectData.
                // Zeroize before releasing back to the OS heap.
                unsafe {
                    let slice = std::slice::from_raw_parts_mut(self.0.cast::<u8>(), self.1);
                    zeroize_bytes(slice);
                    let _ = LocalFree(Some(HLOCAL(self.0)));
                }
            }
        }
    }

    let len = u32::try_from(ciphertext.len()).map_err(|_| Error::InvalidInput)?;
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: ciphertext.as_ptr().cast_mut(),
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut output_blob = CRYPT_INTEGER_BLOB::default();

    // SAFETY: All input pointers live for the duration of the call; `output_blob.pbData` is
    // zeroized and freed via `LocalMem` on scope exit.
    unsafe {
        CryptUnprotectData(
            &input_blob,
            None,
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output_blob,
        )
        .map_err(|e| Error::Io {
            kind: std::io::ErrorKind::InvalidData,
            message: format!("DPAPI CryptUnprotectData failed: {e}"),
        })?;

        let _guard = LocalMem(output_blob.pbData.cast(), output_blob.cbData as usize);
        let slice = std::slice::from_raw_parts(output_blob.pbData, output_blob.cbData as usize);
        Ok(slice.to_vec())
    }
}

/// Non-Windows fallback: DPAPI is Windows-only.
#[cfg(not(windows))]
pub fn dpapi_encrypt(_plaintext: &[u8]) -> Result<Vec<u8>> {
    Err(Error::Unsupported)
}

/// Non-Windows fallback: DPAPI is Windows-only.
#[cfg(not(windows))]
pub fn dpapi_decrypt(_ciphertext: &[u8]) -> Result<Vec<u8>> {
    Err(Error::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_removes_exact_and_trimmed_secrets() {
        let secret = "sk-ant-api03-very-secret-value";
        let log = format!("Authorization: Bearer {secret}; echo {secret} failed");
        let safe = redact(&log, secret);
        assert!(!safe.contains(secret));
        assert_eq!(
            safe,
            "Authorization: Bearer [REDACTED]; echo [REDACTED] failed"
        );

        assert_eq!(redact("unchanged text", ""), "unchanged text");
        assert_eq!(redact("key=abc-123", "  abc-123  "), "key=[REDACTED]");
    }

    #[test]
    fn env_var_resolution_works_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path().join(SECRETS_FILE_NAME));
        let source = KeySource::from_user_input("env:ROVE_TEST_KEY");
        assert_eq!(source, KeySource::EnvVar("ROVE_TEST_KEY".into()));

        let resolved = store
            .resolve_secret_with_env("api-default", &source, |name| {
                (name == "ROVE_TEST_KEY").then(|| "  sk-from-env  ".to_string())
            })
            .unwrap();
        assert_eq!(resolved.as_deref(), Some("sk-from-env"));

        let missing = store
            .resolve_secret_with_env("api-default", &source, |_| None)
            .unwrap();
        assert_eq!(missing, None);
        assert!(!store.path().exists());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_roundtrip_and_encrypted_disk_storage_never_leak_plaintext() {
        let plaintext = b"sk-live-secret-payload-9876543210";
        let ciphertext = dpapi_encrypt(plaintext).unwrap();
        assert_ne!(ciphertext, plaintext);
        assert!(
            !ciphertext.windows(plaintext.len()).any(|w| w == plaintext),
            "DPAPI ciphertext must not contain plaintext"
        );
        let decrypted = dpapi_decrypt(&ciphertext).unwrap();
        assert_eq!(decrypted, plaintext);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Rove").join(SECRETS_FILE_NAME);
        let store = SecretStore::new(path.clone());
        assert_eq!(store.get("api-default").unwrap(), None);

        let secret_val = "sk-rove-dpapi-secret-xyz";
        let source = store.store_user_input("api-default", secret_val).unwrap();
        assert_eq!(source, KeySource::Dpapi);

        let disk_bytes = fs::read(&path).unwrap();
        assert!(disk_bytes.starts_with(BLOB_MAGIC));
        assert!(
            !disk_bytes
                .windows(secret_val.len())
                .any(|w| w == secret_val.as_bytes()),
            "secrets file on disk must never contain plaintext API key"
        );

        assert!(store.has("api-default").unwrap());
        assert_eq!(
            store
                .resolve_secret("api-default", &KeySource::Dpapi)
                .unwrap()
                .as_deref(),
            Some(secret_val)
        );
        assert_eq!(store.list_profile_ids().unwrap(), vec!["api-default"]);

        // User input starting with `env:` returns EnvVar without overwriting DPAPI.
        let env_source = store
            .store_user_input("api-default", "env:MY_CUSTOM_KEY")
            .unwrap();
        assert_eq!(env_source, KeySource::EnvVar("MY_CUSTOM_KEY".into()));

        assert!(store.remove("api-default").unwrap());
        assert!(!store.remove("api-default").unwrap());
        assert_eq!(store.get("api-default").unwrap(), None);
    }

    #[test]
    fn corrupted_secrets_file_returns_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SECRETS_FILE_NAME);
        fs::write(&path, b"not-valid-magic").unwrap();
        let store = SecretStore::new(path);
        assert_eq!(store.get("api-default").unwrap_err(), Error::InvalidInput);
    }
}

//! Local secret storage.
//!
//! V1.0 stores device tokens and refresh tokens in a 0600 JSON file inside the
//! data directory. The OS keychain (Keychain / Credential Manager / libsecret)
//! is the planned replacement; see docs/architecture/decisions/0006-secret-storage.md.
//!
//! Rules:
//! * the file is written atomically and chmod 0600 on Unix,
//! * values are never logged (SecretStore implements Debug with redaction),
//! * reading tolerates a missing file (empty store).

use crate::CryptoError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SecretFile {
    version: u8,
    entries: BTreeMap<String, String>,
}

/// A file-backed secret store.
#[derive(Clone)]
pub struct SecretStore {
    path: PathBuf,
    doc: SecretFile,
}

impl std::fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretStore")
            .field("path", &self.path)
            .field("keys", &self.doc.entries.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl SecretStore {
    /// Open (or create in memory) a store at the given path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CryptoError> {
        let path = path.as_ref().to_path_buf();
        if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| CryptoError::Storage(format!("read secrets: {e}")))?;
            let doc: SecretFile = serde_json::from_str(&raw)
                .map_err(|e| CryptoError::Storage(format!("parse secrets: {e}")))?;
            Ok(Self { path, doc })
        } else {
            Ok(Self {
                path,
                doc: SecretFile {
                    version: 1,
                    entries: BTreeMap::new(),
                },
            })
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.doc.entries.get(key).map(String::as_str)
    }

    pub fn require(&self, key: &str) -> Result<&str, CryptoError> {
        self.get(key)
            .ok_or_else(|| CryptoError::SecretNotFound(key.to_string()))
    }

    /// Set and persist a secret.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), CryptoError> {
        self.doc.entries.insert(key.to_string(), value.to_string());
        self.save()
    }

    /// Remove and persist.
    pub fn remove(&mut self, key: &str) -> Result<bool, CryptoError> {
        let removed = self.doc.entries.remove(key).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn keys(&self) -> Vec<&str> {
        self.doc.entries.keys().map(String::as_str).collect()
    }

    fn save(&self) -> Result<(), CryptoError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CryptoError::Storage(format!("create secrets dir: {e}")))?;
        }
        let json = serde_json::to_vec_pretty(&self.doc)
            .map_err(|e| CryptoError::Storage(format!("serialise secrets: {e}")))?;
        let tmp = self.path.with_extension("tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .map_err(|e| CryptoError::Storage(format!("open secrets tmp: {e}")))?;
        file.write_all(&json)
            .map_err(|e| CryptoError::Storage(format!("write secrets: {e}")))?;
        file.sync_all()
            .map_err(|e| CryptoError::Storage(format!("sync secrets: {e}")))?;
        std::fs::rename(&tmp, &self.path)
            .map_err(|e| CryptoError::Storage(format!("rename secrets: {e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "er-secrets-{tag}-{}-{}",
            std::process::id(),
            er_core::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("secrets.json")
    }

    #[test]
    fn missing_file_is_empty_store() {
        let store = SecretStore::open(temp_path("missing")).unwrap();
        assert!(store.get("token").is_none());
        assert!(store.keys().is_empty());
    }

    #[test]
    fn set_get_persist() {
        let path = temp_path("persist");
        let mut store = SecretStore::open(&path).unwrap();
        store.set("device_token", "abc123").unwrap();
        store.set("refresh_token", "r1").unwrap();
        drop(store);

        let reopened = SecretStore::open(&path).unwrap();
        assert_eq!(reopened.get("device_token"), Some("abc123"));
        assert_eq!(reopened.require("refresh_token").unwrap(), "r1");
        assert_eq!(reopened.keys().len(), 2);
    }

    #[test]
    fn remove_is_persisted() {
        let path = temp_path("remove");
        let mut store = SecretStore::open(&path).unwrap();
        store.set("a", "1").unwrap();
        assert!(store.remove("a").unwrap());
        assert!(!store.remove("a").unwrap());
        let reopened = SecretStore::open(&path).unwrap();
        assert!(reopened.get("a").is_none());
    }

    #[test]
    fn missing_key_reports_error() {
        let store = SecretStore::open(temp_path("missing-key")).unwrap();
        assert!(matches!(
            store.require("nope"),
            Err(CryptoError::SecretNotFound(_))
        ));
    }

    #[test]
    fn file_is_private_on_unix() {
        let path = temp_path("perm");
        let mut store = SecretStore::open(&path).unwrap();
        store.set("k", "v").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn debug_does_not_leak_values() {
        let path = temp_path("debug");
        let mut store = SecretStore::open(&path).unwrap();
        store.set("device_token", "super-secret").unwrap();
        let rendered = format!("{store:?}");
        assert!(!rendered.contains("super-secret"));
        assert!(rendered.contains("device_token"));
    }
}

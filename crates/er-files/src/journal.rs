//! Durable resume journal.
//!
//! The journal is what makes resume survive a process restart. It records the
//! last durably flushed offset together with the digest of that prefix, so a
//! crash between "bytes reached the disk" and "journal was updated" can never
//! make the receiver trust bytes it does not actually have: the prefix digest is
//! recomputed from the temporary file before resuming, and a mismatch throws the
//! partial file away instead of silently splicing corrupt data.
//!
//! Journals are JSON, written to a sibling file and atomically renamed, and
//! always live under \`<receive_root>/.er-files/journal\`.

use crate::error::io_error;
use crate::hash;
use crate::path::MAX_NAME_BYTES;
use crate::time::now_ms;
use crate::WORK_DIR;
use er_core::error::Result;
use er_core::ids::{Id128, TransferId};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Current journal schema version.
pub const JOURNAL_VERSION: u32 = 1;
/// Longest partial file name we accept from disk (guards against absurd names).
const MAX_PART_NAME: usize = MAX_NAME_BYTES;

/// One resumable transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub version: u32,
    pub transfer_id: TransferId,
    /// Lowercase hex SHA-256 of the whole file, as offered by the sender.
    pub sha256: String,
    pub total_size: u64,
    /// Bytes durably written to the partial file.
    pub offset: u64,
    /// Lowercase hex SHA-256 over the first \`offset\` bytes.
    pub prefix_digest: String,
    /// File name (never a path) of the partial file inside the temp directory.
    pub part_file: String,
    pub created_ms: i64,
    pub updated_ms: i64,
}

impl Journal {
    pub fn new(transfer_id: TransferId, sha256: &str, total_size: u64, part_file: &str) -> Self {
        let now = now_ms();
        Self {
            version: JOURNAL_VERSION,
            transfer_id,
            sha256: sha256.to_string(),
            total_size,
            offset: 0,
            prefix_digest: String::new(),
            part_file: part_file.to_string(),
            created_ms: now,
            updated_ms: now,
        }
    }

    /// Update the durable offset and its prefix digest.
    pub fn record(&mut self, offset: u64, prefix_digest: String) {
        self.offset = offset;
        self.prefix_digest = prefix_digest;
        self.updated_ms = now_ms();
    }

    /// Confirm the partial file still matches the recorded offset and digest.
    pub async fn verify_partial(&self, part: &Path) -> Result<bool> {
        let Ok(meta) = tokio::fs::metadata(part).await else {
            return Ok(false);
        };
        if !meta.is_file() || meta.len() < self.offset {
            return Ok(false);
        }
        if self.offset == 0 {
            return Ok(true);
        }
        let (read, digest) = hash::hash_prefix(part, self.offset).await?;
        Ok(read == self.offset && digest == self.prefix_digest)
    }
}

/// Directory-backed journal store.
#[derive(Debug, Clone)]
pub struct JournalStore {
    dir: PathBuf,
}

impl JournalStore {
    /// \`receive_root/.er-files/journal\`.
    pub fn new(receive_root: &Path) -> Self {
        Self {
            dir: receive_root.join(WORK_DIR).join("journal"),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub async fn ensure_dir(&self) -> Result<()> {
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|e| io_error("create journal directory", e))
    }

    pub fn path_for(&self, id: TransferId) -> PathBuf {
        self.dir.join(format!("{}.json", id.as_id128().encode()))
    }

    /// Load a journal. Missing, unreadable or stale-schema journals are treated
    /// as absent: the worst case is a restart from zero, never a corrupt splice.
    pub async fn load(&self, id: TransferId) -> Result<Option<Journal>> {
        let path = self.path_for(id);
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(io_error("read journal", err)),
        };
        match serde_json::from_slice::<Journal>(&bytes) {
            Ok(journal) if journal.version == JOURNAL_VERSION => {
                if journal.transfer_id != id {
                    tracing::warn!(?path, "journal transfer id mismatch, ignoring");
                    return Ok(None);
                }
                if journal.part_file.is_empty() || journal.part_file.len() > MAX_PART_NAME {
                    tracing::warn!(?path, "journal part file name invalid, ignoring");
                    return Ok(None);
                }
                Ok(Some(journal))
            }
            Ok(other) => {
                tracing::warn!(
                    version = other.version,
                    "unsupported journal version, ignoring"
                );
                Ok(None)
            }
            Err(err) => {
                tracing::warn!(?path, "corrupt journal ignored: {err}");
                Ok(None)
            }
        }
    }

    /// Atomically persist a journal (write + rename).
    pub async fn save(&self, journal: &Journal) -> Result<()> {
        self.ensure_dir().await?;
        let path = self.path_for(journal.transfer_id);
        let tmp = path.with_extension("json.tmp");
        let encoded = serde_json::to_vec_pretty(journal)?;
        tokio::fs::write(&tmp, &encoded)
            .await
            .map_err(|e| io_error("write journal", e))?;
        // Fsync the journal itself: rename alone does not guarantee the payload
        // reached stable storage before the next crash.
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&tmp)
            .await
            .map_err(|e| io_error("open journal for sync", e))?;
        file.sync_all()
            .await
            .map_err(|e| io_error("sync journal", e))?;
        tokio::fs::rename(&tmp, &path)
            .await
            .map_err(|e| io_error("publish journal", e))?;
        Ok(())
    }

    pub async fn remove(&self, id: TransferId) -> Result<()> {
        let path = self.path_for(id);
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(io_error("remove journal", err)),
        }
    }

    /// Enumerate every readable journal (used by the UI to offer resumes).
    pub async fn list(&self) -> Result<Vec<Journal>> {
        let mut out = Vec::new();
        let mut entries = match tokio::fs::read_dir(&self.dir).await {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(err) => return Err(io_error("list journals", err)),
        };
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| io_error("iterate journals", e))?
        {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(id128) = Id128::decode(stem) else {
                continue;
            };
            let id = TransferId::from_id128(id128);
            if let Ok(Some(journal)) = self.load(id).await {
                out.push(journal);
            }
        }
        Ok(out)
    }
}

/// Name of the partial file for a transfer.
pub fn part_file_name(id: TransferId) -> String {
    format!("{}.part", id.as_id128().encode())
}

/// Reject journals that do not describe the offered file.
pub(crate) fn matches_offer(
    journal: &Journal,
    sha256: &str,
    total_size: u64,
    part_file: &str,
) -> bool {
    journal.sha256 == sha256 && journal.total_size == total_size && journal.part_file == part_file
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "er-files-journal-{}-{}-{}",
            std::process::id(),
            tag,
            now_ms()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    #[tokio::test]
    async fn save_load_remove_roundtrip() {
        let root = temp_root("roundtrip");
        let store = JournalStore::new(&root);
        let id = TransferId::generate();
        let mut journal = Journal::new(id, &"c".repeat(64), 4096, &part_file_name(id));
        journal.record(2048, "d".repeat(64));
        store.save(&journal).await.expect("save");

        let loaded = store.load(id).await.expect("load").expect("present");
        assert_eq!(loaded, journal);
        assert_eq!(store.list().await.expect("list").len(), 1);

        store.remove(id).await.expect("remove");
        assert!(store.load(id).await.expect("load").is_none());
        assert!(store.list().await.expect("list").is_empty());
        tokio::fs::remove_dir_all(&root).await.expect("cleanup");
    }

    #[tokio::test]
    async fn corrupt_journal_is_ignored() {
        let root = temp_root("corrupt");
        let store = JournalStore::new(&root);
        store.ensure_dir().await.expect("dir");
        let id = TransferId::generate();
        tokio::fs::write(store.path_for(id), b"{not json")
            .await
            .expect("write");
        assert!(store.load(id).await.expect("load").is_none());

        // Unknown schema version is also treated as absent.
        let mut journal = Journal::new(id, &"e".repeat(64), 1, &part_file_name(id));
        journal.version = 99;
        tokio::fs::write(
            store.path_for(id),
            serde_json::to_vec(&journal).expect("encode"),
        )
        .await
        .expect("write");
        assert!(store.load(id).await.expect("load").is_none());
        tokio::fs::remove_dir_all(&root).await.expect("cleanup");
    }

    #[tokio::test]
    async fn prefix_verification_detects_tampering() {
        let root = temp_root("verify");
        let store = JournalStore::new(&root);
        let id = TransferId::generate();
        let part = root.join(part_file_name(id));
        let data: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        tokio::fs::write(&part, &data).await.expect("write part");
        let (_, digest) = hash::hash_prefix(&part, 2048).await.expect("hash");

        let mut journal = Journal::new(id, &"f".repeat(64), data.len() as u64, &part_file_name(id));
        journal.record(2048, digest);
        assert!(journal.verify_partial(&part).await.expect("verify"));

        // Flip a byte inside the journalled prefix.
        let mut tampered = data.clone();
        tampered[10] ^= 0xff;
        tokio::fs::write(&part, &tampered).await.expect("rewrite");
        assert!(!journal.verify_partial(&part).await.expect("verify"));

        // A truncated file cannot cover the recorded offset either.
        tokio::fs::write(&part, &data[..1024])
            .await
            .expect("truncate");
        assert!(!journal.verify_partial(&part).await.expect("verify"));

        tokio::fs::remove_dir_all(&root).await.expect("cleanup");
        let _ = store;
    }

    #[test]
    fn matches_offer_checks_digest_size_and_part_name() {
        let id = TransferId::generate();
        let part = part_file_name(id);
        let journal = Journal::new(id, &"a".repeat(64), 100, &part);
        assert!(matches_offer(&journal, &"a".repeat(64), 100, &part));
        assert!(!matches_offer(&journal, &"b".repeat(64), 100, &part));
        assert!(!matches_offer(&journal, &"a".repeat(64), 101, &part));
        assert!(!matches_offer(&journal, &"a".repeat(64), 100, "other.part"));
    }
}

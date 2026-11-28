//! Streaming SHA-256 helpers over real files.

use crate::error::io_error;
use er_core::error::Result;
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::io::AsyncReadExt;

/// Read buffer used for every digest pass (bounded memory on multi-GB files).
pub const HASH_BUF_LEN: usize = 64 * 1024;

/// Incremental digest state plus the result of one prefix pass.
///
/// The hasher is returned so a resumed transfer can keep extending the same
/// state instead of re-reading the prefix on every journal tick.
pub struct PrefixHash {
    pub bytes: u64,
    pub hasher: Sha256,
    pub digest: String,
}

/// Hash a whole file without loading it into memory.
///
/// Returns the number of bytes hashed together with the lowercase hex digest.
pub async fn hash_file(path: &Path) -> Result<(u64, String)> {
    hash_prefix(path, u64::MAX).await
}

/// Hash at most `limit` leading bytes of a file.
///
/// The returned byte count can be smaller than `limit` when the file is
/// shorter; callers compare it against the expected length before trusting the
/// digest.
pub async fn hash_prefix(path: &Path, limit: u64) -> Result<(u64, String)> {
    let state = hash_prefix_with_state(path, limit).await?;
    Ok((state.bytes, state.digest))
}

/// Hash up to `limit` leading bytes, keeping the streaming state alive.
pub async fn hash_prefix_with_state(path: &Path, limit: u64) -> Result<PrefixHash> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| io_error("open for hashing", e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUF_LEN];
    let mut total: u64 = 0;
    loop {
        let want = if limit == u64::MAX {
            HASH_BUF_LEN
        } else {
            let remaining = limit.saturating_sub(total);
            if remaining == 0 {
                break;
            }
            remaining.min(HASH_BUF_LEN as u64) as usize
        };
        let read = file
            .read(&mut buf[..want])
            .await
            .map_err(|e| io_error("read while hashing", e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        total += read as u64;
    }
    let digest = live_digest(&hasher);
    Ok(PrefixHash {
        bytes: total,
        hasher,
        digest,
    })
}

/// Produce the hex digest of a live hasher without giving it up.
pub fn live_digest(hasher: &Sha256) -> String {
    hex::encode(hasher.clone().finalize())
}

/// True for a 64 character lowercase hex string (the only digest form the
/// protocol accepts).
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("er-files-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join(name)
    }

    #[test]
    fn digest_validation() {
        assert!(is_sha256_hex(&"a".repeat(64)));
        assert!(!is_sha256_hex(&"A".repeat(64)));
        assert!(!is_sha256_hex("abc"));
        assert!(!is_sha256_hex(&"z".repeat(64)));
    }

    #[tokio::test]
    async fn hashes_whole_file_and_prefix() {
        let path = temp_path("sample.bin");
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        tokio::fs::write(&path, &data).await.expect("write");

        let (len, digest) = hash_file(&path).await.expect("hash");
        assert_eq!(len, data.len() as u64);
        assert_eq!(digest.len(), 64);

        let (prefix_len, prefix_digest) = hash_prefix(&path, 4096).await.expect("prefix");
        assert_eq!(prefix_len, 4096);
        assert_ne!(prefix_digest, digest);

        let (short_len, _) = hash_prefix(&path, 1_000_000).await.expect("clamped");
        assert_eq!(short_len, data.len() as u64);

        tokio::fs::remove_file(&path).await.expect("cleanup");
    }

    #[tokio::test]
    async fn missing_file_reports_not_found() {
        let path = temp_path("missing.bin");
        let err = hash_file(&path).await.expect_err("must fail");
        assert_eq!(err.code, er_core::error::ErrorCode::FileNotFound);
    }
}

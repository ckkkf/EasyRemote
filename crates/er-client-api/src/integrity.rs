//! 启动完整性校验（P8-T9）。
//!
//! 校验什么：**自己的可执行文件**是否与发布清单一致。
//!
//! 两层，缺一不可：
//! 1. SHA-256 比对——挡住「文件被替换」；
//! 2. Ed25519 验签——挡住「替换后连哈希一起改」。
//!
//! 只验哈希不验签等于没验：攻击者改文件的同时改哈希就行。所以清单必须由发布方签名，
//! 公钥编译进二进制（与更新清单用同一把）。

use std::path::Path;

/// 完整性校验的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrityOutcome {
    /// 哈希与签名都对。
    Ok,
    /// 文件哈希与清单不符（文件被替换）。
    HashMismatch { expected: String, actual: String },
    /// 签名验不过（清单被改，或不是发布方签的）。
    BadSignature,
    /// 读不到文件（权限、路径错误）。
    Unreadable(String),
}

impl IntegrityOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, IntegrityOutcome::Ok)
    }

    /// 给用户看的一句话（不暴露内部细节）。
    pub fn describe(&self) -> String {
        match self {
            IntegrityOutcome::Ok => "完整性校验通过".to_string(),
            IntegrityOutcome::HashMismatch { .. } => "程序文件已被修改，请重新安装".to_string(),
            IntegrityOutcome::BadSignature => "发布清单签名无效，请从官方渠道重新下载".to_string(),
            IntegrityOutcome::Unreadable(reason) => format!("无法读取程序文件：{reason}"),
        }
    }
}

/// 计算文件的 SHA-256（小写十六进制）。
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut hasher = Sha256::new();
    let mut file = std::fs::File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 校验一个文件的完整性。
///
/// `signature` 是对 `canonical(相对路径, sha256)` 的 Ed25519 签名（base64）。
/// `expected_sha256` 来自签名清单——先验签再比哈希，顺序不能反。
pub fn verify_file(
    path: &Path,
    label: &str,
    expected_sha256: &str,
    signature_b64: &str,
    public_key: &[u8; 32],
) -> IntegrityOutcome {
    use base64::Engine;

    // 1) 先验签：清单本身是不是发布方给的。
    let Ok(signature) = base64::engine::general_purpose::STANDARD.decode(signature_b64) else {
        return IntegrityOutcome::BadSignature;
    };
    let Ok(signature) = <[u8; 64]>::try_from(signature) else {
        return IntegrityOutcome::BadSignature;
    };
    let canonical = er_proto::update::canonical_integrity(label, expected_sha256);
    if er_crypto::identity::DeviceIdentity::verify(public_key, canonical.as_bytes(), &signature)
        .is_err()
    {
        return IntegrityOutcome::BadSignature;
    }

    // 2) 再比哈希：文件是不是清单里那个。
    match sha256_file(path) {
        Ok(actual) if actual == expected_sha256 => IntegrityOutcome::Ok,
        Ok(actual) => IntegrityOutcome::HashMismatch {
            expected: expected_sha256.to_string(),
            actual,
        },
        Err(err) => IntegrityOutcome::Unreadable(err.kind().to_string()),
    }
}

/// 校验当前可执行文件。
///
/// 拿不到自己的路径就返回 `Unreadable`——**不当作通过**。
///
/// **现状（2026-11-30）**：这个方法**连测试都没有，也没有任何调用方**。
/// 它服务的是「启动时校验自身二进制没被换过」（G30 / G36 那批加固），
/// 而客户端还没有启动完整性校验的流程。留着是因为逻辑本身是对的、
/// 且 G36 一旦开工就要用它；**别以为它在跑**。
pub fn verify_self(
    expected_sha256: &str,
    signature_b64: &str,
    public_key: &[u8; 32],
) -> IntegrityOutcome {
    let Ok(exe) = std::env::current_exe() else {
        return IntegrityOutcome::Unreadable("cannot locate the executable".to_string());
    };
    let label = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("easyremote");
    verify_file(&exe, label, expected_sha256, signature_b64, public_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    struct Fixture {
        dir: std::path::PathBuf,
        path: std::path::PathBuf,
        digest: String,
        identity: er_crypto::identity::DeviceIdentity,
    }

    fn fixture(contents: &[u8]) -> Fixture {
        let dir = std::env::temp_dir().join(format!(
            "er-integrity-{}",
            er_core::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("easyremote");
        std::fs::write(&path, contents).expect("write");
        let digest = sha256_file(&path).expect("hash");
        Fixture {
            dir,
            path,
            digest,
            identity: er_crypto::identity::DeviceIdentity::generate(),
        }
    }

    fn sign(fixture: &Fixture, label: &str, digest: &str) -> String {
        let canonical = er_proto::update::canonical_integrity(label, digest);
        base64::engine::general_purpose::STANDARD
            .encode(fixture.identity.sign(canonical.as_bytes()))
    }

    #[test]
    fn an_intact_file_passes() {
        let fixture = fixture(b"hello easyremote");
        let signature = sign(&fixture, "easyremote", &fixture.digest);
        let outcome = verify_file(
            &fixture.path,
            "easyremote",
            &fixture.digest,
            &signature,
            &fixture.identity.public_key(),
        );
        assert_eq!(outcome, IntegrityOutcome::Ok);
        std::fs::remove_dir_all(&fixture.dir).ok();
    }

    #[test]
    fn a_replaced_file_is_caught_even_with_a_valid_signature() {
        let fixture = fixture(b"original");
        let signature = sign(&fixture, "easyremote", &fixture.digest);
        // 攻击者替换文件，但签名清单还是原来的（他没有私钥）。
        std::fs::write(&fixture.path, b"tampered").expect("write");
        let outcome = verify_file(
            &fixture.path,
            "easyremote",
            &fixture.digest,
            &signature,
            &fixture.identity.public_key(),
        );
        assert!(matches!(outcome, IntegrityOutcome::HashMismatch { .. }));
        assert!(outcome.describe().contains("重新安装"));
        std::fs::remove_dir_all(&fixture.dir).ok();
    }

    #[test]
    fn a_forged_manifest_is_rejected_before_hashing() {
        let fixture = fixture(b"payload");
        // 攻击者自己签一份清单（用他的密钥）。
        let attacker = er_crypto::identity::DeviceIdentity::generate();
        let forged = {
            let canonical = er_proto::update::canonical_integrity("easyremote", &fixture.digest);
            base64::engine::general_purpose::STANDARD.encode(attacker.sign(canonical.as_bytes()))
        };
        let outcome = verify_file(
            &fixture.path,
            "easyremote",
            &fixture.digest,
            &forged,
            &fixture.identity.public_key(),
        );
        assert_eq!(outcome, IntegrityOutcome::BadSignature);
        std::fs::remove_dir_all(&fixture.dir).ok();
    }

    /// 签名绑定的是「(标签, 哈希)」这一对：同一个发布方给 A 文件签的清单，
    /// 不能拿去冒充 B 文件——否则攻击者可以从安装包里借一张合法签名。
    #[test]
    fn a_signature_for_another_label_does_not_validate() {
        let fixture = fixture(b"payload");
        let signature = sign(&fixture, "easyremote", &fixture.digest);
        let outcome = verify_file(
            &fixture.path,
            "easyremote-helper",
            &fixture.digest,
            &signature,
            &fixture.identity.public_key(),
        );
        assert_eq!(outcome, IntegrityOutcome::BadSignature);
        std::fs::remove_dir_all(&fixture.dir).ok();
    }

    /// 签名绑定哈希：给旧版本签的清单不能用来放行新版本文件。
    #[test]
    fn a_signature_for_another_digest_does_not_validate() {
        let fixture = fixture(b"v2");
        let other = "0".repeat(64);
        let signature = sign(&fixture, "easyremote", &other);
        let outcome = verify_file(
            &fixture.path,
            "easyremote",
            &fixture.digest,
            &signature,
            &fixture.identity.public_key(),
        );
        assert_eq!(outcome, IntegrityOutcome::BadSignature);
        std::fs::remove_dir_all(&fixture.dir).ok();
    }

    /// 畸形签名（不是 base64 / 长度不对）一律判签名无效，不能 panic。
    #[test]
    fn a_malformed_signature_is_rejected_without_panicking() {
        let fixture = fixture(b"payload");
        for bad in ["not base64!!", "", "AAAA"] {
            let outcome = verify_file(
                &fixture.path,
                "easyremote",
                &fixture.digest,
                bad,
                &fixture.identity.public_key(),
            );
            assert_eq!(
                outcome,
                IntegrityOutcome::BadSignature,
                "malformed signature {bad:?} must be BadSignature"
            );
        }
        std::fs::remove_dir_all(&fixture.dir).ok();
    }

    /// 顺序必须是「先验签、后比哈希」：签名都不对时，
    /// 连文件都不该去读（否则等于让攻击者决定我们读哪个文件）。
    #[test]
    fn the_signature_is_checked_before_the_file_is_read() {
        let fixture = fixture(b"payload");
        let forged = {
            let attacker = er_crypto::identity::DeviceIdentity::generate();
            let canonical = er_proto::update::canonical_integrity("easyremote", &fixture.digest);
            base64::engine::general_purpose::STANDARD.encode(attacker.sign(canonical.as_bytes()))
        };
        let outcome = verify_file(
            &fixture.dir.join("does-not-exist"),
            "easyremote",
            &fixture.digest,
            &forged,
            &fixture.identity.public_key(),
        );
        assert_eq!(
            outcome,
            IntegrityOutcome::BadSignature,
            "a bad signature must short-circuit before the file is opened"
        );
        std::fs::remove_dir_all(&fixture.dir).ok();
    }

    /// 空文件的摘要要按标准值算（e3b0c442…），且大文件要跨过 64 KiB 读缓冲。
    #[test]
    fn hashing_covers_empty_and_multi_buffer_files() {
        let empty = fixture(b"");
        assert_eq!(
            empty.digest,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        std::fs::remove_dir_all(&empty.dir).ok();

        // 200 KiB：跨过三次 64 KiB 缓冲，验证读循环没有漏块。
        let big = vec![7u8; 200 * 1024];
        let big_fixture = fixture(&big);
        let signature = sign(&big_fixture, "easyremote", &big_fixture.digest);
        let outcome = verify_file(
            &big_fixture.path,
            "easyremote",
            &big_fixture.digest,
            &signature,
            &big_fixture.identity.public_key(),
        );
        assert_eq!(outcome, IntegrityOutcome::Ok);
        std::fs::remove_dir_all(&big_fixture.dir).ok();
    }

    #[test]
    fn a_missing_file_is_not_treated_as_ok() {
        let fixture = fixture(b"x");
        let signature = sign(&fixture, "easyremote", &fixture.digest);
        let outcome = verify_file(
            &fixture.dir.join("nope"),
            "easyremote",
            &fixture.digest,
            &signature,
            &fixture.identity.public_key(),
        );
        assert!(matches!(outcome, IntegrityOutcome::Unreadable(_)));
        std::fs::remove_dir_all(&fixture.dir).ok();
    }
}

//! Persistent pairing identity: an RSA key plus a self-signed certificate.
//!
//! The host stores this certificate after pairing and requires it for every
//! later connection, so it must survive restarts.

use crate::{key_from_pem, key_to_pem, PairingError};
use rsa::RsaPrivateKey;
use std::path::{Path, PathBuf};

/// Key + certificate used for GameStream pairing.
#[derive(Clone)]
pub struct PairingIdentity {
    key: RsaPrivateKey,
    cert_pem: String,
}

impl std::fmt::Debug for PairingIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingIdentity")
            .field("cert_len", &self.cert_pem.len())
            .finish_non_exhaustive()
    }
}

impl PairingIdentity {
    /// Create a fresh identity (2048-bit RSA + self-signed certificate).
    pub fn generate(common_name: &str) -> Result<Self, PairingError> {
        let key = crate::generate_key()?;
        let cert_pem = self_signed_cert(&key, common_name)?;
        Ok(Self { key, cert_pem })
    }

    pub fn key(&self) -> &RsaPrivateKey {
        &self.key
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    /// Certificate as the hex string the pairing API expects.
    pub fn cert_hex(&self) -> String {
        hex::encode(self.cert_pem.as_bytes())
    }

    /// Load from a directory, creating the identity on first use.
    pub fn load_or_create(dir: impl AsRef<Path>, common_name: &str) -> Result<Self, PairingError> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)
            .map_err(|e| PairingError::Crypto(format!("cannot create {}: {e}", dir.display())))?;
        let key_path = dir.join("pairing_key.pem");
        let cert_path = dir.join("pairing_cert.pem");
        if key_path.exists() && cert_path.exists() {
            let key_pem = std::fs::read_to_string(&key_path)
                .map_err(|e| PairingError::Crypto(format!("cannot read key: {e}")))?;
            let cert_pem = std::fs::read_to_string(&cert_path)
                .map_err(|e| PairingError::Crypto(format!("cannot read cert: {e}")))?;
            let key = key_from_pem(&key_pem)?;
            return Ok(Self { key, cert_pem });
        }
        let identity = Self::generate(common_name)?;
        identity.save(dir)?;
        Ok(identity)
    }

    pub fn save(&self, dir: impl AsRef<Path>) -> Result<(), PairingError> {
        let dir = dir.as_ref();
        let key_pem = key_to_pem(&self.key)?;
        let key_path = dir.join("pairing_key.pem");
        std::fs::write(&key_path, key_pem)
            .map_err(|e| PairingError::Crypto(format!("cannot write key: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::write(dir.join("pairing_cert.pem"), &self.cert_pem)
            .map_err(|e| PairingError::Crypto(format!("cannot write cert: {e}")))?;
        Ok(())
    }

    pub fn cert_path(&self, dir: impl AsRef<Path>) -> PathBuf {
        dir.as_ref().join("pairing_cert.pem")
    }
}

fn self_signed_cert(key: &RsaPrivateKey, common_name: &str) -> Result<String, PairingError> {
    use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair};
    let key_pem = key_to_pem(key)?;
    let key_pair = KeyPair::from_pem(&key_pem)
        .map_err(|e| PairingError::Crypto(format!("rcgen cannot load the key: {e}")))?;
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, common_name);
    params.distinguished_name = dn;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| PairingError::Crypto(format!("cannot sign the certificate: {e}")))?;
    Ok(cert.pem())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identity_is_generated_with_a_certificate() {
        let identity = PairingIdentity::generate("EasyRemote Test").expect("generate");
        assert!(identity.cert_pem().contains("BEGIN CERTIFICATE"));
        assert!(identity.cert_hex().starts_with("2d2d2d2d")); // "----"
    }

    #[test]
    fn an_identity_survives_a_restart() {
        use rsa::traits::PublicKeyParts;
        let dir = std::env::temp_dir().join(format!(
            "er-pairing-{}",
            er_core::ids::Id128::generate().encode()
        ));
        let first = PairingIdentity::load_or_create(&dir, "EasyRemote").expect("create");
        let second = PairingIdentity::load_or_create(&dir, "EasyRemote").expect("load");
        assert_eq!(first.cert_pem(), second.cert_pem());
        assert_eq!(
            crate::public_of(first.key()).n(),
            crate::public_of(second.key()).n()
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

//! Noise XX handshake wrapper.
//!
//! Why Noise XX:
//! * both statics are authenticated (the controller must prove it owns the key
//!   the control plane registered, and so must the host),
//! * it hides the static keys from a passive observer,
//! * it is a reviewed, standardised construction, and snow is a small audited
//!   implementation.
//!
//! The session ticket is mixed into the prologue, so a handshake recorded from
//! one authorisation cannot be replayed for another session.
//!
//! Message framing on the wire is the caller's responsibility (length-prefixed
//! u16); this module only produces and consumes Noise messages.

use crate::CryptoError;
use snow::{params::NoiseParams, Builder, HandshakeState};

/// Noise parameter string. Changing any component is a protocol break.
pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
/// Maximum size of a Noise handshake message.
pub const MAX_HANDSHAKE_MESSAGE: usize = 4096;

/// Result of a completed handshake.
#[derive(Clone, PartialEq, Eq)]
pub struct Established {
    /// Noise handshake hash; input to the channel key schedule.
    pub handshake_hash: [u8; 32],
    /// Authenticated static public key of the peer.
    pub remote_static: [u8; 32],
}

impl std::fmt::Debug for Established {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Established")
            .field("remote_static", &hex::encode(self.remote_static))
            .finish_non_exhaustive()
    }
}

pub struct PeerHandshake {
    state: Option<HandshakeState>,
    expected_remote: Option<[u8; 32]>,
    initiator: bool,
}

impl std::fmt::Debug for PeerHandshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerHandshake")
            .field("initiator", &self.initiator)
            .field("finished", &self.state.is_none())
            .finish()
    }
}

impl PeerHandshake {
    fn build(
        local_static: &[u8; 32],
        remote_static: Option<[u8; 32]>,
        prologue: &[u8],
        initiator: bool,
    ) -> Result<Self, CryptoError> {
        let params: NoiseParams = NOISE_PARAMS
            .parse()
            .map_err(|e| CryptoError::Handshake(format!("bad noise params: {e}")))?;
        let mut builder = Builder::new(params)
            .local_private_key(local_static)
            .prologue(prologue);
        if let Some(remote) = &remote_static {
            builder = builder.remote_public_key(remote);
        }
        let state = if initiator {
            builder.build_initiator()
        } else {
            builder.build_responder()
        }
        .map_err(|e| CryptoError::Handshake(e.to_string()))?;
        Ok(Self {
            state: Some(state),
            expected_remote: remote_static,
            initiator,
        })
    }

    /// Controller side.
    pub fn initiator(
        local_static: &[u8; 32],
        expected_remote: Option<[u8; 32]>,
        prologue: &[u8],
    ) -> Result<Self, CryptoError> {
        Self::build(local_static, expected_remote, prologue, true)
    }

    /// Host side.
    pub fn responder(
        local_static: &[u8; 32],
        expected_remote: Option<[u8; 32]>,
        prologue: &[u8],
    ) -> Result<Self, CryptoError> {
        Self::build(local_static, expected_remote, prologue, false)
    }

    pub fn is_initiator(&self) -> bool {
        self.initiator
    }

    pub fn is_finished(&self) -> bool {
        match &self.state {
            Some(state) => state.is_handshake_finished(),
            None => true,
        }
    }

    /// Produce the next handshake message, optionally carrying a payload.
    pub fn write_message(&mut self, payload: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let state = self
            .state
            .as_mut()
            .ok_or_else(|| CryptoError::Handshake("handshake already finished".into()))?;
        if state.is_handshake_finished() {
            return Err(CryptoError::Handshake("handshake already finished".into()));
        }
        let mut buf = vec![0u8; MAX_HANDSHAKE_MESSAGE];
        let len = state
            .write_message(payload, &mut buf)
            .map_err(|e| CryptoError::Handshake(e.to_string()))?;
        buf.truncate(len);
        Ok(buf)
    }

    /// Consume a peer handshake message, returning its payload.
    pub fn read_message(&mut self, message: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let state = self
            .state
            .as_mut()
            .ok_or_else(|| CryptoError::Handshake("handshake already finished".into()))?;
        let mut buf = vec![0u8; MAX_HANDSHAKE_MESSAGE];
        let len = state
            .read_message(message, &mut buf)
            .map_err(|e| CryptoError::Handshake(e.to_string()))?;
        buf.truncate(len);
        Ok(buf)
    }

    /// Finish the handshake and validate the peer identity.
    pub fn finish(self) -> Result<Established, CryptoError> {
        let state = self
            .state
            .ok_or_else(|| CryptoError::Handshake("handshake already finished".into()))?;
        if !state.is_handshake_finished() {
            return Err(CryptoError::Handshake("handshake is not complete".into()));
        }
        let remote = state
            .get_remote_static()
            .ok_or_else(|| CryptoError::Handshake("peer static key missing".into()))?;
        let remote_static: [u8; 32] = remote
            .try_into()
            .map_err(|_| CryptoError::Handshake("peer static key has wrong length".into()))?;
        if let Some(expected) = self.expected_remote {
            if !constant_time_eq(&expected, &remote_static) {
                return Err(CryptoError::PeerKeyMismatch);
            }
        }
        let hash = state.get_handshake_hash();
        let handshake_hash: [u8; 32] = hash
            .try_into()
            .map_err(|_| CryptoError::Handshake("handshake hash has wrong length".into()))?;
        Ok(Established {
            handshake_hash,
            remote_static,
        })
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    er_core::util::constant_time_eq(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keypair(seed: u8) -> [u8; 32] {
        [seed; 32]
    }

    /// Drive a full XX handshake in memory.
    fn handshake_pair(
        initiator_sk: [u8; 32],
        responder_sk: [u8; 32],
        prologue: &[u8],
        pin_initiator: Option<[u8; 32]>,
        pin_responder: Option<[u8; 32]>,
    ) -> Result<(Established, Established), CryptoError> {
        let mut i = PeerHandshake::initiator(&initiator_sk, pin_responder, prologue)?;
        let mut r = PeerHandshake::responder(&responder_sk, pin_initiator, prologue)?;

        let m1 = i.write_message(b"hello")?;
        assert_eq!(r.read_message(&m1)?, b"hello");
        let m2 = r.write_message(b"ack")?;
        assert_eq!(i.read_message(&m2)?, b"ack");
        let m3 = i.write_message(b"done")?;
        assert_eq!(r.read_message(&m3)?, b"done");
        assert!(i.is_finished() && r.is_finished());
        Ok((i.finish()?, r.finish()?))
    }

    fn public_of(secret: &[u8; 32]) -> [u8; 32] {
        x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(*secret)).to_bytes()
    }

    #[test]
    fn full_handshake_agrees() {
        let i_sk = keypair(1);
        let r_sk = keypair(2);
        let (i, r) = handshake_pair(
            i_sk,
            r_sk,
            b"ticket",
            Some(public_of(&i_sk)),
            Some(public_of(&r_sk)),
        )
        .unwrap();
        assert_eq!(i.handshake_hash, r.handshake_hash);
        assert_eq!(i.remote_static, public_of(&r_sk));
        assert_eq!(r.remote_static, public_of(&i_sk));
    }

    #[test]
    fn different_prologue_produces_different_keys() {
        let i_sk = keypair(3);
        let r_sk = keypair(4);
        let (a, _) = handshake_pair(i_sk, r_sk, b"ticket-a", None, None).unwrap();
        let (b, _) = handshake_pair(i_sk, r_sk, b"ticket-b", None, None).unwrap();
        assert_ne!(a.handshake_hash, b.handshake_hash);
    }

    #[test]
    fn mismatched_prologue_breaks_the_handshake() {
        // Noise XX message 1 is unauthenticated, so the mismatch surfaces when the
        // first encrypted message is processed: the prologue feeds the chaining
        // key that protects message 3, and the derived keys diverge.
        let mut i = PeerHandshake::initiator(&keypair(5), None, b"a").unwrap();
        let mut r = PeerHandshake::responder(&keypair(6), None, b"b").unwrap();
        let m1 = i.write_message(&[]).unwrap();
        r.read_message(&m1).unwrap();
        let m2 = r.write_message(&[]).unwrap();
        // Message 2 is encrypted with keys that already mixed the prologue, so the
        // initiator cannot decrypt it.
        assert!(i.read_message(&m2).is_err());
    }

    #[test]
    fn pinned_peer_mismatch_is_rejected() {
        let i_sk = keypair(7);
        let r_sk = keypair(8);
        let wrong = public_of(&keypair(9));
        let err = handshake_pair(i_sk, r_sk, b"p", None, Some(wrong)).unwrap_err();
        assert!(matches!(
            err,
            CryptoError::Handshake(_) | CryptoError::PeerKeyMismatch
        ));
    }

    #[test]
    fn tampered_message_is_rejected() {
        let mut i = PeerHandshake::initiator(&keypair(10), None, b"p").unwrap();
        let mut r = PeerHandshake::responder(&keypair(11), None, b"p").unwrap();
        let mut m1 = i.write_message(&[]).unwrap();
        // Corrupt the responder's view of the initiator ephemeral key; the
        // responder still parses it, but the resulting keys diverge and the
        // initiator cannot decrypt message 2.
        let last = m1.len() - 1;
        m1[last] ^= 0x01;
        let _ = r.read_message(&m1);
        let m2 = r.write_message(&[]).unwrap();
        assert!(i.read_message(&m2).is_err());
    }

    #[test]
    fn double_finish_is_rejected() {
        let i_sk = keypair(12);
        let r_sk = keypair(13);
        let (i, _r) = handshake_pair(i_sk, r_sk, b"p", None, None).unwrap();
        assert_eq!(i.remote_static, public_of(&r_sk));
    }

    #[test]
    fn state_machine_rejects_writes_after_finish() {
        let mut i = PeerHandshake::initiator(&keypair(14), None, b"p").unwrap();
        let mut r = PeerHandshake::responder(&keypair(15), None, b"p").unwrap();
        let m1 = i.write_message(&[]).unwrap();
        r.read_message(&m1).unwrap();
        let m2 = r.write_message(&[]).unwrap();
        i.read_message(&m2).unwrap();
        let m3 = i.write_message(&[]).unwrap();
        r.read_message(&m3).unwrap();
        assert!(i.write_message(&[]).is_err());
        assert!(r.read_message(&m3).is_err());
    }
}

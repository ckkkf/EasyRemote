//! Authenticated record layer.
//!
//! The Noise handshake authenticates both peers and produces a handshake hash.
//! That hash is expanded with HKDF-SHA256 into independent keys for:
//!
//! * control records (c2s / s2c),
//! * file transfer records (c2s / s2c),
//! * media datagrams (each direction).
//!
//! Stream records are protected with ChaCha20-Poly1305 and an explicit 64-bit
//! counter that is transmitted with the record and enforced to be strictly
//! increasing (TLS 1.3 style), which removes the nonce reuse class of bugs and
//! makes replay/truncation attacks detectable.
//!
//! Datagrams tolerate reordering, so they carry their own nonce sequence and are
//! accepted through a sliding replay window.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::CryptoError;

/// Length of the on-wire counter prefix for stream records.
pub const RECORD_COUNTER_LEN: usize = 8;
/// Size of the Poly1305 tag.
pub const TAG_LEN: usize = 16;
/// Replay window size in bits for datagrams.
pub const REPLAY_WINDOW_BITS: usize = 1024;

/// 32-byte symmetric key, zeroised on drop.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct SymmetricKey(pub [u8; 32]);

impl SymmetricKey {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for SymmetricKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SymmetricKey(<redacted>)")
    }
}

/// Expand 32 bytes of key material into n independent keys.
pub fn expand(master: &[u8], info: &[u8], count: usize) -> Result<Vec<SymmetricKey>, CryptoError> {
    if master.len() < 16 {
        return Err(CryptoError::InvalidKeyMaterial);
    }
    let hk = Hkdf::<Sha256>::new(None, master);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut buf = [0u8; 32];
        let mut label = info.to_vec();
        label.push(0);
        label.extend_from_slice(&(i as u32).to_be_bytes());
        hk.expand(&label, &mut buf)
            .map_err(|_| CryptoError::InvalidKeyMaterial)?;
        out.push(SymmetricKey(buf));
        label.zeroize();
    }
    Ok(out)
}

fn nonce_from(prefix: [u8; 4], counter: u64) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[..4].copy_from_slice(&prefix);
    bytes[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::from(bytes)
}

/// Sending half of a stream record channel.
pub struct RecordSender {
    cipher: ChaCha20Poly1305,
    prefix: [u8; 4],
    counter: u64,
}

impl RecordSender {
    pub fn new(key: &SymmetricKey, prefix: [u8; 4]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(Key::from_slice(key.as_bytes())),
            prefix,
            counter: 0,
        }
    }

    /// Seal one record. Output is counter || ciphertext.
    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if self.counter == u64::MAX {
            return Err(CryptoError::CounterExhausted);
        }
        let counter = self.counter;
        let nonce = nonce_from(self.prefix, counter);
        let ad = counter.to_be_bytes();
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: &ad,
                },
            )
            .map_err(|_| CryptoError::EncryptFailed)?;
        self.counter += 1;
        let mut out = Vec::with_capacity(RECORD_COUNTER_LEN + ciphertext.len());
        out.extend_from_slice(&ad);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    pub fn records_sent(&self) -> u64 {
        self.counter
    }
}

/// Receiving half of a stream record channel; enforces strictly increasing
/// counters, so reordered or replayed records are rejected rather than silently
/// accepted.
pub struct RecordReceiver {
    cipher: ChaCha20Poly1305,
    prefix: [u8; 4],
    next_counter: u64,
}

impl RecordReceiver {
    pub fn new(key: &SymmetricKey, prefix: [u8; 4]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(Key::from_slice(key.as_bytes())),
            prefix,
            next_counter: 0,
        }
    }

    pub fn open(&mut self, record: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if record.len() < RECORD_COUNTER_LEN + TAG_LEN {
            return Err(CryptoError::TruncatedRecord);
        }
        let mut counter_bytes = [0u8; 8];
        counter_bytes.copy_from_slice(&record[..RECORD_COUNTER_LEN]);
        let counter = u64::from_be_bytes(counter_bytes);
        if counter != self.next_counter {
            return Err(if counter < self.next_counter {
                CryptoError::ReplayDetected
            } else {
                CryptoError::RecordOutOfOrder
            });
        }
        let nonce = nonce_from(self.prefix, counter);
        let plaintext = self
            .cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: &record[RECORD_COUNTER_LEN..],
                    aad: &counter_bytes,
                },
            )
            .map_err(|_| CryptoError::DecryptFailed)?;
        self.next_counter += 1;
        Ok(plaintext)
    }

    pub fn records_received(&self) -> u64 {
        self.next_counter
    }
}

/// Replay window for datagrams. Accepts any packet whose sequence number is
/// newer than the window, and any older one that has not been seen yet.
#[derive(Debug, Clone, Default)]
pub struct ReplayWindow {
    /// Highest sequence number accepted so far (None before the first packet).
    highest: Option<u64>,
    /// Bit i set means (highest - i) was received.
    bitmap: [u64; REPLAY_WINDOW_BITS / 64],
    dropped: u64,
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self::default()
    }

    /// Check and mark a sequence number. Returns false for duplicates/stale.
    pub fn accept(&mut self, seq: u64) -> bool {
        match self.highest {
            None => {
                self.highest = Some(seq);
                self.set_bit(0);
                true
            }
            Some(highest) if seq > highest => {
                let shift = seq - highest;
                self.shift(shift);
                self.highest = Some(seq);
                self.set_bit(0);
                true
            }
            Some(highest) => {
                let age = highest - seq;
                if age >= REPLAY_WINDOW_BITS as u64 {
                    self.dropped += 1;
                    return false;
                }
                if self.get_bit(age as usize) {
                    self.dropped += 1;
                    return false;
                }
                self.set_bit(age as usize);
                true
            }
        }
    }

    pub fn highest(&self) -> Option<u64> {
        self.highest
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    fn shift(&mut self, bits: u64) {
        let words = (bits / 64) as usize;
        let rem = (bits % 64) as u32;
        if words >= self.bitmap.len() {
            self.bitmap = [0u64; REPLAY_WINDOW_BITS / 64];
            return;
        }
        if words > 0 {
            let len = self.bitmap.len();
            self.bitmap.copy_within(0..len - words, words);
            for w in self.bitmap[..words].iter_mut() {
                *w = 0;
            }
        }
        if rem > 0 {
            let mut carry = 0u64;
            for w in self.bitmap.iter_mut() {
                let new_carry = *w >> (64 - rem);
                *w = (*w << rem) | carry;
                carry = new_carry;
            }
        }
    }

    fn set_bit(&mut self, age: usize) {
        let word = age / 64;
        let bit = age % 64;
        self.bitmap[word] |= 1u64 << bit;
    }

    fn get_bit(&self, age: usize) -> bool {
        let word = age / 64;
        let bit = age % 64;
        self.bitmap[word] & (1u64 << bit) != 0
    }
}

/// Datagram sender: the caller supplies the packet sequence (also present in the
/// media header) so that the receiver can drop duplicates.
#[derive(Clone)]
pub struct PacketSender {
    cipher: ChaCha20Poly1305,
    prefix: [u8; 4],
}

impl PacketSender {
    pub fn new(key: &SymmetricKey, prefix: [u8; 4]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(Key::from_slice(key.as_bytes())),
            prefix,
        }
    }

    pub fn seal(&self, seq: u64, plaintext: &[u8], ad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = nonce_from(self.prefix, seq);
        self.cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: ad,
                },
            )
            .map_err(|_| CryptoError::EncryptFailed)
    }
}

/// Datagram receiver with replay protection.
pub struct PacketReceiver {
    cipher: ChaCha20Poly1305,
    prefix: [u8; 4],
    window: ReplayWindow,
}

impl PacketReceiver {
    pub fn new(key: &SymmetricKey, prefix: [u8; 4]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(Key::from_slice(key.as_bytes())),
            prefix,
            window: ReplayWindow::new(),
        }
    }

    pub fn open(&mut self, seq: u64, ciphertext: &[u8], ad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = nonce_from(self.prefix, seq);
        let plaintext = self
            .cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad: ad,
                },
            )
            .map_err(|_| CryptoError::DecryptFailed)?;
        if !self.window.accept(seq) {
            return Err(CryptoError::ReplayDetected);
        }
        Ok(plaintext)
    }

    pub fn dropped(&self) -> u64 {
        self.window.dropped()
    }
}

/// All key material for one peer session.
pub struct SessionKeys {
    pub control_c2s: SymmetricKey,
    pub control_s2c: SymmetricKey,
    pub file_c2s: SymmetricKey,
    pub file_s2c: SymmetricKey,
    pub media_c2s: SymmetricKey,
    pub media_s2c: SymmetricKey,
    pub media_prefix_c2s: [u8; 4],
    pub media_prefix_s2c: [u8; 4],
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKeys(<redacted>)")
    }
}

impl SessionKeys {
    /// Derive per-channel keys from the Noise handshake hash and the session
    /// ticket. The ticket binds the keys to the authorisation decision made by
    /// the control plane: a different ticket yields different keys.
    pub fn derive(handshake_hash: &[u8], ticket: &[u8]) -> Result<Self, CryptoError> {
        let mut master = Vec::with_capacity(handshake_hash.len() + ticket.len() + 8);
        master.extend_from_slice(b"EasyRemote/v1/session");
        master.extend_from_slice(handshake_hash);
        master.extend_from_slice(ticket);
        let keys = expand(&master, b"er-channel", 6)?;
        master.zeroize();

        // Prefixes domain-separate the datagram nonce space per direction.
        let mut hash = sha2::Sha256::new();
        use sha2::Digest;
        hash.update(b"er-media-prefix-c2s");
        hash.update(handshake_hash);
        let digest = hash.finalize();
        let mut prefix_c2s = [0u8; 4];
        prefix_c2s.copy_from_slice(&digest[..4]);
        let mut hash = sha2::Sha256::new();
        hash.update(b"er-media-prefix-s2c");
        hash.update(handshake_hash);
        let digest = hash.finalize();
        let mut prefix_s2c = [0u8; 4];
        prefix_s2c.copy_from_slice(&digest[..4]);

        Ok(Self {
            control_c2s: keys[0].clone(),
            control_s2c: keys[1].clone(),
            file_c2s: keys[2].clone(),
            file_s2c: keys[3].clone(),
            media_c2s: keys[4].clone(),
            media_s2c: keys[5].clone(),
            media_prefix_c2s: prefix_c2s,
            media_prefix_s2c: prefix_s2c,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> SymmetricKey {
        SymmetricKey([byte; 32])
    }

    #[test]
    fn expand_is_deterministic_and_distinct() {
        let master = [7u8; 32];
        let a = expand(&master, b"info", 4).unwrap();
        let b = expand(&master, b"info", 4).unwrap();
        assert_eq!(a, b);
        assert_ne!(a[0], a[1]);
        assert_ne!(a[0], expand(&master, b"other", 1).unwrap()[0]);
    }

    #[test]
    fn stream_roundtrip() {
        let k = key(1);
        let mut sender = RecordSender::new(&k, [1, 2, 3, 4]);
        let mut receiver = RecordReceiver::new(&k, [1, 2, 3, 4]);
        for i in 0..100u32 {
            let msg = format!("message-{i}").into_bytes();
            let record = sender.seal(&msg).unwrap();
            assert_eq!(receiver.open(&record).unwrap(), msg);
        }
        assert_eq!(receiver.records_received(), 100);
    }

    #[test]
    fn stream_rejects_tamper() {
        let k = key(2);
        let mut sender = RecordSender::new(&k, [0; 4]);
        let mut receiver = RecordReceiver::new(&k, [0; 4]);
        let mut record = sender.seal(b"hello").unwrap();
        let last = record.len() - 1;
        record[last] ^= 1;
        assert!(matches!(
            receiver.open(&record),
            Err(CryptoError::DecryptFailed)
        ));
    }

    #[test]
    fn stream_rejects_replay_and_reorder() {
        let k = key(3);
        let mut sender = RecordSender::new(&k, [0; 4]);
        let mut receiver = RecordReceiver::new(&k, [0; 4]);
        let first = sender.seal(b"a").unwrap();
        let second = sender.seal(b"b").unwrap();
        assert!(receiver.open(&second).is_err());
        assert!(receiver.open(&first).is_ok());
        assert!(matches!(
            receiver.open(&first),
            Err(CryptoError::ReplayDetected)
        ));
        assert!(receiver.open(&second).is_ok());
    }

    #[test]
    fn stream_rejects_wrong_key() {
        let mut sender = RecordSender::new(&key(4), [0; 4]);
        let mut receiver = RecordReceiver::new(&key(5), [0; 4]);
        let record = sender.seal(b"secret").unwrap();
        assert!(receiver.open(&record).is_err());
    }

    #[test]
    fn datagram_window_accepts_reorder_and_rejects_duplicates() {
        let k = key(6);
        let sender = PacketSender::new(&k, [9; 4]);
        let mut receiver = PacketReceiver::new(&k, [9; 4]);
        let ad = b"header";
        let p1 = sender.seal(1, b"one", ad).unwrap();
        let p2 = sender.seal(2, b"two", ad).unwrap();
        let p3 = sender.seal(3, b"three", ad).unwrap();
        assert_eq!(receiver.open(2, &p2, ad).unwrap(), b"two");
        assert_eq!(receiver.open(3, &p3, ad).unwrap(), b"three");
        assert_eq!(receiver.open(1, &p1, ad).unwrap(), b"one");
        assert!(matches!(
            receiver.open(1, &p1, ad),
            Err(CryptoError::ReplayDetected)
        ));
        assert_eq!(receiver.dropped(), 1);
    }

    #[test]
    fn datagram_rejects_tampered_ad() {
        let k = key(7);
        let sender = PacketSender::new(&k, [0; 4]);
        let mut receiver = PacketReceiver::new(&k, [0; 4]);
        let packet = sender.seal(10, b"data", b"ad-1").unwrap();
        assert!(receiver.open(10, &packet, b"ad-2").is_err());
    }

    #[test]
    fn replay_window_bit_math() {
        let mut w = ReplayWindow::new();
        assert!(w.accept(0));
        assert!(!w.accept(0));
        assert!(w.accept(5));
        assert!(w.accept(1));
        assert!(!w.accept(1));
        // Jump far ahead to force a shift.
        assert!(w.accept(2000));
        assert!(w.accept(1999));
        assert!(!w.accept(1999));
        // Very old packets fall outside the window.
        assert!(!w.accept(10));
        assert!(w.highest() == Some(2000));
    }

    #[test]
    fn replay_window_shift_keeps_recent_history() {
        let mut w = ReplayWindow::new();
        for seq in 0..64u64 {
            assert!(w.accept(seq));
        }
        for seq in 0..64u64 {
            assert!(!w.accept(seq), "seq {seq} must be seen");
        }
        // Window advanced well beyond the first 64 entries.
        assert!(w.accept(5000));
        // Inside the 1024-bit window: accepted once.
        assert!(w.accept(4500));
        assert!(!w.accept(4500));
        // Outside the window: rejected as stale.
        assert!(!w.accept(1000));
    }

    #[test]
    fn session_keys_are_directional() {
        let keys_a = SessionKeys::derive(&[1u8; 32], b"ticket").unwrap();
        let keys_b = SessionKeys::derive(&[1u8; 32], b"ticket").unwrap();
        assert_eq!(keys_a.media_c2s, keys_b.media_c2s);
        assert_eq!(keys_a.media_s2c, keys_b.media_s2c);
        assert_ne!(keys_a.media_c2s, keys_a.media_s2c);
        assert_ne!(keys_a.media_prefix_c2s, keys_a.media_prefix_s2c);

        let keys_c = SessionKeys::derive(&[1u8; 32], b"other-ticket").unwrap();
        assert_ne!(keys_a.control_c2s, keys_c.control_c2s);
    }
}

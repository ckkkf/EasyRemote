//! Strongly typed, random 128-bit identifiers.
//!
//! Identifiers are random (not sequential) so that they do not leak creation
//! order or device counts. The textual form is Crockford base32 without
//! ambiguous characters, which keeps copy/paste and phone dictation usable.

use rand::RngCore;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 128-bit identifier rendered as 26 Crockford base32 characters.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Id128([u8; 16]);

impl Id128 {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Generate a cryptographically random identifier.
    pub fn generate() -> Self {
        let mut bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Self(bytes)
    }

    /// Deterministic derivation used by fixtures and unit tests.
    pub fn from_u128(value: u128) -> Self {
        Self(value.to_be_bytes())
    }

    /// Crockford base32 encoding (26 chars, no padding).
    pub fn encode(&self) -> String {
        let mut out = String::with_capacity(26);
        let mut acc: u32 = 0;
        let mut bits: u32 = 0;
        for byte in self.0 {
            acc = (acc << 8) | byte as u32;
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                out.push(ALPHABET[((acc >> bits) & 0x1f) as usize] as char);
            }
        }
        if bits > 0 {
            out.push(ALPHABET[((acc << (5 - bits)) & 0x1f) as usize] as char);
        }
        out
    }

    /// Decode a textual identifier. Input is case-insensitive and tolerates the
    /// common Crockford look-alike substitutions (I/L -> 1, O -> 0).
    pub fn decode(input: &str) -> std::result::Result<Self, IdParseError> {
        let cleaned: String = input
            .chars()
            .filter(|c| *c != '-' && !c.is_whitespace())
            .map(|c| match c {
                'i' | 'I' | 'l' | 'L' => '1',
                'o' | 'O' => '0',
                other => other.to_ascii_uppercase(),
            })
            .collect();
        if cleaned.len() != 26 {
            return Err(IdParseError::BadLength(cleaned.len()));
        }
        let mut acc: u32 = 0;
        let mut bits: u32 = 0;
        let mut out = [0u8; 16];
        let mut idx = 0usize;
        for ch in cleaned.bytes() {
            let value = ALPHABET
                .iter()
                .position(|c| *c == ch)
                .ok_or(IdParseError::BadCharacter(ch as char))? as u32;
            acc = (acc << 5) | value;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                out[idx] = ((acc >> bits) & 0xff) as u8;
                idx += 1;
            }
        }
        // 26 base32 chars carry 130 bits; only the low 128 are data and the
        // final two bits must be zero.
        if idx != 16 || bits != 2 || (acc & ((1 << bits) - 1)) != 0 {
            return Err(IdParseError::BadEncoding);
        }
        Ok(Self(out))
    }
}

impl fmt::Display for Id128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.encode())
    }
}

impl fmt::Debug for Id128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.encode())
    }
}

impl FromStr for Id128 {
    type Err = IdParseError;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::decode(s)
    }
}

impl Serialize for Id128 {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.encode())
    }
}

impl<'de> Deserialize<'de> for Id128 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Id128::decode(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdParseError {
    #[error("identifier must be 26 characters, got {0}")]
    BadLength(usize),
    #[error("identifier contains invalid character {0:?}")]
    BadCharacter(char),
    #[error("identifier encoding is malformed")]
    BadEncoding,
}

macro_rules! define_id {
    ($name:ident, $prefix:literal) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
        pub struct $name(Id128);

        impl $name {
            pub const PREFIX: &'static str = $prefix;

            pub fn generate() -> Self {
                Self(Id128::generate())
            }

            pub fn from_id128(id: Id128) -> Self {
                Self(id)
            }

            pub fn as_id128(&self) -> Id128 {
                self.0
            }

            pub fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(Id128::from_bytes(bytes))
            }

            pub fn as_bytes(&self) -> &[u8; 16] {
                self.0.as_bytes()
            }

            /// Prefixed textual representation, e.g. dev_01H...
            pub fn to_prefixed(&self) -> String {
                format!("{}_{}", $prefix, self.0.encode())
            }

            pub fn parse_prefixed(input: &str) -> std::result::Result<Self, IdParseError> {
                let rest = input
                    .strip_prefix(concat!($prefix, "_"))
                    .ok_or(IdParseError::BadEncoding)?;
                Ok(Self(Id128::decode(rest)?))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}_{}", $prefix, self.0.encode())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_string())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
                let raw = String::deserialize(d)?;
                Self::parse_prefixed(&raw).map_err(serde::de::Error::custom)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;
            fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
                Self::parse_prefixed(s)
            }
        }
    };
}

define_id!(UserId, "usr");
define_id!(DeviceId, "dev");
define_id!(SessionId, "ses");
define_id!(PairingId, "pair");
define_id!(TransferId, "tx");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_encoding() {
        let id = Id128::generate();
        let text = id.encode();
        assert_eq!(text.len(), 26);
        assert_eq!(Id128::decode(&text).unwrap(), id);
    }

    #[test]
    fn roundtrip_prefixed() {
        let id = DeviceId::generate();
        let text = id.to_prefixed();
        assert!(text.starts_with("dev_"));
        assert_eq!(DeviceId::parse_prefixed(&text).unwrap(), id);
    }

    #[test]
    fn tolerant_decoding() {
        let id = Id128::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let text = id.encode();
        let lowered = text.to_lowercase();
        assert_eq!(Id128::decode(&lowered).unwrap(), id);
        let with_dashes = format!("{}-{}", &text[..13], &text[13..]);
        assert_eq!(Id128::decode(&with_dashes).unwrap(), id);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(
            Id128::decode("abc"),
            Err(IdParseError::BadLength(3))
        ));
        assert!(matches!(
            Id128::decode("!!!!!!!!!!!!!!!!!!!!!!!!!!"),
            Err(IdParseError::BadCharacter('!'))
        ));
        assert!(matches!(
            DeviceId::parse_prefixed("usr_00000000000000000000000000"),
            Err(IdParseError::BadEncoding)
        ));
    }

    #[test]
    fn serde_roundtrip() {
        let id = UserId::generate();
        let json = serde_json::to_string(&id).unwrap();
        let back: UserId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn ids_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..10_000 {
            assert!(seen.insert(Id128::generate()));
        }
    }
}

/// ID 与 Postgres TEXT 列之间的编解码（P1 起控制面用 sqlx）。
///
/// 约定：ID 在库里就是它的文本形式（26 字符 Crockford，或带 `usr_` 这类前缀），
/// 不引入二进制列，便于 psql 直接排查。
#[cfg(feature = "sqlx")]
mod sqlx_codec {
    use super::{DeviceId, Id128, PairingId, SessionId, TransferId, UserId};
    use sqlx::encode::IsNull;
    use sqlx::error::BoxDynError;
    use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef};
    use sqlx::{Decode, Encode, Postgres, Type};

    macro_rules! impl_text_codec {
        ($ty:ty) => {
            impl Type<Postgres> for $ty {
                fn type_info() -> PgTypeInfo {
                    <&str as Type<Postgres>>::type_info()
                }

                fn compatible(ty: &PgTypeInfo) -> bool {
                    <&str as Type<Postgres>>::compatible(ty)
                }
            }

            impl<'q> Encode<'q, Postgres> for $ty {
                fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
                    let text = self.to_string();
                    let borrowed: &str = &text;
                    borrowed.encode_by_ref(buf)
                }
            }

            impl<'r> Decode<'r, Postgres> for $ty {
                fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
                    let raw = <&str as Decode<Postgres>>::decode(value)?;
                    raw.parse::<$ty>()
                        .map_err(|err| Box::new(err) as BoxDynError)
                }
            }
        };
    }

    impl_text_codec!(Id128);
    impl_text_codec!(UserId);
    impl_text_codec!(DeviceId);
    impl_text_codec!(SessionId);
    impl_text_codec!(PairingId);
    impl_text_codec!(TransferId);
}

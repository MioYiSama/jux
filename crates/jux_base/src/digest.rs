//! Strongly typed cryptographic digests (BLAKE3 and SHA-256).

use std::fmt;
use std::str::FromStr;

use sha2::Digest as _;
use thiserror::Error;

/// Length of a 256-bit digest in raw bytes.
const DIGEST_BYTE_LEN: usize = 32;
/// Length of a 256-bit digest encoded as lowercase hexadecimal ASCII.
const DIGEST_HEX_LEN: usize = DIGEST_BYTE_LEN * 2;

/// Error returned when parsing a hex-encoded 256-bit digest fails.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseDigestError {
    /// The input hex string did not have exactly 64 characters.
    #[error("invalid digest length: expected {DIGEST_HEX_LEN} hex chars, got {actual}")]
    InvalidLength {
        /// Actual length of the input string in bytes.
        actual: usize,
    },
    /// The input contained a non-hexadecimal byte.
    #[error("invalid hex character at byte offset {offset}")]
    InvalidHex {
        /// Byte offset of the invalid character.
        offset: usize,
    },
}

/// A 256-bit BLAKE3 content digest used for `ActionKey`, `PublicAbiFingerprint`,
/// and internal CAS identifiers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct Digest([u8; DIGEST_BYTE_LEN]);

impl Digest {
    /// Computes the BLAKE3 digest of `bytes`.
    #[inline]
    pub fn hash(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// Creates a `Digest` from raw 32 bytes.
    #[inline]
    pub const fn from_bytes(bytes: [u8; DIGEST_BYTE_LEN]) -> Self {
        Self(bytes)
    }

    /// Returns the raw 32-byte digest.
    #[inline]
    pub const fn as_bytes(&self) -> &[u8; DIGEST_BYTE_LEN] {
        &self.0
    }

    /// Encodes the digest as a 64-character lowercase hexadecimal string.
    pub fn to_hex(&self) -> String {
        encode_hex(&self.0)
    }
}

impl From<[u8; DIGEST_BYTE_LEN]> for Digest {
    #[inline]
    fn from(bytes: [u8; DIGEST_BYTE_LEN]) -> Self {
        Self(bytes)
    }
}

impl FromStr for Digest {
    type Err = ParseDigestError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        decode_hex(s).map(Self)
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(&self.0, f)
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({self})")
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Digest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            serializer.serialize_str(&self.to_hex())
        } else {
            serializer.serialize_bytes(&self.0)
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Digest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            s.parse().map_err(serde::de::Error::custom)
        } else {
            let bytes = <[u8; DIGEST_BYTE_LEN]>::deserialize(deserializer)?;
            Ok(Self(bytes))
        }
    }
}

/// Incremental BLAKE3 hasher with explicit length-prefixed framing helpers.
///
/// Using length-prefixed helpers (`update_bytes`, `update_str`) prevents
/// concatenation ambiguity when hashing structured keys like `ActionKey`.
#[derive(Debug, Clone)]
pub struct DigestHasher {
    inner: blake3::Hasher,
}

impl DigestHasher {
    /// Creates a new default `DigestHasher`.
    #[inline]
    pub fn new() -> Self {
        Self {
            inner: blake3::Hasher::new(),
        }
    }

    /// Creates a domain-separated `DigestHasher` using BLAKE3 key derivation context.
    #[inline]
    pub fn new_domain(domain: &str) -> Self {
        let mut hasher = Self::new();
        hasher.update_str(domain);
        hasher
    }

    /// Appends raw unframed bytes to the hash state.
    #[inline]
    pub fn update_raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.inner.update(bytes);
        self
    }

    /// Appends a single `u8` tag to the hash state.
    #[inline]
    pub fn update_u8(&mut self, value: u8) -> &mut Self {
        self.inner.update(&[value]);
        self
    }

    /// Appends a little-endian `u16` to the hash state.
    #[inline]
    pub fn update_u16(&mut self, value: u16) -> &mut Self {
        self.inner.update(&value.to_le_bytes());
        self
    }

    /// Appends a little-endian `u32` to the hash state.
    #[inline]
    pub fn update_u32(&mut self, value: u32) -> &mut Self {
        self.inner.update(&value.to_le_bytes());
        self
    }

    /// Appends a little-endian `u64` to the hash state.
    #[inline]
    pub fn update_u64(&mut self, value: u64) -> &mut Self {
        self.inner.update(&value.to_le_bytes());
        self
    }

    /// Appends a length-prefixed byte slice to prevent boundary collisions.
    #[inline]
    pub fn update_bytes(&mut self, bytes: &[u8]) -> &mut Self {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        self.update_u64(len);
        self.inner.update(bytes);
        self
    }

    /// Appends a length-prefixed UTF-8 string to prevent boundary collisions.
    #[inline]
    pub fn update_str(&mut self, text: &str) -> &mut Self {
        self.update_bytes(text.as_bytes())
    }

    /// Appends another [`Digest`] to the hash state.
    #[inline]
    pub fn update_digest(&mut self, digest: Digest) -> &mut Self {
        self.inner.update(digest.as_bytes());
        self
    }

    /// Finalizes the hasher and returns the resulting [`Digest`].
    #[inline]
    pub fn finalize(&self) -> Digest {
        Digest(*self.inner.finalize().as_bytes())
    }
}

impl Default for DigestHasher {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// A 256-bit SHA-256 digest used for external artifact verification (Maven
/// artifacts, `jux.lock` checksums, and JDK distribution downloads).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct Sha256Digest([u8; DIGEST_BYTE_LEN]);

impl Sha256Digest {
    /// Computes the SHA-256 digest of `bytes`.
    pub fn hash(bytes: &[u8]) -> Self {
        let mut hasher = sha2::Sha256::new();
        hasher.update(bytes);
        Self(hasher.finalize().into())
    }

    /// Creates a `Sha256Digest` from raw 32 bytes.
    #[inline]
    pub const fn from_bytes(bytes: [u8; DIGEST_BYTE_LEN]) -> Self {
        Self(bytes)
    }

    /// Returns the raw 32-byte digest.
    #[inline]
    pub const fn as_bytes(&self) -> &[u8; DIGEST_BYTE_LEN] {
        &self.0
    }

    /// Encodes the digest as a 64-character lowercase hexadecimal string.
    pub fn to_hex(&self) -> String {
        encode_hex(&self.0)
    }
}

impl From<[u8; DIGEST_BYTE_LEN]> for Sha256Digest {
    #[inline]
    fn from(bytes: [u8; DIGEST_BYTE_LEN]) -> Self {
        Self(bytes)
    }
}

impl FromStr for Sha256Digest {
    type Err = ParseDigestError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        decode_hex(s).map(Self)
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(&self.0, f)
    }
}

impl fmt::Debug for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Digest({self})")
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Sha256Digest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            serializer.serialize_str(&self.to_hex())
        } else {
            serializer.serialize_bytes(&self.0)
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Sha256Digest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            s.parse().map_err(serde::de::Error::custom)
        } else {
            let bytes = <[u8; DIGEST_BYTE_LEN]>::deserialize(deserializer)?;
            Ok(Self(bytes))
        }
    }
}

/// Incremental SHA-256 hasher for streaming artifact verification.
#[derive(Debug, Clone, Default)]
pub struct Sha256Hasher {
    inner: sha2::Sha256,
}

impl Sha256Hasher {
    /// Creates a new `Sha256Hasher`.
    #[inline]
    pub fn new() -> Self {
        Self {
            inner: sha2::Sha256::new(),
        }
    }

    /// Feeds bytes into the SHA-256 hasher.
    #[inline]
    pub fn update(&mut self, bytes: &[u8]) -> &mut Self {
        self.inner.update(bytes);
        self
    }

    /// Finalizes the hasher and returns the resulting [`Sha256Digest`].
    #[inline]
    pub fn finalize(self) -> Sha256Digest {
        Sha256Digest(self.inner.finalize().into())
    }
}

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

fn encode_hex(bytes: &[u8; DIGEST_BYTE_LEN]) -> String {
    let mut out = String::with_capacity(DIGEST_HEX_LEN);
    for &byte in bytes {
        out.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        out.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
    }
    out
}

fn write_hex(bytes: &[u8; DIGEST_BYTE_LEN], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let mut buf = [0u8; DIGEST_HEX_LEN];
    for (idx, &byte) in bytes.iter().enumerate() {
        buf[idx * 2] = HEX_DIGITS[usize::from(byte >> 4)];
        buf[idx * 2 + 1] = HEX_DIGITS[usize::from(byte & 0x0f)];
    }
    let hex = std::str::from_utf8(&buf).expect("HEX_DIGITS contains only valid ASCII");
    f.write_str(hex)
}

fn decode_hex(input: &str) -> Result<[u8; DIGEST_BYTE_LEN], ParseDigestError> {
    let bytes = input.as_bytes();
    if bytes.len() != DIGEST_HEX_LEN {
        return Err(ParseDigestError::InvalidLength {
            actual: bytes.len(),
        });
    }
    let mut out = [0u8; DIGEST_BYTE_LEN];
    for (idx, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = decode_nibble(chunk[0]).ok_or(ParseDigestError::InvalidHex { offset: idx * 2 })?;
        let lo = decode_nibble(chunk[1]).ok_or(ParseDigestError::InvalidHex {
            offset: idx * 2 + 1,
        })?;
        out[idx] = (hi << 4) | lo;
    }
    Ok(out)
}

const fn decode_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

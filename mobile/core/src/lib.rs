//! Pure Rust G1 prototype types (#574) and #575 protocol DTOs (slice 1), backend-independent.
//! Pin: backend `v0.6.2` `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc`.
pub mod advanced;
pub mod auth;
pub mod capabilities;
pub mod events;
pub mod models;
pub mod protocol;
pub mod push_contract;
pub mod session;
pub mod sync;
#[cfg(feature = "transport-probe")]
pub mod transport_probe;
use serde::Deserialize;
use serde_json::from_slice;

/// Max JSON bytes (64 KiB) checked before parsing; fits v4 objects, bounds work.
pub const MAX_JSON_BYTES: usize = 65_536;
/// Max message chars: 4,000 = `default_max_message_length` (`backend/src/config/mod.rs`)
/// and `input.message.chars().count()` (`backend/src/services/posts/posting.rs`) at pin.
pub const MAX_MESSAGE_CHARS: usize = 4_000;
/// Max username UTF-8 bytes: 64 = `username.len()` byte check in `validate_username_token`
/// (`backend/src/models/user.rs`) at pin.
pub const MAX_USERNAME_BYTES: usize = 64;
const MM_ALPHABET: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";

/// Typed validation errors; Display messages never echo untrusted content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoreError {
    #[error("input is empty")]
    EmptyInput,
    /// Size limit exceeded: bytes for JSON, chars for message.
    #[error("input too large: {actual} exceeds limit {max}")]
    InputTooLarge { actual: usize, max: usize },
    #[error("invalid JSON payload")]
    InvalidJson,
    #[error("invalid Mattermost/v4 ID")]
    InvalidId,
    #[error("invalid username or message content")]
    InvalidInput,
}
fn encode_base32(bytes: [u8; 16]) -> String {
    (0..26)
        .map(|i| {
            let pos = i * 5;
            let b = |k: usize| u32::from(bytes.get(k).copied().unwrap_or(0));
            let word = b(pos / 8) << 16 | b(pos / 8 + 1) << 8 | b(pos / 8 + 2);
            MM_ALPHABET[((word >> (19 - pos % 8)) & 0x1f) as usize] as char
        })
        .collect()
}
fn decode_char(b: u8) -> Option<usize> {
    let lower = b.to_ascii_lowercase();
    MM_ALPHABET.iter().position(|&c| c == lower)
}
fn decode_uuid(s: &[u8]) -> Option<[u8; 16]> {
    if s.len() != 36 || ![8, 13, 18, 23].iter().all(|&i| s[i] == b'-') {
        return None;
    }
    let (mut out, mut n, mut i) = ([0u8; 16], 0usize, 0usize);
    while i < 36 {
        if [8, 13, 18, 23].contains(&i) {
            i += 1;
            continue;
        }
        let hi = (s[i] as char).to_digit(16)?;
        let lo = (s[i + 1] as char).to_digit(16)?;
        out[n] = ((hi << 4) | lo) as u8;
        n += 1;
        i += 2;
    }
    Some(out)
}

/// Normalizes a 26-char v4 ID or 36-char hyphenated UUID to canonical lowercase 26-char
/// v4 base32 (alphabet `ybndrfg8ejkmcpqxot1uwisza345h769` in `backend/src/mattermost_compat/id.rs`
/// at `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc`). 26 symbols = 130 bits; first 128 bits are the
/// UUID bytes, so `& 28` on the last index clears its 2 trailing padding bits.
pub fn normalize_mm_id(input: &str) -> Result<String, CoreError> {
    let raw = input.as_bytes();
    if raw.len() == 26 {
        let mut canon = String::with_capacity(26);
        for &b in &raw[..25] {
            canon.push(MM_ALPHABET[decode_char(b).ok_or(CoreError::InvalidId)?] as char);
        }
        let last = decode_char(raw[25]).ok_or(CoreError::InvalidId)?;
        canon.push(MM_ALPHABET[last & 28] as char);
        return Ok(canon);
    }
    if raw.len() == 36 {
        let bytes = decode_uuid(raw).ok_or(CoreError::InvalidId)?;
        return Ok(encode_base32(bytes));
    }
    Err(CoreError::InvalidId)
}
/// Parses JSON after rejecting empty or oversized byte slices up front; never echoes body text.
pub fn parse_bounded_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, CoreError> {
    let (actual, max) = (bytes.len(), MAX_JSON_BYTES);
    if actual == 0 {
        return Err(CoreError::EmptyInput);
    }
    if actual > max {
        return Err(CoreError::InputTooLarge { actual, max });
    }
    from_slice(bytes).map_err(|_| CoreError::InvalidJson)
}

/// Minimal v4 user projection (unknown v4 fields ignored by serde).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LiteUser {
    pub id: String,
    pub username: String,
}
impl LiteUser {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CoreError> {
        let user: Self = parse_bounded_json(bytes)?;
        if user.username.is_empty() || user.username.len() > MAX_USERNAME_BYTES {
            return Err(CoreError::InvalidInput);
        }
        let id = normalize_mm_id(&user.id)?;
        Ok(Self { id, ..user })
    }
}
/// Validated outgoing post draft; empty `root_id` (`""`) maps to `None` per v4 wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostDraft {
    pub channel_id: String,
    pub message: String,
    pub root_id: Option<String>,
}
impl PostDraft {
    pub fn new(channel_id: &str, message: &str, root_id: &str) -> Result<Self, CoreError> {
        let channel_id = normalize_mm_id(channel_id)?;
        let (actual, max) = (message.chars().count(), MAX_MESSAGE_CHARS);
        if message.trim().is_empty() {
            return Err(CoreError::InvalidInput);
        }
        if actual > max {
            return Err(CoreError::InputTooLarge { actual, max });
        }
        let maybe = (!root_id.is_empty()).then(|| normalize_mm_id(root_id));
        let root_id = maybe.transpose()?;
        let message = message.to_owned();
        Ok(Self {
            channel_id,
            message,
            root_id,
        })
    }
}

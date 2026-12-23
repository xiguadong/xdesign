//! Cryptographic identity, key registry, signed write envelopes, and audit
//! verification for single-source multi-user xdesign projects.
//!
//! All signatures carry an explicit algorithm identifier (`alg`) for
//! crypto-agility. Version 1 uses pure-Rust Ed25519 (`xdesign-ed25519-v1`).

pub mod cli;
pub mod client;
pub mod crypto;
pub mod envelope;
pub mod identity;
pub mod store;
pub mod target;

use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

pub const ALG_ED25519_V1: &str = "xdesign-ed25519-v1";
pub const SUPPORTED_ALGORITHMS: &[&str] = &[ALG_ED25519_V1];
pub const REGISTRATION_FORMAT: &str = "xdesign.identity-registration";
pub const PRIVATE_IDENTITY_FORMAT: &str = "xdesign.private-identity";
pub const REGISTRATION_TOKEN_PREFIX: &str = "xdreg1:";
pub const ENVELOPE_FORMAT: &str = "xdesign.signed-envelope";
pub const AUTH_SCHEMA_VERSION: u32 = 1;
pub const SIGNATURE_HEADER: &str = "x-xdesign-signature";
pub const REGISTRY_ITEM_ID: &str = "auth-registry";
pub const REGISTRY_ITEM_KIND: &str = "auth-registry";
pub const AUDIT_ITEM_ID: &str = "auth-audit";
pub const AUDIT_ITEM_KIND: &str = "auth-audit";
pub const DEFAULT_MAX_CLOCK_SKEW_SECS: i64 = 300;
pub const ENFORCE_SIGNATURES_ENV: &str = "XDESIGN_ENFORCE_SIGNATURES";

/// Signature enforcement on `.xdesign` writes is disabled by default so local
/// iteration and unsigned stores are never blocked by Ed25519 key requirements.
/// Set `XDESIGN_ENFORCE_SIGNATURES=1` to opt back in for stores that record
/// `auth_mode = "signed_required"`.
pub fn signature_enforcement_enabled() -> bool {
    std::env::var(ENFORCE_SIGNATURES_ENV)
        .ok()
        .map(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    LocalUnsigned,
    SignedRequired,
}

impl AuthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalUnsigned => "local_unsigned",
            Self::SignedRequired => "signed_required",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, AuthError> {
        match raw {
            "owner" => Ok(Self::Owner),
            "member" => Ok(Self::Member),
            _ => Err(AuthError::invalid_input(
                "role must be either 'owner' or 'member'",
            )),
        }
    }

    pub fn can_manage_keys(self) -> bool {
        matches!(self, Self::Owner)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    Human,
    Agent,
}

impl PrincipalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, AuthError> {
        match raw {
            "human" => Ok(Self::Human),
            "agent" => Ok(Self::Agent),
            _ => Err(AuthError::invalid_input(
                "principal kind must be either 'human' or 'agent'",
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyStatus {
    Active,
    Revoked,
}

impl KeyStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Revoked => "revoked",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl AuthError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            status,
            message: message.into(),
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_input", message)
    }

    pub fn identity_missing(message: impl Into<String>) -> Self {
        Self::new(401, "identity_missing", message)
    }

    pub fn identity_permission(message: impl Into<String>) -> Self {
        Self::new(400, "identity_permission", message)
    }

    pub fn identity_corrupt(message: impl Into<String>) -> Self {
        Self::new(400, "identity_corrupt", message)
    }

    pub fn invalid_registration(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_registration", message)
    }

    pub fn auth_required(message: impl Into<String>) -> Self {
        Self::new(401, "auth_required", message)
    }

    pub fn invalid_signature(message: impl Into<String>) -> Self {
        Self::new(401, "invalid_signature", message)
    }

    pub fn unsupported_algorithm(alg: &str) -> Self {
        Self::new(
            400,
            "unsupported_algorithm",
            format!("unsupported signature algorithm: {alg}"),
        )
    }

    pub fn key_unregistered(key_id: &str) -> Self {
        Self::new(
            401,
            "key_unregistered",
            format!(
                "key {key_id} is not registered in this project; run 'xdesign identity export' and ask a project owner to run 'xdesign key add'"
            ),
        )
    }

    pub fn key_revoked(key_id: &str) -> Self {
        Self::new(401, "key_revoked", format!("key {key_id} has been revoked"))
    }

    pub fn insufficient_role(message: impl Into<String>) -> Self {
        Self::new(403, "insufficient_role", message)
    }

    pub fn human_authority_required(message: impl Into<String>) -> Self {
        Self::new(403, "human_authority_required", message)
    }

    pub fn replay_detected(message: impl Into<String>) -> Self {
        Self::new(409, "replay_detected", message)
    }

    pub fn stale_timestamp(message: impl Into<String>) -> Self {
        Self::new(401, "stale_timestamp", message)
    }

    pub fn store_mismatch(message: impl Into<String>) -> Self {
        Self::new(401, "store_mismatch", message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(409, code, message)
    }

    pub fn store_error(message: impl Into<String>) -> Self {
        Self::new(500, "store_error", message)
    }

    pub fn remote_error(message: impl Into<String>) -> Self {
        Self::new(502, "remote_error", message)
    }

    pub fn io_error(message: impl Into<String>) -> Self {
        Self::new(500, "io_error", message)
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AuthError {}

pub fn valid_handle(handle: &str) -> bool {
    let mut bytes = handle.bytes();
    !handle.is_empty()
        && handle.len() <= 64
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub fn valid_key_id(key_id: &str) -> bool {
    let Some(hex_part) = key_id.strip_prefix("xdkey_") else {
        return false;
    };
    hex_part.len() == 32
        && hex_part
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn max_clock_skew_secs() -> i64 {
    std::env::var("XDESIGN_AUTH_MAX_SKEW_SECS")
        .ok()
        .and_then(|raw| raw.parse::<i64>().ok())
        .filter(|secs| *secs >= 0 && *secs <= 86_400)
        .unwrap_or(DEFAULT_MAX_CLOCK_SKEW_SECS)
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn format_utc_rfc3339(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub fn now_utc_rfc3339() -> String {
    format_utc_rfc3339(now_unix_secs())
}

pub fn parse_rfc3339_utc(raw: &str) -> Result<i64, AuthError> {
    let bytes = raw.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return Err(AuthError::invalid_input(format!(
            "timestamp must be UTC RFC 3339 YYYY-MM-DDTHH:MM:SSZ: {raw}"
        )));
    }
    let parse_u = |slice: &str| -> Result<i64, AuthError> {
        slice
            .parse::<i64>()
            .map_err(|_| AuthError::invalid_input(format!("invalid UTC timestamp: {raw}")))
    };
    let year = parse_u(&raw[0..4])?;
    let month = parse_u(&raw[5..7])?;
    let day = parse_u(&raw[8..10])?;
    let hour = parse_u(&raw[11..13])?;
    let minute = parse_u(&raw[14..16])?;
    let second = parse_u(&raw[17..19])?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return Err(AuthError::invalid_input(format!(
            "out-of-range UTC timestamp: {raw}"
        )));
    }
    let days = days_from_civil(year, month as u32, day as u32);
    let (ry, rm, rd) = civil_from_days(days);
    if ry != year || rm as i64 != month || rd as i64 != day {
        return Err(AuthError::invalid_input(format!(
            "invalid calendar date in timestamp: {raw}"
        )));
    }
    Ok(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Howard Hinnant's civil-from-days algorithm (epoch 1970-01-01 = day 0).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

/// Howard Hinnant's days-from-civil algorithm (epoch 1970-01-01 = day 0).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

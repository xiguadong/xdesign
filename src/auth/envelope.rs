//! Canonical signed write envelopes carried on remote HTTP requests and
//! recorded inside the project's immutable audit log.

use super::crypto::{
    b64url_decode, b64url_encode, canonical_json_bytes, sha256_hex, sign_bytes, verify_bytes,
};
use super::identity::StoredPrivateIdentity;
use super::{
    now_utc_rfc3339, parse_rfc3339_utc, valid_key_id, AuthError, ALG_ED25519_V1,
    AUTH_SCHEMA_VERSION, ENVELOPE_FORMAT,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const ENVELOPE_DOMAIN: &str = "signed-envelope";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEnvelope {
    pub format: String,
    pub schema_version: u32,
    pub alg: String,
    pub store_id: String,
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    pub nonce: String,
    pub signed_at: String,
    pub payload_sha256: String,
    pub key_id: String,
    pub signature: String,
}

impl SignedEnvelope {
    pub fn signable_bytes(&self) -> Result<Vec<u8>, AuthError> {
        canonical_json_bytes(&json!({
            "format": self.format,
            "schema_version": self.schema_version,
            "alg": self.alg,
            "store_id": self.store_id,
            "action": self.action,
            "target": self.target,
            "expected_revision": self.expected_revision,
            "nonce": self.nonce,
            "signed_at": self.signed_at,
            "payload_sha256": self.payload_sha256,
            "key_id": self.key_id,
        }))
    }

    pub fn validate_structure(&self) -> Result<(), AuthError> {
        if self.format != ENVELOPE_FORMAT || self.schema_version != AUTH_SCHEMA_VERSION {
            return Err(AuthError::invalid_signature(
                "unsupported signed envelope format or schema_version",
            ));
        }
        if self.alg != ALG_ED25519_V1 {
            return Err(AuthError::unsupported_algorithm(&self.alg));
        }
        if self.store_id.trim().is_empty() || self.store_id.len() > 128 {
            return Err(AuthError::invalid_signature("invalid store_id in envelope"));
        }
        if self.action.trim().is_empty() || self.action.len() > 64 {
            return Err(AuthError::invalid_signature("invalid action in envelope"));
        }
        if self.target.trim().is_empty() || self.target.len() > 128 {
            return Err(AuthError::invalid_signature("invalid target in envelope"));
        }
        if self.nonce.len() < 8
            || self.nonce.len() > 100
            || !self
                .nonce
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(AuthError::invalid_signature(
                "nonce must be 8..100 ASCII alphanumeric, '-' or '_' characters",
            ));
        }
        parse_rfc3339_utc(&self.signed_at)?;
        if self.payload_sha256.len() != 64
            || !self
                .payload_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(AuthError::invalid_signature(
                "payload_sha256 must be a 64-character lowercase hex digest",
            ));
        }
        if !valid_key_id(&self.key_id) {
            return Err(AuthError::invalid_signature("invalid key_id in envelope"));
        }
        Ok(())
    }

    pub fn verify_signature(&self, public_key_b64: &str) -> Result<(), AuthError> {
        self.validate_structure()?;
        let pk_bytes = b64url_decode(public_key_b64)
            .map_err(|_| AuthError::invalid_signature("invalid registered public_key encoding"))?;
        let sig_bytes = b64url_decode(&self.signature)
            .map_err(|_| AuthError::invalid_signature("invalid signature base64url"))?;
        let preimage = self.signable_bytes()?;
        verify_bytes(&self.alg, &pk_bytes, ENVELOPE_DOMAIN, &preimage, &sig_bytes)
    }

    pub fn verify_freshness(&self, now_unix: i64, max_skew_secs: i64) -> Result<(), AuthError> {
        let ts = parse_rfc3339_utc(&self.signed_at)?;
        let skew = (now_unix - ts).abs();
        if skew > max_skew_secs {
            return Err(AuthError::stale_timestamp(format!(
                "signed_at '{}' differs from server clock by {}s (max {}s)",
                self.signed_at, skew, max_skew_secs
            )));
        }
        Ok(())
    }

    pub fn to_header_value(&self) -> Result<String, AuthError> {
        let value = serde_json::to_value(self)
            .map_err(|e| AuthError::invalid_signature(format!("cannot encode envelope: {e}")))?;
        let bytes = canonical_json_bytes(&value)?;
        Ok(b64url_encode(&bytes))
    }

    pub fn from_header_value(header: &str) -> Result<Self, AuthError> {
        let bytes = b64url_decode(header.trim())
            .map_err(|_| AuthError::invalid_signature("invalid base64url in signature header"))?;
        let env: Self = serde_json::from_slice(&bytes).map_err(|e| {
            AuthError::invalid_signature(format!("invalid signed envelope JSON: {e}"))
        })?;
        env.validate_structure()?;
        Ok(env)
    }
}

pub fn sign_envelope(
    identity: &StoredPrivateIdentity,
    store_id: &str,
    action: &str,
    target: &str,
    expected_revision: Option<u64>,
    payload_bytes: &[u8],
) -> Result<SignedEnvelope, AuthError> {
    let seed = identity.seed_bytes()?;
    let mut envelope = SignedEnvelope {
        format: ENVELOPE_FORMAT.into(),
        schema_version: AUTH_SCHEMA_VERSION,
        alg: identity.alg.clone(),
        store_id: store_id.to_owned(),
        action: action.to_owned(),
        target: target.to_owned(),
        expected_revision,
        nonce: uuid::Uuid::new_v4().to_string(),
        signed_at: now_utc_rfc3339(),
        payload_sha256: sha256_hex(payload_bytes),
        key_id: identity.key_id.clone(),
        signature: String::new(),
    };
    envelope.validate_structure()?;
    let preimage = envelope.signable_bytes()?;
    let sig = sign_bytes(&identity.alg, &seed, ENVELOPE_DOMAIN, &preimage)?;
    envelope.signature = b64url_encode(&sig);
    Ok(envelope)
}

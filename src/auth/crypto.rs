//! Pure-Rust Ed25519 cryptography, domain-separated signing, canonical JSON
//! serialization, and RFC 4648 base64url encoding.

use super::{AuthError, ALG_ED25519_V1};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const DOMAIN_PREFIX: &[u8] = b"xdesign.auth.v1\0";

pub fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&sha256_bytes(bytes))
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Canonicalize a JSON value by recursively sorting all object keys before
/// compact UTF-8 serialization.
pub fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                sorted.insert(key.clone(), canonicalize_json(&map[key]));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

pub fn canonical_json_bytes(value: &Value) -> Result<Vec<u8>, AuthError> {
    serde_json::to_vec(&canonicalize_json(value))
        .map_err(|e| AuthError::invalid_input(format!("cannot canonicalize JSON: {e}")))
}

/// Generate a fresh 32-byte Ed25519 seed using the operating system CSPRNG.
pub fn generate_ed25519_seed() -> Result<[u8; 32], AuthError> {
    let mut seed = [0_u8; 32];
    getrandom::fill(&mut seed)
        .map_err(|e| AuthError::io_error(format!("OS CSPRNG failure: {e}")))?;
    if seed == [0_u8; 32] {
        return Err(AuthError::io_error("OS CSPRNG produced an all-zero seed"));
    }
    Ok(seed)
}

pub fn public_key_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// Derive a stable, human-readable 128-bit key fingerprint bound to algorithm
/// and public key bytes.
pub fn derive_key_id(alg: &str, public_key: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(alg.as_bytes());
    hasher.update([0_u8]);
    hasher.update(public_key);
    let digest = hasher.finalize();
    format!("xdkey_{}", hex_lower(&digest[..16]))
}

fn domain_message(alg: &str, domain: &str, message: &[u8]) -> Vec<u8> {
    let mut preimage =
        Vec::with_capacity(DOMAIN_PREFIX.len() + alg.len() + domain.len() + message.len() + 2);
    preimage.extend_from_slice(DOMAIN_PREFIX);
    preimage.extend_from_slice(alg.as_bytes());
    preimage.push(0);
    preimage.extend_from_slice(domain.as_bytes());
    preimage.push(0);
    preimage.extend_from_slice(message);
    preimage
}

pub fn sign_bytes(
    alg: &str,
    seed: &[u8; 32],
    domain: &str,
    message: &[u8],
) -> Result<Vec<u8>, AuthError> {
    if alg != ALG_ED25519_V1 {
        return Err(AuthError::unsupported_algorithm(alg));
    }
    let signing_key = SigningKey::from_bytes(seed);
    let preimage = domain_message(alg, domain, message);
    let signature: Signature = signing_key.sign(&preimage);
    Ok(signature.to_bytes().to_vec())
}

pub fn verify_bytes(
    alg: &str,
    public_key: &[u8],
    domain: &str,
    message: &[u8],
    signature: &[u8],
) -> Result<(), AuthError> {
    if alg != ALG_ED25519_V1 {
        return Err(AuthError::unsupported_algorithm(alg));
    }
    let pk_bytes: [u8; 32] = public_key
        .try_into()
        .map_err(|_| AuthError::invalid_signature("Ed25519 public key must be 32 bytes"))?;
    let sig_bytes: [u8; 64] = signature
        .try_into()
        .map_err(|_| AuthError::invalid_signature("Ed25519 signature must be 64 bytes"))?;
    let verifying_key = VerifyingKey::from_bytes(&pk_bytes)
        .map_err(|_| AuthError::invalid_signature("invalid Ed25519 public key point"))?;
    let parsed_sig = Signature::from_bytes(&sig_bytes);
    let preimage = domain_message(alg, domain, message);
    verifying_key
        .verify_strict(&preimage, &parsed_sig)
        .map_err(|_| AuthError::invalid_signature("Ed25519 signature verification failed"))
}

// ---------------------------------------------------------------------------
// Strict RFC 4648 base64url (unpadded)
// ---------------------------------------------------------------------------

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn b64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[(n & 0x3f) as usize] as char);
    }
    let rem = chunks.remainder();
    match rem.len() {
        0 => {}
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        }
        _ => unreachable!(),
    }
    out
}

fn b64url_val(byte: u8) -> Result<u8, AuthError> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err(AuthError::invalid_input("invalid base64url character")),
    }
}

pub fn b64url_decode(input: &str) -> Result<Vec<u8>, AuthError> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(AuthError::invalid_input("invalid base64url length"));
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut chunks = bytes.chunks_exact(4);
    for chunk in &mut chunks {
        let v0 = b64url_val(chunk[0])? as u32;
        let v1 = b64url_val(chunk[1])? as u32;
        let v2 = b64url_val(chunk[2])? as u32;
        let v3 = b64url_val(chunk[3])? as u32;
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
    }
    let rem = chunks.remainder();
    match rem.len() {
        0 => {}
        2 => {
            let v0 = b64url_val(rem[0])? as u32;
            let v1 = b64url_val(rem[1])? as u32;
            if (v1 & 0x0f) != 0 {
                return Err(AuthError::invalid_input("non-canonical base64url tail"));
            }
            let n = (v0 << 18) | (v1 << 12);
            out.push(((n >> 16) & 0xff) as u8);
        }
        3 => {
            let v0 = b64url_val(rem[0])? as u32;
            let v1 = b64url_val(rem[1])? as u32;
            let v2 = b64url_val(rem[2])? as u32;
            if (v2 & 0x03) != 0 {
                return Err(AuthError::invalid_input("non-canonical base64url tail"));
            }
            let n = (v0 << 18) | (v1 << 12) | (v2 << 6);
            out.push(((n >> 16) & 0xff) as u8);
            out.push(((n >> 8) & 0xff) as u8);
        }
        _ => unreachable!(),
    }
    Ok(out)
}

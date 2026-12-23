//! Minimal standard-library HTTP/1.1 client for talking to a single-source
//! `xdesign web` gateway (locally on `dev2` or over an SSH tunnel).
//!
//! Read calls (`GET`) require no signature. Write calls (`POST`) automatically
//! fetch the target project's `store_id`, sign the exact raw body bytes with
//! the caller's local `~/.xdesign/identity/` key, and attach
//! `X-XDesign-Signature`.

use super::envelope::sign_envelope;
use super::identity::{default_identity_dir, load_private_identity};
use super::{AuthError, SIGNATURE_HEADER};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(60);
const CHECK_IO_TIMEOUT: Duration = Duration::from_secs(300);

fn parse_origin(base_url: &str) -> Result<(String, String), AuthError> {
    let stripped = base_url
        .trim()
        .trim_end_matches('/')
        .strip_prefix("http://")
        .ok_or_else(|| AuthError::invalid_input("remote URL must begin with http://"))?;
    let host_header = stripped.to_owned();
    let addr = if stripped.contains(':') {
        stripped.to_owned()
    } else {
        format!("{stripped}:80")
    };
    Ok((addr, host_header))
}

fn send_http(
    base_url: &str,
    method: &str,
    path: &str,
    body: &[u8],
    signature_header: Option<&str>,
    io_timeout: Duration,
) -> Result<(u16, Value), AuthError> {
    let (addr, host_header) = parse_origin(base_url)?;
    let sock_addr = addr
        .to_socket_addrs()
        .map_err(|e| AuthError::remote_error(format!("cannot resolve {addr}: {e}")))?
        .next()
        .ok_or_else(|| AuthError::remote_error(format!("no socket address resolved for {addr}")))?;
    let mut stream = TcpStream::connect_timeout(&sock_addr, CONNECT_TIMEOUT).map_err(|e| {
        AuthError::remote_error(format!(
            "cannot connect to xdesign server at {base_url}: {e}"
        ))
    })?;
    let _ = stream.set_read_timeout(Some(io_timeout));
    let _ = stream.set_write_timeout(Some(io_timeout));

    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if method == "POST" {
        head.push_str("Content-Type: application/json; charset=utf-8\r\n");
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if let Some(sig) = signature_header {
        head.push_str(&format!("{SIGNATURE_HEADER}: {sig}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body))
        .and_then(|()| stream.flush())
        .map_err(|e| AuthError::remote_error(format!("failed sending request to {base_url}: {e}")))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| AuthError::remote_error(format!("failed reading response from {base_url}: {e}")))?;
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| AuthError::remote_error("malformed HTTP response from server"))?;
    let header_str = std::str::from_utf8(&raw[..sep])
        .map_err(|_| AuthError::remote_error("non-UTF-8 HTTP response headers"))?;
    let status_line = header_str
        .lines()
        .next()
        .ok_or_else(|| AuthError::remote_error("empty HTTP status line"))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| AuthError::remote_error(format!("invalid HTTP status line: {status_line}")))?;
    let body_bytes = &raw[sep + 4..];
    let parsed: Value = serde_json::from_slice(body_bytes).map_err(|e| {
        AuthError::remote_error(format!(
            "server at {base_url}{path} returned non-JSON response (HTTP {status}): {e}"
        ))
    })?;
    Ok((status, parsed))
}

fn unwrap_api_envelope(status: u16, payload: Value) -> Result<Value, AuthError> {
    if status == 200 && payload.get("ok") == Some(&Value::Bool(true)) {
        return Ok(payload.get("data").cloned().unwrap_or(Value::Null));
    }
    let err = payload.get("error");
    let code_str = err
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("remote_error");
    let message = err
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("remote request failed")
        .to_owned();
    let static_code: &'static str = match code_str {
        "auth_required" => "auth_required",
        "invalid_signature" => "invalid_signature",
        "key_unregistered" => "key_unregistered",
        "key_revoked" => "key_revoked",
        "insufficient_role" => "insufficient_role",
        "human_authority_required" => "human_authority_required",
        "replay_detected" => "replay_detected",
        "stale_timestamp" => "stale_timestamp",
        "store_mismatch" => "store_mismatch",
        "last_owner_protected" => "last_owner_protected",
        "key_exists" => "key_exists",
        "key_not_found" => "key_not_found",
        "key_already_revoked" => "key_already_revoked",
        "already_delivered" => "already_delivered",
        "already_exists" => "already_exists",
        "not_found" => "not_found",
        _ => "remote_error",
    };
    Err(AuthError::new(status, static_code, message))
}

pub fn get_json(base_url: &str, path: &str) -> Result<Value, AuthError> {
    let (status, payload) = send_http(base_url, "GET", path, &[], None, DEFAULT_IO_TIMEOUT)?;
    unwrap_api_envelope(status, payload)
}

pub fn fetch_store_id(base_url: &str) -> Result<String, AuthError> {
    let status = get_json(base_url, "/api/auth/status")?;
    status
        .get("store_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            AuthError::remote_error(
                "remote server did not report an initialized store_id; ensure the project store exists",
            )
        })
}

pub fn post_json_maybe_signed(
    base_url: &str,
    path: &str,
    action: &str,
    target: &str,
    expected_revision: Option<u64>,
    body: &Value,
    key_override: Option<&str>,
    long_timeout: bool,
) -> Result<Value, AuthError> {
    let status = get_json(base_url, "/api/auth/status")?;
    let requires_sig = status
        .get("auth_mode")
        .and_then(Value::as_str)
        == Some("signed_required");
    if !requires_sig {
        let body_bytes = serde_json::to_vec(body)
            .map_err(|e| AuthError::invalid_input(format!("cannot encode request JSON: {e}")))?;
        let timeout = if long_timeout {
            CHECK_IO_TIMEOUT
        } else {
            DEFAULT_IO_TIMEOUT
        };
        let (http_status, payload) = send_http(base_url, "POST", path, &body_bytes, None, timeout)?;
        return unwrap_api_envelope(http_status, payload);
    }
    post_signed_json(
        base_url,
        path,
        action,
        target,
        expected_revision,
        body,
        key_override,
        long_timeout,
    )
}

pub fn post_signed_json(
    base_url: &str,
    path: &str,
    action: &str,
    target: &str,
    expected_revision: Option<u64>,
    body: &Value,
    key_override: Option<&str>,
    long_timeout: bool,
) -> Result<Value, AuthError> {
    let store_id = fetch_store_id(base_url)?;
    let dir = default_identity_dir()?;
    let identity = load_private_identity(&dir, key_override)?;
    let body_bytes = serde_json::to_vec(body)
        .map_err(|e| AuthError::invalid_input(format!("cannot encode request JSON: {e}")))?;
    let envelope = sign_envelope(
        &identity,
        &store_id,
        action,
        target,
        expected_revision,
        &body_bytes,
    )?;
    let header_value = envelope.to_header_value()?;
    let timeout = if long_timeout {
        CHECK_IO_TIMEOUT
    } else {
        DEFAULT_IO_TIMEOUT
    };
    let (status, payload) = send_http(
        base_url,
        "POST",
        path,
        &body_bytes,
        Some(&header_value),
        timeout,
    )?;
    unwrap_api_envelope(status, payload)
}

//! CLI handlers for `identity`, `project auth`, `key`, `audit`, `target`, and
//! `whoami`, plus helper routines for local direct-CLI write signing.

use super::client::{get_json, post_json_maybe_signed, post_signed_json};
use super::envelope::{sign_envelope, SignedEnvelope};
use super::identity::{
    current_key_id, default_identity_dir, init_identity, list_identities, load_private_identity,
    select_current_identity, summarize_identity, IdentityRegistration,
};
use super::store::{
    add_key, auth_mode, auth_status, bootstrap_auth, disable_auth, list_audit_entries, list_keys,
    record_audit_entry, revoke_key, verify_audit_chain, verify_envelope, VerifiedSigner,
};
use super::target::{
    default_targets_path, load_targets, remove_target, resolve_remote, set_target, use_target,
};
use super::{AuthError, AuthMode, PrincipalKind, Role, AUTH_SCHEMA_VERSION};
use crate::storage::RsStore;
use serde_json::{json, Value};
use std::env;
use std::path::{Path, PathBuf};

fn ok_reply(command: &str, data: Value) -> (Value, i32) {
    (
        json!({
            "schema_version": AUTH_SCHEMA_VERSION,
            "ok": true,
            "command": command,
            "data": data,
        }),
        0,
    )
}

fn err_reply(command: &str, err: AuthError) -> (Value, i32) {
    let code = if err.status == 409 { 1 } else { 2 };
    (
        json!({
            "schema_version": AUTH_SCHEMA_VERSION,
            "ok": false,
            "command": command,
            "error": {
                "code": err.code,
                "status": err.status,
                "message": err.message,
            },
        }),
        code,
    )
}

fn opt_value(args: &[String], name: &str) -> Result<Option<String>, AuthError> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == name {
            let val = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| AuthError::invalid_input(format!("missing value for {name}")))?;
            return Ok(Some(val.clone()));
        }
        if let Some((k, v)) = arg.split_once('=') {
            if k == name {
                if v.is_empty() {
                    return Err(AuthError::invalid_input(format!("missing value for {name}")));
                }
                return Ok(Some(v.to_owned()));
            }
        }
        i += 1;
    }
    Ok(None)
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn open_local_store(store_root_flag: Option<&str>, create: bool) -> Result<RsStore, AuthError> {
    let cwd = env::current_dir()
        .map_err(|e| AuthError::io_error(format!("cannot read current directory: {e}")))?;
    let explicit = store_root_flag.map(Path::new);
    let root = crate::storage::cli::resolve_store_root(&cwd, explicit, true)
        .map_err(|e| AuthError::store_error(e.to_string()))?;
    if create && !root.join("store.db").is_file() {
        RsStore::init(&root).map_err(|e| AuthError::store_error(e.to_string()))
    } else {
        RsStore::open(&root).map_err(|e| AuthError::store_error(e.to_string()))
    }
}

fn resolve_connection(args: &[String]) -> Result<(Option<String>, Option<String>, Option<String>), AuthError> {
    let remote_flag = opt_value(args, "--remote")?;
    let target_flag = opt_value(args, "--target")?;
    let key_flag = opt_value(args, "--key")?;
    let store_root_flag = opt_value(args, "--store-root")?;
    if store_root_flag.is_some() && (remote_flag.is_some() || target_flag.is_some()) {
        return Err(AuthError::invalid_input(
            "--store-root cannot be combined with --remote or --target",
        ));
    }
    if store_root_flag.is_some() {
        return Ok((None, key_flag, store_root_flag));
    }
    match resolve_remote(remote_flag.as_deref(), target_flag.as_deref())? {
        Some((url, target_key)) => Ok((Some(url), key_flag.or(target_key), None)),
        None => Ok((None, key_flag, None)),
    }
}

// ---------------------------------------------------------------------------
// `xdesign identity ...`
// ---------------------------------------------------------------------------

pub fn dispatch_identity(args: &[String]) -> (Value, i32) {
    let sub = args.first().map(String::as_str).unwrap_or("help");
    match sub {
        "init" => match run_identity_init(&args[1..]) {
            Ok(data) => ok_reply("identity init", data),
            Err(err) => err_reply("identity init", err),
        },
        "show" => match run_identity_show(&args[1..]) {
            Ok(data) => ok_reply("identity show", data),
            Err(err) => err_reply("identity show", err),
        },
        "export" => match run_identity_export(&args[1..]) {
            Ok(data) => ok_reply("identity export", data),
            Err(err) => err_reply("identity export", err),
        },
        "list" => match run_identity_list() {
            Ok(data) => ok_reply("identity list", data),
            Err(err) => err_reply("identity list", err),
        },
        "use" => match run_identity_use(&args[1..]) {
            Ok(data) => ok_reply("identity use", data),
            Err(err) => err_reply("identity use", err),
        },
        _ => ok_reply(
            "identity help",
            json!({
                "usage": [
                    "xdesign identity init --handle HANDLE --name DISPLAY_NAME [--device DEVICE] [--kind human|agent] [--no-default]",
                    "xdesign identity show [--key KEY_ID]",
                    "xdesign identity export [--key KEY_ID]",
                    "xdesign identity list",
                    "xdesign identity use KEY_ID",
                ]
            }),
        ),
    }
}

fn run_identity_init(args: &[String]) -> Result<Value, AuthError> {
    let handle = opt_value(args, "--handle")?
        .ok_or_else(|| AuthError::invalid_input("missing --handle"))?;
    let name = opt_value(args, "--name")?
        .ok_or_else(|| AuthError::invalid_input("missing --name"))?;
    let device = opt_value(args, "--device")?;
    let kind = match opt_value(args, "--kind")? {
        Some(raw) => PrincipalKind::parse(&raw)?,
        None => PrincipalKind::Human,
    };
    let set_current = !has_flag(args, "--no-default");
    let dir = default_identity_dir()?;
    let summary = init_identity(&dir, &handle, &name, device.as_deref(), kind, set_current)?;
    Ok(json!({
        "identity": summary,
        "identity_dir": dir.to_string_lossy(),
        "next_steps": [
            format!("Share registration token or file ({}) with a project owner.", summary.registration_path),
            format!("Owner runs: xdesign key add --token \"{}\" --role member", summary.token),
        ]
    }))
}

fn run_identity_show(args: &[String]) -> Result<Value, AuthError> {
    let key_override = opt_value(args, "--key")?;
    let dir = default_identity_dir()?;
    let active = current_key_id(&dir)?;
    let identity = load_private_identity(&dir, key_override.as_deref())?;
    let is_current = active.as_deref() == Some(identity.key_id.as_str());
    let summary = summarize_identity(&dir, &identity, is_current)?;
    Ok(json!({
        "identity": summary,
        "identity_dir": dir.to_string_lossy(),
    }))
}

fn run_identity_export(args: &[String]) -> Result<Value, AuthError> {
    let key_override = opt_value(args, "--key")?;
    let dir = default_identity_dir()?;
    let identity = load_private_identity(&dir, key_override.as_deref())?;
    let reg = identity.build_registration()?;
    let token = reg.to_token()?;
    let reg_path = dir.join(format!("{}.reg.json", identity.key_id));
    Ok(json!({
        "key_id": reg.key_id,
        "handle": reg.handle,
        "alg": reg.alg,
        "token": token,
        "registration_path": reg_path.to_string_lossy(),
        "registration": reg,
    }))
}

fn run_identity_list() -> Result<Value, AuthError> {
    let dir = default_identity_dir()?;
    let identities = list_identities(&dir)?;
    Ok(json!({
        "identity_dir": dir.to_string_lossy(),
        "identities": identities,
    }))
}

fn run_identity_use(args: &[String]) -> Result<Value, AuthError> {
    let key_id = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| AuthError::invalid_input("usage: xdesign identity use KEY_ID"))?;
    let dir = default_identity_dir()?;
    let summary = select_current_identity(&dir, key_id)?;
    Ok(json!({ "identity": summary }))
}

// ---------------------------------------------------------------------------
// `xdesign project auth init|status`
// ---------------------------------------------------------------------------

pub fn dispatch_project(args: &[String]) -> (Value, i32) {
    if args.first().map(String::as_str) != Some("auth") {
        return ok_reply(
            "project help",
            json!({
                "usage": [
                    "xdesign project auth init (--owner REG_FILE | --token xdreg1:...) [--store-root PATH]",
                    "xdesign project auth disable [--reason TEXT] [--store-root PATH]",
                    "xdesign project auth status [--store-root PATH | --remote URL | --target NAME]",
                ]
            }),
        );
    }
    let sub = args.get(1).map(String::as_str).unwrap_or("status");
    match sub {
        "init" => match run_project_auth_init(&args[2..]) {
            Ok(data) => ok_reply("project auth init", data),
            Err(err) => err_reply("project auth init", err),
        },
        "disable" => match run_project_auth_disable(&args[2..]) {
            Ok(data) => ok_reply("project auth disable", data),
            Err(err) => err_reply("project auth disable", err),
        },
        "status" => match run_project_auth_status(&args[2..]) {
            Ok(data) => ok_reply("project auth status", data),
            Err(err) => err_reply("project auth status", err),
        },
        _ => err_reply(
            "project auth",
            AuthError::invalid_input("expected 'init', 'disable', or 'status' after 'project auth'"),
        ),
    }
}

fn load_registration_from_args(args: &[String], file_flag: &str) -> Result<IdentityRegistration, AuthError> {
    let file = opt_value(args, file_flag)?;
    let token = opt_value(args, "--token")?;
    match (file, token) {
        (Some(_), Some(_)) => Err(AuthError::invalid_input(format!(
            "pass either {file_flag} or --token, not both"
        ))),
        (Some(path), None) => IdentityRegistration::load_from_file(Path::new(&path)),
        (None, Some(tok)) => IdentityRegistration::from_token(&tok),
        (None, None) => Err(AuthError::invalid_input(format!(
            "missing {file_flag} or --token"
        ))),
    }
}

fn run_project_auth_init(args: &[String]) -> Result<Value, AuthError> {
    let store_root_flag = opt_value(args, "--store-root")?;
    let registration = if opt_value(args, "--owner")?.is_some() || opt_value(args, "--token")?.is_some() {
        load_registration_from_args(args, "--owner")?
    } else {
        // Convenience: if no --owner/--token is given, bootstrap using the caller's active local identity.
        let dir = default_identity_dir()?;
        let active = load_private_identity(&dir, opt_value(args, "--key")?.as_deref())?;
        active.build_registration()?
    };
    let store = open_local_store(store_root_flag.as_deref(), true)?;
    let payload_bytes = serde_json::to_vec(&json!({
        "owner_key_id": registration.key_id,
        "owner_handle": registration.handle,
    }))
    .map_err(|e| AuthError::io_error(e.to_string()))?;

    // If the caller holds the owner's private key locally, produce a full
    // store-bound SignedEnvelope; otherwise fall back to the verified
    // proof-of-possession self-signature inside `owner_registration`.
    let bootstrap_envelope = default_identity_dir()
        .ok()
        .and_then(|dir| load_private_identity(&dir, Some(&registration.key_id)).ok())
        .and_then(|priv_id| {
            sign_envelope(
                &priv_id,
                store.store_id(),
                "auth.init",
                &registration.key_id,
                Some(0),
                &payload_bytes,
            )
            .ok()
        });

    let (registry, audit) = bootstrap_auth(&store, &registration, bootstrap_envelope.as_ref())?;
    let status = auth_status(&store)?;
    Ok(json!({
        "status": status,
        "owner": registry.keys.first(),
        "audit_seq": audit.seq,
        "entry_sha256": audit.entry_sha256,
    }))
}

fn run_project_auth_disable(args: &[String]) -> Result<Value, AuthError> {
    let store_root_flag = opt_value(args, "--store-root")?;
    let reason = opt_value(args, "--reason")?;
    let store = open_local_store(store_root_flag.as_deref(), false)?;
    let (registry_revision, registry) = disable_auth(&store, reason.as_deref())?;
    let status = auth_status(&store)?;
    Ok(json!({
        "status": status,
        "registry_revision": registry_revision,
        "change": registry.change,
    }))
}

fn run_project_auth_status(args: &[String]) -> Result<Value, AuthError> {
    let (remote, _, store_root) = resolve_connection(args)?;
    if let Some(url) = remote {
        return get_json(&url, "/api/auth/status");
    }
    let store = open_local_store(store_root.as_deref(), false)?;
    let status = auth_status(&store)?;
    serde_json::to_value(status).map_err(|e| AuthError::store_error(e.to_string()))
}

// ---------------------------------------------------------------------------
// `xdesign key add|list|revoke`
// ---------------------------------------------------------------------------

pub fn dispatch_key(args: &[String]) -> (Value, i32) {
    let sub = args.first().map(String::as_str).unwrap_or("help");
    match sub {
        "add" => match run_key_add(&args[1..]) {
            Ok(data) => ok_reply("key add", data),
            Err(err) => err_reply("key add", err),
        },
        "list" => match run_key_list(&args[1..]) {
            Ok(data) => ok_reply("key list", data),
            Err(err) => err_reply("key list", err),
        },
        "revoke" => match run_key_revoke(&args[1..]) {
            Ok(data) => ok_reply("key revoke", data),
            Err(err) => err_reply("key revoke", err),
        },
        _ => ok_reply(
            "key help",
            json!({
                "usage": [
                    "xdesign key add (--file REG_FILE | --token xdreg1:...) [--role owner|member] [--key SIGNER_KEY_ID] [--remote URL | --target NAME | --store-root PATH]",
                    "xdesign key list [--remote URL | --target NAME | --store-root PATH]",
                    "xdesign key revoke KEY_ID [--reason TEXT] [--key SIGNER_KEY_ID] [--remote URL | --target NAME | --store-root PATH]",
                ]
            }),
        ),
    }
}

fn run_key_add(args: &[String]) -> Result<Value, AuthError> {
    let registration = load_registration_from_args(args, "--file")?;
    let role = match opt_value(args, "--role")? {
        Some(raw) => Role::parse(&raw)?,
        None => Role::Member,
    };
    let (remote, key_override, store_root) = resolve_connection(args)?;
    if let Some(url) = remote {
        let body = json!({
            "registration": registration,
            "role": role,
        });
        return post_signed_json(
            &url,
            "/api/auth/keys",
            "key.add",
            &registration.key_id,
            None,
            &body,
            key_override.as_deref(),
            false,
        );
    }
    let store = open_local_store(store_root.as_deref(), false)?;
    let dir = default_identity_dir()?;
    let signer_id = load_private_identity(&dir, key_override.as_deref())?;
    let payload_bytes = serde_json::to_vec(&json!({
        "registration": registration,
        "role": role,
    }))
    .map_err(|e| AuthError::io_error(e.to_string()))?;
    let envelope = sign_envelope(
        &signer_id,
        store.store_id(),
        "key.add",
        &registration.key_id,
        None,
        &payload_bytes,
    )?;
    let (added, audit) = add_key(&store, &registration, role, &envelope, &payload_bytes)?;
    Ok(json!({
        "key": added,
        "audit_seq": audit.seq,
        "signed_by": {
            "handle": audit.actor_handle,
            "key_id": audit.envelope.key_id,
            "role": audit.role,
        }
    }))
}

fn run_key_list(args: &[String]) -> Result<Value, AuthError> {
    let (remote, _, store_root) = resolve_connection(args)?;
    if let Some(url) = remote {
        return get_json(&url, "/api/auth/keys");
    }
    let store = open_local_store(store_root.as_deref(), false)?;
    let (mode, keys) = list_keys(&store)?;
    Ok(json!({
        "auth_mode": mode,
        "store_id": store.store_id(),
        "keys": keys,
    }))
}

fn run_key_revoke(args: &[String]) -> Result<Value, AuthError> {
    let target_key_id = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| AuthError::invalid_input("usage: xdesign key revoke KEY_ID [--reason TEXT]"))?;
    let reason = opt_value(args, "--reason")?;
    let (remote, key_override, store_root) = resolve_connection(args)?;
    if let Some(url) = remote {
        let body = json!({
            "key_id": target_key_id,
            "reason": reason,
        });
        return post_signed_json(
            &url,
            "/api/auth/keys/revoke",
            "key.revoke",
            target_key_id,
            None,
            &body,
            key_override.as_deref(),
            false,
        );
    }
    let store = open_local_store(store_root.as_deref(), false)?;
    let dir = default_identity_dir()?;
    let signer_id = load_private_identity(&dir, key_override.as_deref())?;
    let payload_bytes = serde_json::to_vec(&json!({
        "key_id": target_key_id,
        "reason": reason,
    }))
    .map_err(|e| AuthError::io_error(e.to_string()))?;
    let envelope = sign_envelope(
        &signer_id,
        store.store_id(),
        "key.revoke",
        target_key_id,
        None,
        &payload_bytes,
    )?;
    let (revoked, audit) = revoke_key(
        &store,
        target_key_id,
        reason.as_deref(),
        &envelope,
        &payload_bytes,
    )?;
    Ok(json!({
        "key": revoked,
        "audit_seq": audit.seq,
        "signed_by": {
            "handle": audit.actor_handle,
            "key_id": audit.envelope.key_id,
            "role": audit.role,
        }
    }))
}

// ---------------------------------------------------------------------------
// `xdesign audit list|verify`
// ---------------------------------------------------------------------------

pub fn dispatch_audit(args: &[String]) -> (Value, i32) {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => match run_audit_list(&args[1..]) {
            Ok(data) => ok_reply("audit list", data),
            Err(err) => err_reply("audit list", err),
        },
        "verify" => match run_audit_verify(&args[1..]) {
            Ok((data, verified)) => {
                let (mut reply, _) = ok_reply("audit verify", data);
                let exit = if verified { 0 } else { 1 };
                if !verified {
                    reply["ok"] = Value::Bool(false);
                }
                (reply, exit)
            }
            Err(err) => err_reply("audit verify", err),
        },
        _ => err_reply(
            "audit",
            AuthError::invalid_input("expected 'list' or 'verify' after 'audit'"),
        ),
    }
}

fn run_audit_list(args: &[String]) -> Result<Value, AuthError> {
    let limit = match opt_value(args, "--limit")? {
        Some(raw) => Some(
            raw.parse::<usize>()
                .map_err(|_| AuthError::invalid_input("invalid --limit"))?,
        ),
        None => Some(50),
    };
    let (remote, _, store_root) = resolve_connection(args)?;
    if let Some(url) = remote {
        let path = match limit {
            Some(n) => format!("/api/auth/audit?limit={n}"),
            None => "/api/auth/audit".to_owned(),
        };
        return get_json(&url, &path);
    }
    let store = open_local_store(store_root.as_deref(), false)?;
    let mode = auth_mode(&store)?;
    let entries = list_audit_entries(&store, limit)?;
    Ok(json!({
        "auth_mode": mode,
        "store_id": store.store_id(),
        "entries": entries,
    }))
}

fn run_audit_verify(args: &[String]) -> Result<(Value, bool), AuthError> {
    let (remote, _, store_root) = resolve_connection(args)?;
    if let Some(url) = remote {
        let data = get_json(&url, "/api/auth/audit?limit=1")?;
        let verified = data
            .get("verified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return Ok((data, verified));
    }
    let store = open_local_store(store_root.as_deref(), false)?;
    let report = verify_audit_chain(&store)?;
    let verified = report.verified;
    let val = serde_json::to_value(report).map_err(|e| AuthError::store_error(e.to_string()))?;
    Ok((val, verified))
}

// ---------------------------------------------------------------------------
// `xdesign target set|list|use|rm`
// ---------------------------------------------------------------------------

pub fn dispatch_target(args: &[String]) -> (Value, i32) {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "set" => match run_target_set(&args[1..]) {
            Ok(data) => ok_reply("target set", data),
            Err(err) => err_reply("target set", err),
        },
        "list" => match run_target_list() {
            Ok(data) => ok_reply("target list", data),
            Err(err) => err_reply("target list", err),
        },
        "use" => match run_target_use(&args[1..]) {
            Ok(data) => ok_reply("target use", data),
            Err(err) => err_reply("target use", err),
        },
        "rm" => match run_target_rm(&args[1..]) {
            Ok(data) => ok_reply("target rm", data),
            Err(err) => err_reply("target rm", err),
        },
        _ => ok_reply(
            "target help",
            json!({
                "usage": [
                    "xdesign target set NAME --url http://127.0.0.1:7788 [--key KEY_ID] [--default]",
                    "xdesign target list",
                    "xdesign target use NAME",
                    "xdesign target rm NAME",
                ]
            }),
        ),
    }
}

fn run_target_set(args: &[String]) -> Result<Value, AuthError> {
    let name = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| AuthError::invalid_input("usage: xdesign target set NAME --url http://..."))?;
    let url = opt_value(args, "--url")?
        .ok_or_else(|| AuthError::invalid_input("missing --url"))?;
    let key = opt_value(args, "--key")?;
    let make_default = has_flag(args, "--default");
    let path = default_targets_path()?;
    let cfg = set_target(&path, name, &url, key, make_default)?;
    Ok(json!({
        "targets_file": path.to_string_lossy(),
        "config": cfg,
    }))
}

fn run_target_list() -> Result<Value, AuthError> {
    let path = default_targets_path()?;
    let cfg = load_targets(&path)?;
    Ok(json!({
        "targets_file": path.to_string_lossy(),
        "config": cfg,
    }))
}

fn run_target_use(args: &[String]) -> Result<Value, AuthError> {
    let name = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| AuthError::invalid_input("usage: xdesign target use NAME"))?;
    let path = default_targets_path()?;
    let cfg = use_target(&path, name)?;
    Ok(json!({ "config": cfg }))
}

fn run_target_rm(args: &[String]) -> Result<Value, AuthError> {
    let name = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .ok_or_else(|| AuthError::invalid_input("usage: xdesign target rm NAME"))?;
    let path = default_targets_path()?;
    let cfg = remove_target(&path, name)?;
    Ok(json!({ "config": cfg }))
}

// ---------------------------------------------------------------------------
// `xdesign whoami`
// ---------------------------------------------------------------------------

pub fn dispatch_whoami(args: &[String]) -> (Value, i32) {
    match run_whoami(args) {
        Ok(data) => ok_reply("whoami", data),
        Err(err) => err_reply("whoami", err),
    }
}

fn run_whoami(args: &[String]) -> Result<Value, AuthError> {
    let (remote, key_override, store_root) = resolve_connection(args)?;
    if let Some(url) = remote {
        return post_signed_json(
            &url,
            "/api/auth/whoami",
            "auth.whoami",
            "project",
            None,
            &json!({}),
            key_override.as_deref(),
            false,
        );
    }
    let dir = default_identity_dir()?;
    let identity = load_private_identity(&dir, key_override.as_deref())?;
    let store = open_local_store(store_root.as_deref(), false)?;
    let mode = auth_mode(&store)?;
    if mode == AuthMode::LocalUnsigned {
        return Ok(json!({
            "verified": false,
            "auth_mode": mode,
            "store_id": store.store_id(),
            "local_identity": {
                "key_id": identity.key_id,
                "handle": identity.handle,
                "display_name": identity.display_name,
                "principal_kind": identity.principal_kind,
                "alg": identity.alg,
            },
            "note": "Project is in local_unsigned mode; run 'xdesign project auth init' to enable signed writes.",
        }));
    }
    let payload = b"{}";
    let envelope = sign_envelope(
        &identity,
        store.store_id(),
        "auth.whoami",
        "project",
        None,
        payload,
    )?;
    let verified = verify_envelope(
        &store,
        &envelope,
        "auth.whoami",
        "project",
        payload,
        Role::Member,
        false,
    )?;
    Ok(json!({
        "verified": true,
        "auth_mode": mode,
        "store_id": store.store_id(),
        "key_id": verified.key.key_id,
        "handle": verified.key.handle,
        "display_name": verified.key.display_name,
        "device": verified.key.device,
        "principal_kind": verified.key.principal_kind,
        "role": verified.key.role,
        "status": verified.key.status,
        "alg": verified.key.alg,
    }))
}

// ---------------------------------------------------------------------------
// Direct-CLI local write guard (used by stage_cli / checkpoint CLI)
// ---------------------------------------------------------------------------

pub const GATEWAY_TOKEN_ENV: &str = "XDESIGN_AUTH_GATEWAY_TOKEN_PATH";

/// When `xdesign web` verifies an external caller's Ed25519 signature and
/// spawns a child `xdesign` subprocess, it places a short-lived `0600` token
/// file owned by the same UID and points `XDESIGN_AUTH_GATEWAY_TOKEN_PATH` to
/// it so the child knows the parent gateway will commit the caller's audit
/// record. External users cannot forge this because they cannot write a `0600`
/// file owned by the server UID inside the project root.
pub fn gateway_verified_active() -> bool {
    let Ok(path_str) = env::var(GATEWAY_TOKEN_ENV) else {
        return false;
    };
    let path = PathBuf::from(&path_str);
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let eff = unsafe { libc::geteuid() };
        if meta.uid() != eff || (meta.permissions().mode() & 0o777) != 0o600 {
            return false;
        }
    }
    true
}

/// Verify and sign a direct local CLI write against an already-open `RsStore`
/// if the project is in `signed_required` mode.
pub fn prepare_local_store_signature(
    store: &RsStore,
    action: &str,
    target: &str,
    payload_bytes: &[u8],
    required_role: Role,
    requires_human_principal: bool,
) -> Result<Option<VerifiedSigner>, AuthError> {
    if gateway_verified_active() {
        return Ok(None);
    }
    if auth_mode(store)? != AuthMode::SignedRequired {
        return Ok(None);
    }
    let dir = default_identity_dir()?;
    let identity = load_private_identity(&dir, None)?;
    let envelope = sign_envelope(
        &identity,
        store.store_id(),
        action,
        target,
        None,
        payload_bytes,
    )?;
    let signer = verify_envelope(
        store,
        &envelope,
        action,
        target,
        payload_bytes,
        required_role,
        true,
    )?;
    if requires_human_principal && signer.key.principal_kind != PrincipalKind::Human {
        return Err(AuthError::human_authority_required(format!(
            "human semantic judgment requires a 'human' registered key, but '{}' ({}) is registered as 'agent'",
            signer.key.key_id, signer.key.handle
        )));
    }
    Ok(Some(signer))
}

pub fn commit_local_store_audit(
    store: &RsStore,
    signer: &VerifiedSigner,
    outcome: &str,
    result_summary: Value,
) -> Result<u64, AuthError> {
    let entry = record_audit_entry(store, signer, outcome, result_summary)?;
    Ok(entry.seq)
}

/// Verify and sign a direct local CLI write by opening `store_root` if it
/// exists and is in `signed_required` mode.
pub fn prepare_local_write_signature(
    store_root: &Path,
    action: &str,
    target: &str,
    payload_bytes: &[u8],
    required_role: Role,
    requires_human_principal: bool,
) -> Result<Option<(SignedEnvelope, VerifiedSigner)>, AuthError> {
    if gateway_verified_active() || !store_root.join("store.db").is_file() {
        return Ok(None);
    }
    let store = RsStore::open(store_root).map_err(|e| AuthError::store_error(e.to_string()))?;
    let Some(signer) = prepare_local_store_signature(
        &store,
        action,
        target,
        payload_bytes,
        required_role,
        requires_human_principal,
    )?
    else {
        return Ok(None);
    };
    let env = signer.envelope.clone();
    Ok(Some((env, signer)))
}

pub fn commit_local_write_audit(
    store_root: &Path,
    signer: &VerifiedSigner,
    outcome: &str,
    result_summary: Value,
) -> Result<u64, AuthError> {
    let store = RsStore::open(store_root).map_err(|e| AuthError::store_error(e.to_string()))?;
    commit_local_store_audit(&store, signer, outcome, result_summary)
}

// ---------------------------------------------------------------------------
// Remote forwarding helpers for `init`, `next`, `check`, and `checkpoint`
// ---------------------------------------------------------------------------

pub fn has_remote_selector(args: &[String]) -> Result<Option<(String, Option<String>)>, AuthError> {
    let remote_flag = opt_value(args, "--remote")?;
    let target_flag = opt_value(args, "--target")?;
    let key_flag = opt_value(args, "--key")?;
    match resolve_remote(remote_flag.as_deref(), target_flag.as_deref())? {
        Some((url, target_key)) => Ok(Some((url, key_flag.or(target_key)))),
        None => Ok(None),
    }
}

pub fn dispatch_remote_stage(
    args: &[String],
    base_url: &str,
    key_override: Option<&str>,
) -> (Value, i32) {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let res: Result<(Value, i32), AuthError> = match sub {
        "next" => (|| {
            let wish_id = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .ok_or_else(|| AuthError::invalid_input("missing wish ID"))?;
            let data = get_json(base_url, &format!("/api/wishes/{wish_id}/work"))?;
            let unwrapped = data.get("response").cloned().unwrap_or(data);
            Ok((unwrapped, 0))
        })(),
        "init" => (|| {
            let wish_id = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .ok_or_else(|| AuthError::invalid_input("missing wish ID"))?;
            let flow_id = opt_value(args, "--flow")?
                .ok_or_else(|| AuthError::invalid_input("missing --flow"))?;
            let title = opt_value(args, "--title")?.unwrap_or_else(|| wish_id.clone());
            let description = opt_value(args, "--description")?;
            let wish_sysml = match opt_value(args, "--wish")? {
                Some(path) => Some(std::fs::read_to_string(&path).map_err(|e| {
                    AuthError::io_error(format!("cannot read wish file {path}: {e}"))
                })?),
                None => None,
            };
            let (checks, stage_checks) = match opt_value(args, "--checks")? {
                Some(path) => {
                    let raw = std::fs::read_to_string(&path).map_err(|e| {
                        AuthError::io_error(format!("cannot read checks file {path}: {e}"))
                    })?;
                    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
                        AuthError::invalid_input(format!("invalid checks JSON {path}: {e}"))
                    })?;
                    (
                        parsed.get("checks").cloned(),
                        parsed.get("stage_checks").cloned(),
                    )
                }
                None => (None, None),
            };
            let mut body = json!({
                "wish_id": wish_id,
                "title": title,
                "flow_id": flow_id,
            });
            if let Some(desc) = description {
                body["description"] = Value::String(desc);
            }
            if let Some(sysml) = wish_sysml {
                body["wish_sysml"] = Value::String(sysml);
            }
            if let Some(c) = checks {
                body["checks"] = c;
            }
            if let Some(sc) = stage_checks {
                body["stage_checks"] = sc;
            }
            let data = post_json_maybe_signed(
                base_url,
                "/api/wishes",
                "wish.init",
                wish_id,
                None,
                &body,
                key_override,
                true,
            )?;
            Ok((data, 0))
        })(),
        "check" => (|| {
            let wish_id = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .ok_or_else(|| AuthError::invalid_input("missing wish ID"))?;
            let body = match opt_value(args, "--result")? {
                Some(path) => {
                    let raw = std::fs::read_to_string(&path).map_err(|e| {
                        AuthError::io_error(format!("cannot read result file {path}: {e}"))
                    })?;
                    serde_json::from_str::<Value>(&raw).map_err(|e| {
                        AuthError::invalid_input(format!("invalid result JSON {path}: {e}"))
                    })?
                }
                None => json!({}),
            };
            let data = post_json_maybe_signed(
                base_url,
                &format!("/api/wishes/{wish_id}/check"),
                "wish.check",
                wish_id,
                None,
                &body,
                key_override,
                true,
            )?;
            let blocked = data.get("exit_code").and_then(Value::as_i64) == Some(1)
                || data
                    .get("response")
                    .and_then(|c| c.get("advance"))
                    .and_then(Value::as_str)
                    == Some("remain_blocked");
            Ok((data, if blocked { 1 } else { 0 }))
        })(),
        _ => Err(AuthError::invalid_input(format!(
            "remote mode is supported for init, next, and check (got '{sub}')"
        ))),
    };
    match res {
        Ok(pair) => pair,
        Err(err) => err_reply(&format!("remote {sub}"), err),
    }
}

pub fn dispatch_remote_checkpoint(
    args: &[String],
    base_url: &str,
    key_override: Option<&str>,
) -> (Value, i32) {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let res: Result<Value, AuthError> = match sub {
        "list" => get_json(base_url, "/api/checkpoints"),
        "show" => (|| {
            let id = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .ok_or_else(|| AuthError::invalid_input("missing checkpoint ID"))?;
            get_json(base_url, &format!("/api/checkpoints/{id}"))
        })(),
        "save" => (|| {
            let req_path = opt_value(args, "--request")?
                .ok_or_else(|| AuthError::invalid_input("missing --request FILE"))?;
            let raw = std::fs::read_to_string(&req_path).map_err(|e| {
                AuthError::io_error(format!("cannot read request file {req_path}: {e}"))
            })?;
            let body: Value = serde_json::from_str(&raw).map_err(|e| {
                AuthError::invalid_input(format!("invalid checkpoint request JSON: {e}"))
            })?;
            let target = body
                .get("checkpoint_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AuthError::invalid_input("checkpoint request JSON must contain checkpoint_id")
                })?;
            post_json_maybe_signed(
                base_url,
                "/api/checkpoints",
                "checkpoint.save",
                target,
                None,
                &body,
                key_override,
                false,
            )
        })(),
        _ => Err(AuthError::invalid_input(
            "expected list, show, or save after 'checkpoint'",
        )),
    };
    match res {
        Ok(data) => (data, 0),
        Err(err) => err_reply(&format!("remote checkpoint {sub}"), err),
    }
}

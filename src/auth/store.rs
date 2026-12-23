//! Operational-store persistence for project authentication policy, registered
//! public keys, anti-replay verification, and hash-chained signed audit logs.
//!
//! State is stored natively inside `RsStore` as two reserved append-only items
//! (`auth-registry` and `auth-audit`) so existing `schema_version = 1`
//! databases, `store doctor`, and store migration remain 100% compatible.

use super::crypto::{canonical_json_bytes, sha256_hex};
use super::envelope::SignedEnvelope;
use super::identity::IdentityRegistration;
use super::{
    max_clock_skew_secs, now_unix_secs, now_utc_rfc3339, AuthError, AuthMode, KeyStatus,
    PrincipalKind, Role, AUDIT_ITEM_ID, AUDIT_ITEM_KIND, AUTH_SCHEMA_VERSION, REGISTRY_ITEM_ID,
    REGISTRY_ITEM_KIND, SUPPORTED_ALGORITHMS,
};
use crate::storage::{RsOperationOutcome, RsSaveRequest, RsStore, RsStoreError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredKey {
    pub key_id: String,
    pub alg: String,
    pub handle: String,
    pub display_name: String,
    pub device: String,
    pub principal_kind: PrincipalKind,
    pub role: Role,
    pub public_key: String,
    pub status: KeyStatus,
    pub added_at: String,
    pub added_by_key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_by_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryChange {
    pub action: String,
    pub target_key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthRegistryState {
    pub schema_version: u32,
    pub auth_mode: AuthMode,
    pub keys: Vec<RegisteredKey>,
    pub change: RegistryChange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<SignedEnvelope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthAuditEntry {
    pub schema_version: u32,
    pub seq: u64,
    pub prev_entry_sha256: String,
    pub entry_sha256: String,
    pub store_id: String,
    pub action: String,
    pub target: String,
    pub actor_handle: String,
    pub display_name: String,
    pub principal_kind: PrincipalKind,
    pub role: Role,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub result_summary: Value,
    pub envelope: SignedEnvelope,
}

impl AuthAuditEntry {
    pub fn compute_entry_sha256(&self) -> Result<String, AuthError> {
        let bytes = canonical_json_bytes(&json!({
            "schema_version": self.schema_version,
            "seq": self.seq,
            "prev_entry_sha256": self.prev_entry_sha256,
            "store_id": self.store_id,
            "action": self.action,
            "target": self.target,
            "actor_handle": self.actor_handle,
            "display_name": self.display_name,
            "principal_kind": self.principal_kind,
            "role": self.role,
            "outcome": self.outcome,
            "result_summary": self.result_summary,
            "envelope": self.envelope,
        }))?;
        Ok(sha256_hex(&bytes))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedSigner {
    pub key: RegisteredKey,
    pub envelope: SignedEnvelope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthStatusReport {
    pub auth_mode: AuthMode,
    pub recorded_auth_mode: AuthMode,
    pub signature_enforcement: bool,
    pub store_id: String,
    pub registry_revision: u64,
    pub active_key_count: usize,
    pub total_key_count: usize,
    pub audit_count: u64,
    pub head_audit_sha256: String,
    pub supported_algorithms: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditFinding {
    pub scope: String,
    pub revision: u64,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditVerificationReport {
    pub auth_mode: AuthMode,
    pub store_id: String,
    pub verified: bool,
    pub registry_revisions: usize,
    pub audit_entries: usize,
    pub findings: Vec<AuditFinding>,
}

fn map_store_error(err: RsStoreError) -> AuthError {
    AuthError::store_error(err.to_string())
}

fn to_metadata_map<T: Serialize>(value: &T) -> Result<Map<String, Value>, AuthError> {
    match serde_json::to_value(value)
        .map_err(|e| AuthError::store_error(format!("cannot serialize auth metadata: {e}")))?
    {
        Value::Object(map) => Ok(map),
        _ => Err(AuthError::store_error("auth metadata must be a JSON object")),
    }
}

fn parse_registry_state(metadata: &Map<String, Value>) -> Result<AuthRegistryState, AuthError> {
    serde_json::from_value(Value::Object(metadata.clone()))
        .map_err(|e| AuthError::store_error(format!("corrupt auth-registry revision: {e}")))
}

fn parse_audit_entry(metadata: &Map<String, Value>) -> Result<AuthAuditEntry, AuthError> {
    serde_json::from_value(Value::Object(metadata.clone()))
        .map_err(|e| AuthError::store_error(format!("corrupt auth-audit revision: {e}")))
}

pub fn load_registry(store: &RsStore) -> Result<Option<(u64, AuthRegistryState)>, AuthError> {
    match store.get(REGISTRY_ITEM_ID, None) {
        Ok(rev) => Ok(Some((rev.revision, parse_registry_state(&rev.metadata)?))),
        Err(RsStoreError::NotFound(_)) => Ok(None),
        Err(other) => Err(map_store_error(other)),
    }
}

pub fn recorded_auth_mode(store: &RsStore) -> Result<AuthMode, AuthError> {
    Ok(match load_registry(store)? {
        Some((_, state)) => state.auth_mode,
        None => AuthMode::LocalUnsigned,
    })
}

pub fn auth_mode(store: &RsStore) -> Result<AuthMode, AuthError> {
    if !super::signature_enforcement_enabled() {
        return Ok(AuthMode::LocalUnsigned);
    }
    recorded_auth_mode(store)
}

pub fn load_audit_head(store: &RsStore) -> Result<Option<(u64, AuthAuditEntry)>, AuthError> {
    match store.get(AUDIT_ITEM_ID, None) {
        Ok(rev) => Ok(Some((rev.revision, parse_audit_entry(&rev.metadata)?))),
        Err(RsStoreError::NotFound(_)) => Ok(None),
        Err(other) => Err(map_store_error(other)),
    }
}

pub fn list_keys(store: &RsStore) -> Result<(AuthMode, Vec<RegisteredKey>), AuthError> {
    let effective = auth_mode(store)?;
    match load_registry(store)? {
        Some((_, state)) => Ok((effective, state.keys)),
        None => Ok((effective, Vec::new())),
    }
}

pub fn list_audit_entries(
    store: &RsStore,
    limit: Option<usize>,
) -> Result<Vec<AuthAuditEntry>, AuthError> {
    let history = match store.history(AUDIT_ITEM_ID) {
        Ok(revs) => revs,
        Err(RsStoreError::NotFound(_)) => return Ok(Vec::new()),
        Err(other) => return Err(map_store_error(other)),
    };
    let mut entries = Vec::with_capacity(history.len());
    for rev in history {
        entries.push(parse_audit_entry(&rev.metadata)?);
    }
    entries.reverse(); // newest first
    if let Some(max) = limit {
        entries.truncate(max);
    }
    Ok(entries)
}

pub fn auth_status(store: &RsStore) -> Result<AuthStatusReport, AuthError> {
    let (recorded_mode, registry_revision, keys) = match load_registry(store)? {
        Some((rev, state)) => (state.auth_mode, rev, state.keys),
        None => (AuthMode::LocalUnsigned, 0, Vec::new()),
    };
    let signature_enforcement = super::signature_enforcement_enabled();
    let effective_mode = if signature_enforcement {
        recorded_mode
    } else {
        AuthMode::LocalUnsigned
    };
    let active_key_count = keys
        .iter()
        .filter(|k| k.status == KeyStatus::Active)
        .count();
    let (audit_count, head_audit_sha256) = match load_audit_head(store)? {
        Some((rev, entry)) => (rev, entry.entry_sha256),
        None => (0, GENESIS_HASH.to_owned()),
    };
    Ok(AuthStatusReport {
        auth_mode: effective_mode,
        recorded_auth_mode: recorded_mode,
        signature_enforcement,
        store_id: store.store_id().to_owned(),
        registry_revision,
        active_key_count,
        total_key_count: keys.len(),
        audit_count,
        head_audit_sha256,
        supported_algorithms: SUPPORTED_ALGORITHMS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    })
}

fn nonce_operation_id(nonce: &str) -> String {
    format!("auth-nonce-{nonce}")
}

fn ensure_nonce_unused(store: &RsStore, nonce: &str) -> Result<(), AuthError> {
    let op_id = nonce_operation_id(nonce);
    match store.outcome(&op_id) {
        Ok(_) => Err(AuthError::replay_detected(format!(
            "signed request nonce '{nonce}' has already been used"
        ))),
        Err(RsStoreError::NotFound(_)) => Ok(()),
        Err(other) => Err(map_store_error(other)),
    }
}

/// Verify an incoming `SignedEnvelope` against this project's `auth-registry`
/// without mutating the store. Checks store_id binding, action/target binding,
/// payload digest, freshness window, nonce replay, registered key status, role
/// authorization, and strict Ed25519 signature verification.
pub fn verify_envelope(
    store: &RsStore,
    envelope: &SignedEnvelope,
    expected_action: &str,
    expected_target: &str,
    payload_bytes: &[u8],
    required_role: Role,
    check_replay: bool,
) -> Result<VerifiedSigner, AuthError> {
    envelope.validate_structure()?;
    if envelope.store_id != store.store_id() {
        return Err(AuthError::store_mismatch(format!(
            "envelope store_id '{}' does not match project store_id '{}'",
            envelope.store_id,
            store.store_id()
        )));
    }
    if envelope.action != expected_action {
        return Err(AuthError::invalid_signature(format!(
            "envelope action '{}' does not match expected action '{expected_action}'",
            envelope.action
        )));
    }
    if envelope.target != expected_target {
        return Err(AuthError::invalid_signature(format!(
            "envelope target '{}' does not match expected target '{expected_target}'",
            envelope.target
        )));
    }
    let actual_digest = sha256_hex(payload_bytes);
    if envelope.payload_sha256 != actual_digest {
        return Err(AuthError::invalid_signature(
            "request payload SHA-256 does not match signed envelope payload_sha256",
        ));
    }
    envelope.verify_freshness(now_unix_secs(), max_clock_skew_secs())?;
    if check_replay {
        ensure_nonce_unused(store, &envelope.nonce)?;
    }

    let Some((_, registry)) = load_registry(store)? else {
        return Err(AuthError::auth_required(
            "project authentication is not initialized; run 'xdesign project auth init --owner <reg.json>'",
        ));
    };
    let key = registry
        .keys
        .iter()
        .find(|k| k.key_id == envelope.key_id)
        .ok_or_else(|| AuthError::key_unregistered(&envelope.key_id))?
        .clone();
    if key.status != KeyStatus::Active {
        return Err(AuthError::key_revoked(&key.key_id));
    }
    if key.alg != envelope.alg {
        return Err(AuthError::invalid_signature(
            "envelope algorithm does not match registered key algorithm",
        ));
    }
    if required_role == Role::Owner && !key.role.can_manage_keys() {
        return Err(AuthError::insufficient_role(format!(
            "action '{expected_action}' requires role 'owner', but key '{}' ({}) has role '{}'",
            key.key_id,
            key.handle,
            key.role.as_str()
        )));
    }
    envelope.verify_signature(&key.public_key)?;
    Ok(VerifiedSigner {
        key,
        envelope: envelope.clone(),
    })
}

/// Append a verified signed mutation to the hash-chained `auth-audit` item and
/// atomically consume the envelope's nonce as the `operations.operation_id`.
pub fn record_audit_entry(
    store: &RsStore,
    signer: &VerifiedSigner,
    outcome: &str,
    result_summary: Value,
) -> Result<AuthAuditEntry, AuthError> {
    let (expected_revision, prev_hash) = match load_audit_head(store)? {
        Some((rev, head)) => (rev, head.entry_sha256),
        None => (0, GENESIS_HASH.to_owned()),
    };
    let seq = expected_revision + 1;
    let mut entry = AuthAuditEntry {
        schema_version: AUTH_SCHEMA_VERSION,
        seq,
        prev_entry_sha256: prev_hash,
        entry_sha256: String::new(),
        store_id: store.store_id().to_owned(),
        action: signer.envelope.action.clone(),
        target: signer.envelope.target.clone(),
        actor_handle: signer.key.handle.clone(),
        display_name: signer.key.display_name.clone(),
        principal_kind: signer.key.principal_kind,
        role: signer.key.role,
        outcome: outcome.to_owned(),
        result_summary,
        envelope: signer.envelope.clone(),
    };
    entry.entry_sha256 = entry.compute_entry_sha256()?;
    let request = RsSaveRequest {
        schema_version: 1,
        operation_id: nonce_operation_id(&signer.envelope.nonce),
        item_id: AUDIT_ITEM_ID.into(),
        kind: AUDIT_ITEM_KIND.into(),
        expected_revision,
        metadata: to_metadata_map(&entry)?,
        materials: Vec::new(),
        result: json!({
            "seq": seq,
            "action": entry.action,
            "key_id": signer.key.key_id,
            "entry_sha256": entry.entry_sha256,
        }),
    };
    let anchor = store.root().parent().unwrap_or_else(|| store.root());
    let receipt = store.save(anchor, &request).map_err(|err| match err {
        RsStoreError::OperationMismatch { .. } => {
            AuthError::replay_detected("signed request nonce has already been used")
        }
        other => map_store_error(other),
    })?;
    if receipt.outcome != RsOperationOutcome::Committed {
        return Err(AuthError::conflict(
            "audit_conflict",
            "concurrent write modified the project audit chain; retry with a fresh signed request",
        ));
    }
    Ok(entry)
}

/// Day-0 bootstrap: initialize project authentication with the first owner
/// key. Can only run once when the project is still in `local_unsigned` mode.
pub fn bootstrap_auth(
    store: &RsStore,
    owner_registration: &IdentityRegistration,
    bootstrap_envelope: Option<&SignedEnvelope>,
) -> Result<(AuthRegistryState, AuthAuditEntry), AuthError> {
    owner_registration.verify()?;
    if load_registry(store)?.is_some() {
        return Err(AuthError::conflict(
            "auth_already_initialized",
            "project authentication is already initialized; use 'xdesign key add' signed by an existing owner",
        ));
    }
    let now = now_utc_rfc3339();
    let owner_key = RegisteredKey {
        key_id: owner_registration.key_id.clone(),
        alg: owner_registration.alg.clone(),
        handle: owner_registration.handle.clone(),
        display_name: owner_registration.display_name.clone(),
        device: owner_registration.device.clone(),
        principal_kind: owner_registration.principal_kind,
        role: Role::Owner,
        public_key: owner_registration.public_key.clone(),
        status: KeyStatus::Active,
        added_at: now.clone(),
        added_by_key_id: owner_registration.key_id.clone(),
        revoked_at: None,
        revoked_by_key_id: None,
        revoke_reason: None,
    };

    if let Some(env) = bootstrap_envelope {
        env.validate_structure()?;
        if env.store_id != store.store_id() {
            return Err(AuthError::store_mismatch(
                "bootstrap envelope store_id does not match project store",
            ));
        }
        if env.key_id != owner_key.key_id {
            return Err(AuthError::invalid_signature(
                "bootstrap envelope key_id does not match owner registration",
            ));
        }
        env.verify_signature(&owner_key.public_key)?;
    }

    let state = AuthRegistryState {
        schema_version: AUTH_SCHEMA_VERSION,
        auth_mode: AuthMode::SignedRequired,
        keys: vec![owner_key.clone()],
        change: RegistryChange {
            action: "auth.init".into(),
            target_key_id: owner_key.key_id.clone(),
            role: Some(Role::Owner),
            reason: Some("Initial project owner registration".into()),
        },
        envelope: bootstrap_envelope.cloned(),
    };
    let registry_op_id = format!("auth-registry-init-{}", uuid::Uuid::new_v4());
    let save_req = RsSaveRequest {
        schema_version: 1,
        operation_id: registry_op_id,
        item_id: REGISTRY_ITEM_ID.into(),
        kind: REGISTRY_ITEM_KIND.into(),
        expected_revision: 0,
        metadata: to_metadata_map(&state)?,
        materials: Vec::new(),
        result: json!({
            "action": "auth.init",
            "owner_key_id": owner_key.key_id,
        }),
    };
    let anchor = store.root().parent().unwrap_or_else(|| store.root());
    let receipt = store.save(anchor, &save_req).map_err(map_store_error)?;
    if receipt.outcome != RsOperationOutcome::Committed {
        return Err(AuthError::conflict(
            "auth_already_initialized",
            "project authentication was initialized concurrently",
        ));
    }

    let synthetic_or_real_envelope = match bootstrap_envelope {
        Some(env) => env.clone(),
        None => SignedEnvelope {
            format: super::ENVELOPE_FORMAT.into(),
            schema_version: AUTH_SCHEMA_VERSION,
            alg: owner_registration.alg.clone(),
            store_id: store.store_id().to_owned(),
            action: "auth.init".into(),
            target: owner_key.key_id.clone(),
            expected_revision: Some(0),
            nonce: format!("bootstrap-{}", uuid::Uuid::new_v4()),
            signed_at: now,
            payload_sha256: sha256_hex(&canonical_json_bytes(&json!({
                "owner_registration": owner_registration,
            }))?),
            key_id: owner_key.key_id.clone(),
            signature: owner_registration.self_signature.clone(),
        },
    };
    let signer = VerifiedSigner {
        key: owner_key.clone(),
        envelope: synthetic_or_real_envelope,
    };
    let audit = record_audit_entry(
        store,
        &signer,
        "accepted",
        json!({
            "auth_mode": AuthMode::SignedRequired,
            "owner_key_id": owner_key.key_id,
            "owner_handle": owner_key.handle,
        }),
    )?;
    Ok((state, audit))
}

/// Register a new public key under an owner-signed envelope.
pub fn add_key(
    store: &RsStore,
    registration: &IdentityRegistration,
    role: Role,
    envelope: &SignedEnvelope,
    payload_bytes: &[u8],
) -> Result<(RegisteredKey, AuthAuditEntry), AuthError> {
    registration.verify()?;
    let signer = verify_envelope(
        store,
        envelope,
        "key.add",
        &registration.key_id,
        payload_bytes,
        Role::Owner,
        true,
    )?;
    let Some((current_rev, mut registry)) = load_registry(store)? else {
        return Err(AuthError::auth_required(
            "project authentication is not initialized",
        ));
    };
    if let Some(expected) = envelope.expected_revision {
        if expected != current_rev {
            return Err(AuthError::conflict(
                "registry_conflict",
                format!(
                    "auth-registry revision mismatch: expected {expected}, current is {current_rev}"
                ),
            ));
        }
    }
    if registry.keys.iter().any(|k| k.key_id == registration.key_id) {
        return Err(AuthError::conflict(
            "key_exists",
            format!("key '{}' is already present in this project", registration.key_id),
        ));
    }
    let added = RegisteredKey {
        key_id: registration.key_id.clone(),
        alg: registration.alg.clone(),
        handle: registration.handle.clone(),
        display_name: registration.display_name.clone(),
        device: registration.device.clone(),
        principal_kind: registration.principal_kind,
        role,
        public_key: registration.public_key.clone(),
        status: KeyStatus::Active,
        added_at: now_utc_rfc3339(),
        added_by_key_id: signer.key.key_id.clone(),
        revoked_at: None,
        revoked_by_key_id: None,
        revoke_reason: None,
    };
    registry.keys.push(added.clone());
    registry.change = RegistryChange {
        action: "key.add".into(),
        target_key_id: added.key_id.clone(),
        role: Some(role),
        reason: None,
    };
    registry.envelope = Some(envelope.clone());

    let save_req = RsSaveRequest {
        schema_version: 1,
        operation_id: format!("auth-registry-add-{}", envelope.nonce),
        item_id: REGISTRY_ITEM_ID.into(),
        kind: REGISTRY_ITEM_KIND.into(),
        expected_revision: current_rev,
        metadata: to_metadata_map(&registry)?,
        materials: Vec::new(),
        result: json!({
            "action": "key.add",
            "key_id": added.key_id,
            "role": role,
        }),
    };
    let anchor = store.root().parent().unwrap_or_else(|| store.root());
    let receipt = store.save(anchor, &save_req).map_err(map_store_error)?;
    if receipt.outcome != RsOperationOutcome::Committed {
        return Err(AuthError::conflict(
            "registry_conflict",
            "concurrent update modified auth-registry; retry",
        ));
    }
    let audit = record_audit_entry(
        store,
        &signer,
        "accepted",
        json!({
            "added_key_id": added.key_id,
            "added_handle": added.handle,
            "role": role,
            "principal_kind": added.principal_kind,
            "registry_revision": receipt.revision,
        }),
    )?;
    Ok((added, audit))
}

/// Soft-revoke a registered key under an owner-signed envelope while keeping
/// the public key in history so past audit signatures remain verifiable.
pub fn revoke_key(
    store: &RsStore,
    target_key_id: &str,
    reason: Option<&str>,
    envelope: &SignedEnvelope,
    payload_bytes: &[u8],
) -> Result<(RegisteredKey, AuthAuditEntry), AuthError> {
    let signer = verify_envelope(
        store,
        envelope,
        "key.revoke",
        target_key_id,
        payload_bytes,
        Role::Owner,
        true,
    )?;
    let Some((current_rev, mut registry)) = load_registry(store)? else {
        return Err(AuthError::auth_required(
            "project authentication is not initialized",
        ));
    };
    if let Some(expected) = envelope.expected_revision {
        if expected != current_rev {
            return Err(AuthError::conflict(
                "registry_conflict",
                format!(
                    "auth-registry revision mismatch: expected {expected}, current is {current_rev}"
                ),
            ));
        }
    }
    let active_owners = registry
        .keys
        .iter()
        .filter(|k| k.role == Role::Owner && k.status == KeyStatus::Active)
        .count();
    let Some(entry) = registry.keys.iter_mut().find(|k| k.key_id == target_key_id) else {
        return Err(AuthError::new(
            404,
            "key_not_found",
            format!("key '{target_key_id}' is not registered in this project"),
        ));
    };
    if entry.status == KeyStatus::Revoked {
        return Err(AuthError::conflict(
            "key_already_revoked",
            format!("key '{target_key_id}' is already revoked"),
        ));
    }
    if entry.role == Role::Owner && active_owners <= 1 {
        return Err(AuthError::conflict(
            "last_owner_protected",
            "cannot revoke the last active owner key; add another owner key first",
        ));
    }
    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    entry.status = KeyStatus::Revoked;
    entry.revoked_at = Some(now_utc_rfc3339());
    entry.revoked_by_key_id = Some(signer.key.key_id.clone());
    entry.revoke_reason = clean_reason.clone();
    let updated = entry.clone();

    registry.change = RegistryChange {
        action: "key.revoke".into(),
        target_key_id: target_key_id.to_owned(),
        role: Some(updated.role),
        reason: clean_reason.clone(),
    };
    registry.envelope = Some(envelope.clone());

    let save_req = RsSaveRequest {
        schema_version: 1,
        operation_id: format!("auth-registry-revoke-{}", envelope.nonce),
        item_id: REGISTRY_ITEM_ID.into(),
        kind: REGISTRY_ITEM_KIND.into(),
        expected_revision: current_rev,
        metadata: to_metadata_map(&registry)?,
        materials: Vec::new(),
        result: json!({
            "action": "key.revoke",
            "key_id": target_key_id,
        }),
    };
    let anchor = store.root().parent().unwrap_or_else(|| store.root());
    let receipt = store.save(anchor, &save_req).map_err(map_store_error)?;
    if receipt.outcome != RsOperationOutcome::Committed {
        return Err(AuthError::conflict(
            "registry_conflict",
            "concurrent update modified auth-registry; retry",
        ));
    }
    let audit = record_audit_entry(
        store,
        &signer,
        "accepted",
        json!({
            "revoked_key_id": target_key_id,
            "revoked_handle": updated.handle,
            "reason": clean_reason,
            "registry_revision": receipt.revision,
        }),
    )?;
    Ok((updated, audit))
}

/// Transition a store's `auth-registry` back to `local_unsigned` while keeping
/// historical registered keys intact so past audit entries remain verifiable.
pub fn disable_auth(
    store: &RsStore,
    reason: Option<&str>,
) -> Result<(u64, AuthRegistryState), AuthError> {
    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let Some((current_rev, mut registry)) = load_registry(store)? else {
        return Ok((
            0,
            AuthRegistryState {
                schema_version: AUTH_SCHEMA_VERSION,
                auth_mode: AuthMode::LocalUnsigned,
                keys: Vec::new(),
                change: RegistryChange {
                    action: "auth.disable".into(),
                    target_key_id: "project".into(),
                    role: None,
                    reason: clean_reason,
                },
                envelope: None,
            },
        ));
    };
    if registry.auth_mode == AuthMode::LocalUnsigned {
        return Ok((current_rev, registry));
    }
    registry.auth_mode = AuthMode::LocalUnsigned;
    registry.change = RegistryChange {
        action: "auth.disable".into(),
        target_key_id: "project".into(),
        role: None,
        reason: clean_reason.clone(),
    };
    registry.envelope = None;

    let save_req = RsSaveRequest {
        schema_version: 1,
        operation_id: format!("auth-registry-disable-{}", uuid::Uuid::new_v4()),
        item_id: REGISTRY_ITEM_ID.into(),
        kind: REGISTRY_ITEM_KIND.into(),
        expected_revision: current_rev,
        metadata: to_metadata_map(&registry)?,
        materials: Vec::new(),
        result: json!({
            "action": "auth.disable",
            "auth_mode": AuthMode::LocalUnsigned,
            "reason": clean_reason,
        }),
    };
    let anchor = store.root().parent().unwrap_or_else(|| store.root());
    let receipt = store.save(anchor, &save_req).map_err(map_store_error)?;
    if receipt.outcome != RsOperationOutcome::Committed {
        return Err(AuthError::conflict(
            "registry_conflict",
            "concurrent update modified auth-registry; retry",
        ));
    }
    Ok((receipt.revision.unwrap_or(current_rev + 1), registry))
}

/// Offline cryptographic verification of the entire `auth-registry` history
/// and hash-chained `auth-audit` trail inside `store`.
pub fn verify_audit_chain(store: &RsStore) -> Result<AuditVerificationReport, AuthError> {
    let mut findings = Vec::new();
    let mode = auth_mode(store)?;
    let store_id = store.store_id().to_owned();

    let registry_history = match store.history(REGISTRY_ITEM_ID) {
        Ok(revs) => revs,
        Err(RsStoreError::NotFound(_)) => Vec::new(),
        Err(other) => return Err(map_store_error(other)),
    };
    let mut known_keys: BTreeMap<String, RegisteredKey> = BTreeMap::new();
    let mut prev_state: Option<AuthRegistryState> = None;

    for rev in &registry_history {
        let state = match parse_registry_state(&rev.metadata) {
            Ok(s) => s,
            Err(e) => {
                findings.push(AuditFinding {
                    scope: "auth-registry".into(),
                    revision: rev.revision,
                    code: "corrupt_registry".into(),
                    message: e.message,
                });
                continue;
            }
        };
        if rev.revision == 1 {
            if state.keys.len() != 1 || state.keys[0].role != Role::Owner {
                findings.push(AuditFinding {
                    scope: "auth-registry".into(),
                    revision: 1,
                    code: "invalid_bootstrap".into(),
                    message: "revision 1 must register exactly one initial owner key".into(),
                });
            }
            if let Some(env) = &state.envelope {
                if let Some(owner) = state.keys.first() {
                    if let Err(e) = env.verify_signature(&owner.public_key) {
                        findings.push(AuditFinding {
                            scope: "auth-registry".into(),
                            revision: 1,
                            code: "invalid_signature".into(),
                            message: format!("bootstrap signature failed: {}", e.message),
                        });
                    }
                }
            }
        } else {
            match (&prev_state, &state.envelope) {
                (Some(prev), Some(env)) => {
                    if env.store_id != store_id {
                        findings.push(AuditFinding {
                            scope: "auth-registry".into(),
                            revision: rev.revision,
                            code: "store_mismatch".into(),
                            message: "registry change envelope store_id mismatch".into(),
                        });
                    }
                    match prev.keys.iter().find(|k| k.key_id == env.key_id) {
                        None => findings.push(AuditFinding {
                            scope: "auth-registry".into(),
                            revision: rev.revision,
                            code: "unknown_signer".into(),
                            message: format!("signer '{}' was not registered prior to revision {}", env.key_id, rev.revision),
                        }),
                        Some(signer_key) => {
                            if signer_key.role != Role::Owner || signer_key.status != KeyStatus::Active {
                                findings.push(AuditFinding {
                                    scope: "auth-registry".into(),
                                    revision: rev.revision,
                                    code: "unauthorized_signer".into(),
                                    message: format!("signer '{}' was not an active owner prior to revision {}", env.key_id, rev.revision),
                                });
                            }
                            if let Err(e) = env.verify_signature(&signer_key.public_key) {
                                findings.push(AuditFinding {
                                    scope: "auth-registry".into(),
                                    revision: rev.revision,
                                    code: "invalid_signature".into(),
                                    message: e.message,
                                });
                            }
                        }
                    }
                }
                (_, None)
                    if state.change.action == "auth.disable"
                        && state.auth_mode == AuthMode::LocalUnsigned => {}
                (_, None) => findings.push(AuditFinding {
                    scope: "auth-registry".into(),
                    revision: rev.revision,
                    code: "missing_signature".into(),
                    message: "non-bootstrap registry revision is missing a signed envelope".into(),
                }),
                (None, _) => {}
            }
        }
        for key in &state.keys {
            known_keys.insert(key.key_id.clone(), key.clone());
        }
        prev_state = Some(state);
    }

    let audit_history = match store.history(AUDIT_ITEM_ID) {
        Ok(revs) => revs,
        Err(RsStoreError::NotFound(_)) => Vec::new(),
        Err(other) => return Err(map_store_error(other)),
    };
    let mut expected_prev_hash = GENESIS_HASH.to_owned();
    for rev in &audit_history {
        let entry = match parse_audit_entry(&rev.metadata) {
            Ok(e) => e,
            Err(e) => {
                findings.push(AuditFinding {
                    scope: "auth-audit".into(),
                    revision: rev.revision,
                    code: "corrupt_audit".into(),
                    message: e.message,
                });
                continue;
            }
        };
        if entry.seq != rev.revision {
            findings.push(AuditFinding {
                scope: "auth-audit".into(),
                revision: rev.revision,
                code: "seq_mismatch".into(),
                message: format!("entry.seq {} != revision {}", entry.seq, rev.revision),
            });
        }
        if entry.prev_entry_sha256 != expected_prev_hash {
            findings.push(AuditFinding {
                scope: "auth-audit".into(),
                revision: rev.revision,
                code: "broken_hash_chain".into(),
                message: "prev_entry_sha256 does not match prior entry digest".into(),
            });
        }
        match entry.compute_entry_sha256() {
            Ok(computed) if computed == entry.entry_sha256 => {}
            Ok(_) => findings.push(AuditFinding {
                scope: "auth-audit".into(),
                revision: rev.revision,
                code: "entry_digest_mismatch".into(),
                message: "stored entry_sha256 does not match recomputed digest".into(),
            }),
            Err(e) => findings.push(AuditFinding {
                scope: "auth-audit".into(),
                revision: rev.revision,
                code: "digest_error".into(),
                message: e.message,
            }),
        }
        if entry.store_id != store_id || entry.envelope.store_id != store_id {
            findings.push(AuditFinding {
                scope: "auth-audit".into(),
                revision: rev.revision,
                code: "store_mismatch".into(),
                message: "audit entry store_id does not match this store".into(),
            });
        }
        match known_keys.get(&entry.envelope.key_id) {
            None => findings.push(AuditFinding {
                scope: "auth-audit".into(),
                revision: rev.revision,
                code: "unknown_key".into(),
                message: format!("key '{}' is not found in project auth-registry", entry.envelope.key_id),
            }),
            Some(key) => {
                // Bootstrap entry uses either a real signed envelope (when owner
                // signed locally) or the owner registration self-signature if
                // bootstrapped from registration file only.
                let is_reg_only_bootstrap =
                    entry.seq == 1 && entry.action == "auth.init" && entry.envelope.nonce.starts_with("bootstrap-");
                if !is_reg_only_bootstrap {
                    if let Err(e) = entry.envelope.verify_signature(&key.public_key) {
                        findings.push(AuditFinding {
                            scope: "auth-audit".into(),
                            revision: rev.revision,
                            code: "invalid_signature".into(),
                            message: e.message,
                        });
                    }
                }
            }
        }
        expected_prev_hash = entry.entry_sha256.clone();
    }

    Ok(AuditVerificationReport {
        auth_mode: mode,
        store_id,
        verified: findings.is_empty(),
        registry_revisions: registry_history.len(),
        audit_entries: audit_history.len(),
        findings,
    })
}

//! User-directory cryptographic identity management (`~/.xdesign/identity/`).
//!
//! Private keys stay strictly inside the user's home directory with `0700`
//! directory and `0600` file permissions on Unix. Public registration files
//! carry a self-signature (proof of possession) and can be shared as JSON or
//! single-line `xdreg1:...` tokens for manual registration by a project owner.

use super::crypto::{
    b64url_decode, b64url_encode, canonical_json_bytes, derive_key_id, generate_ed25519_seed,
    public_key_from_seed, sign_bytes, verify_bytes,
};
use super::{
    now_utc_rfc3339, valid_handle, valid_key_id, AuthError, PrincipalKind, ALG_ED25519_V1,
    AUTH_SCHEMA_VERSION, PRIVATE_IDENTITY_FORMAT, REGISTRATION_FORMAT, REGISTRATION_TOKEN_PREFIX,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

const REGISTRATION_DOMAIN: &str = "identity-registration";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityRegistration {
    pub format: String,
    pub schema_version: u32,
    pub alg: String,
    pub key_id: String,
    pub handle: String,
    pub display_name: String,
    pub device: String,
    pub principal_kind: PrincipalKind,
    pub public_key: String,
    pub created_at: String,
    pub self_signature: String,
}

impl IdentityRegistration {
    fn signable_bytes(&self) -> Result<Vec<u8>, AuthError> {
        canonical_json_bytes(&json!({
            "format": self.format,
            "schema_version": self.schema_version,
            "alg": self.alg,
            "key_id": self.key_id,
            "handle": self.handle,
            "display_name": self.display_name,
            "device": self.device,
            "principal_kind": self.principal_kind,
            "public_key": self.public_key,
            "created_at": self.created_at,
        }))
    }

    pub fn verify(&self) -> Result<(), AuthError> {
        if self.format != REGISTRATION_FORMAT || self.schema_version != AUTH_SCHEMA_VERSION {
            return Err(AuthError::invalid_registration(
                "unsupported identity registration format or schema_version",
            ));
        }
        if self.alg != ALG_ED25519_V1 {
            return Err(AuthError::unsupported_algorithm(&self.alg));
        }
        if !valid_handle(&self.handle) {
            return Err(AuthError::invalid_registration(
                "handle must be 1..64 lowercase ASCII letters, digits, '.', '_' or '-'",
            ));
        }
        if self.display_name.trim().is_empty() || self.display_name.chars().count() > 128 {
            return Err(AuthError::invalid_registration(
                "display_name must be 1..128 non-blank characters",
            ));
        }
        if self.device.trim().is_empty() || self.device.chars().count() > 128 {
            return Err(AuthError::invalid_registration(
                "device must be 1..128 non-blank characters",
            ));
        }
        if !valid_key_id(&self.key_id) {
            return Err(AuthError::invalid_registration("invalid key_id format"));
        }
        super::parse_rfc3339_utc(&self.created_at)?;
        let pk_bytes = b64url_decode(&self.public_key)
            .map_err(|_| AuthError::invalid_registration("invalid public_key base64url"))?;
        let derived = derive_key_id(&self.alg, &pk_bytes);
        if derived != self.key_id {
            return Err(AuthError::invalid_registration(
                "key_id does not match public_key fingerprint",
            ));
        }
        let sig_bytes = b64url_decode(&self.self_signature)
            .map_err(|_| AuthError::invalid_registration("invalid self_signature base64url"))?;
        let payload = self.signable_bytes()?;
        verify_bytes(
            &self.alg,
            &pk_bytes,
            REGISTRATION_DOMAIN,
            &payload,
            &sig_bytes,
        )
        .map_err(|_| {
            AuthError::invalid_registration("registration self-signature verification failed")
        })
    }

    pub fn to_token(&self) -> Result<String, AuthError> {
        let value = serde_json::to_value(self)
            .map_err(|e| AuthError::invalid_registration(format!("cannot encode: {e}")))?;
        let bytes = canonical_json_bytes(&value)?;
        Ok(format!("{REGISTRATION_TOKEN_PREFIX}{}", b64url_encode(&bytes)))
    }

    pub fn from_token(token: &str) -> Result<Self, AuthError> {
        let trimmed = token.trim();
        let encoded = trimmed.strip_prefix(REGISTRATION_TOKEN_PREFIX).ok_or_else(|| {
            AuthError::invalid_registration(format!(
                "registration token must start with '{REGISTRATION_TOKEN_PREFIX}'"
            ))
        })?;
        let bytes = b64url_decode(encoded)
            .map_err(|_| AuthError::invalid_registration("invalid base64url in registration token"))?;
        let reg: Self = serde_json::from_slice(&bytes)
            .map_err(|e| AuthError::invalid_registration(format!("invalid registration JSON: {e}")))?;
        reg.verify()?;
        Ok(reg)
    }

    pub fn load_from_file(path: &Path) -> Result<Self, AuthError> {
        let raw = fs::read_to_string(path).map_err(|e| {
            AuthError::io_error(format!(
                "cannot read registration file {}: {e}",
                path.display()
            ))
        })?;
        let trimmed = raw.trim();
        if trimmed.starts_with(REGISTRATION_TOKEN_PREFIX) {
            return Self::from_token(trimmed);
        }
        let reg: Self = serde_json::from_str(trimmed).map_err(|e| {
            AuthError::invalid_registration(format!(
                "invalid registration file {}: {e}",
                path.display()
            ))
        })?;
        reg.verify()?;
        Ok(reg)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredPrivateIdentity {
    pub format: String,
    pub schema_version: u32,
    pub alg: String,
    pub key_id: String,
    pub handle: String,
    pub display_name: String,
    pub device: String,
    pub principal_kind: PrincipalKind,
    pub public_key: String,
    pub private_seed: String,
    pub created_at: String,
}

impl StoredPrivateIdentity {
    pub fn seed_bytes(&self) -> Result<[u8; 32], AuthError> {
        let raw = b64url_decode(&self.private_seed)
            .map_err(|_| AuthError::identity_corrupt("corrupt private_seed encoding"))?;
        let seed: [u8; 32] = raw
            .try_into()
            .map_err(|_| AuthError::identity_corrupt("private_seed must be 32 bytes"))?;
        let derived_pk = public_key_from_seed(&seed);
        let expected_pk = b64url_decode(&self.public_key)
            .map_err(|_| AuthError::identity_corrupt("corrupt public_key encoding"))?;
        if derived_pk.as_slice() != expected_pk.as_slice() {
            return Err(AuthError::identity_corrupt(
                "private_seed does not match stored public_key",
            ));
        }
        if derive_key_id(&self.alg, &derived_pk) != self.key_id {
            return Err(AuthError::identity_corrupt(
                "key_id does not match stored public_key",
            ));
        }
        Ok(seed)
    }

    pub fn build_registration(&self) -> Result<IdentityRegistration, AuthError> {
        let seed = self.seed_bytes()?;
        let mut reg = IdentityRegistration {
            format: REGISTRATION_FORMAT.into(),
            schema_version: AUTH_SCHEMA_VERSION,
            alg: self.alg.clone(),
            key_id: self.key_id.clone(),
            handle: self.handle.clone(),
            display_name: self.display_name.clone(),
            device: self.device.clone(),
            principal_kind: self.principal_kind,
            public_key: self.public_key.clone(),
            created_at: self.created_at.clone(),
            self_signature: String::new(),
        };
        let payload = reg.signable_bytes()?;
        let sig = sign_bytes(&self.alg, &seed, REGISTRATION_DOMAIN, &payload)?;
        reg.self_signature = b64url_encode(&sig);
        reg.verify()?;
        Ok(reg)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalIdentitySummary {
    pub key_id: String,
    pub alg: String,
    pub handle: String,
    pub display_name: String,
    pub device: String,
    pub principal_kind: PrincipalKind,
    pub public_key: String,
    pub created_at: String,
    pub is_current: bool,
    pub registration_path: String,
    pub token: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CurrentPointer {
    schema_version: u32,
    key_id: String,
}

pub fn default_identity_dir() -> Result<PathBuf, AuthError> {
    if let Ok(explicit) = env::var("XDESIGN_IDENTITY_DIR") {
        if !explicit.trim().is_empty() {
            return Ok(PathBuf::from(explicit));
        }
    }
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or_else(|| {
            AuthError::identity_missing(
                "HOME environment variable is not set; set XDESIGN_IDENTITY_DIR explicitly",
            )
        })?;
    Ok(PathBuf::from(home).join(".xdesign").join("identity"))
}

pub fn default_device_name() -> String {
    let host = env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "local".to_owned());
    let os = env::consts::OS;
    let raw = format!("{host}-{os}");
    raw.chars().take(120).collect()
}

fn ensure_private_dir(dir: &Path) -> Result<(), AuthError> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            AuthError::io_error(format!(
                "cannot create identity parent directory {}: {e}",
                parent.display()
            ))
        })?;
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(AuthError::identity_permission(format!(
                    "identity directory must be a non-symlink directory: {}",
                    dir.display()
                )));
            }
            #[cfg(unix)]
            {
                let mode = meta.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    return Err(AuthError::identity_permission(format!(
                        "identity directory {} has insecure permissions {:04o}; expected 0700",
                        dir.display(),
                        mode
                    )));
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dir).map_err(|e| {
                AuthError::io_error(format!(
                    "cannot create identity directory {}: {e}",
                    dir.display()
                ))
            })?;
            #[cfg(unix)]
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
                AuthError::io_error(format!(
                    "cannot set 0700 permissions on {}: {e}",
                    dir.display()
                ))
            })?;
        }
        Err(err) => {
            return Err(AuthError::io_error(format!(
                "cannot inspect identity directory {}: {err}",
                dir.display()
            )));
        }
    }
    Ok(())
}

fn verify_private_file(path: &Path) -> Result<(), AuthError> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AuthError::identity_missing(format!(
                "private key file not found: {}; run 'xdesign identity init --handle <you> --name \"<Your Name>\"'",
                path.display()
            ))
        } else {
            AuthError::io_error(format!("cannot inspect {}: {e}", path.display()))
        }
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(AuthError::identity_permission(format!(
            "private key path must be a regular non-symlink file: {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(AuthError::identity_permission(format!(
                "private key {} has insecure permissions {:04o}; run 'chmod 600 {}'",
                path.display(),
                mode,
                path.display()
            )));
        }
    }
    Ok(())
}

fn write_file_mode(path: &Path, bytes: &[u8], mode: u32) -> Result<(), AuthError> {
    let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(mode);
    let mut file = opts.open(&tmp).map_err(|e| {
        AuthError::io_error(format!("cannot create {}: {e}", tmp.display()))
    })?;
    #[cfg(unix)]
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)).map_err(|e| {
        AuthError::io_error(format!("cannot set mode on {}: {e}", tmp.display()))
    })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            AuthError::io_error(format!("cannot write {}: {e}", tmp.display()))
        })?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        AuthError::io_error(format!("cannot move {} into place: {e}", path.display()))
    })?;
    let _ = mode;
    Ok(())
}

pub fn init_identity(
    dir: &Path,
    handle: &str,
    display_name: &str,
    device: Option<&str>,
    principal_kind: PrincipalKind,
    set_current: bool,
) -> Result<LocalIdentitySummary, AuthError> {
    if !valid_handle(handle) {
        return Err(AuthError::invalid_input(
            "handle must be 1..64 lowercase ASCII letters, digits, '.', '_' or '-'",
        ));
    }
    if display_name.trim().is_empty() || display_name.chars().count() > 128 {
        return Err(AuthError::invalid_input(
            "display_name must be 1..128 non-blank characters",
        ));
    }
    let device = device
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(default_device_name);
    if device.chars().count() > 128 {
        return Err(AuthError::invalid_input(
            "device must be at most 128 characters",
        ));
    }
    ensure_private_dir(dir)?;

    let seed = generate_ed25519_seed()?;
    let pk = public_key_from_seed(&seed);
    let key_id = derive_key_id(ALG_ED25519_V1, &pk);
    let created_at = now_utc_rfc3339();
    let private_record = StoredPrivateIdentity {
        format: PRIVATE_IDENTITY_FORMAT.into(),
        schema_version: AUTH_SCHEMA_VERSION,
        alg: ALG_ED25519_V1.into(),
        key_id: key_id.clone(),
        handle: handle.to_owned(),
        display_name: display_name.trim().to_owned(),
        device: device.clone(),
        principal_kind,
        public_key: b64url_encode(&pk),
        private_seed: b64url_encode(&seed),
        created_at: created_at.clone(),
    };
    let registration = private_record.build_registration()?;
    let key_path = dir.join(format!("{key_id}.key.json"));
    let reg_path = dir.join(format!("{key_id}.reg.json"));
    let priv_bytes = serde_json::to_vec_pretty(&private_record)
        .map_err(|e| AuthError::io_error(format!("cannot encode private key: {e}")))?;
    let reg_bytes = serde_json::to_vec_pretty(&registration)
        .map_err(|e| AuthError::io_error(format!("cannot encode registration: {e}")))?;
    write_file_mode(&key_path, &priv_bytes, 0o600)?;
    write_file_mode(&reg_path, &reg_bytes, 0o644)?;

    let current_path = dir.join("current.json");
    let make_current = set_current || !current_path.exists();
    if make_current {
        let ptr = serde_json::to_vec_pretty(&CurrentPointer {
            schema_version: AUTH_SCHEMA_VERSION,
            key_id: key_id.clone(),
        })
        .map_err(|e| AuthError::io_error(format!("cannot encode current.json: {e}")))?;
        write_file_mode(&current_path, &ptr, 0o600)?;
    }

    Ok(LocalIdentitySummary {
        key_id,
        alg: ALG_ED25519_V1.into(),
        handle: registration.handle.clone(),
        display_name: registration.display_name.clone(),
        device: registration.device.clone(),
        principal_kind: registration.principal_kind,
        public_key: registration.public_key.clone(),
        created_at: registration.created_at.clone(),
        is_current: make_current,
        registration_path: reg_path.to_string_lossy().to_string(),
        token: registration.to_token()?,
    })
}

pub fn current_key_id(dir: &Path) -> Result<Option<String>, AuthError> {
    let current_path = dir.join("current.json");
    if !current_path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&current_path).map_err(|e| {
        AuthError::io_error(format!("cannot read {}: {e}", current_path.display()))
    })?;
    let ptr: CurrentPointer = serde_json::from_str(&raw)
        .map_err(|e| AuthError::identity_corrupt(format!("corrupt current.json: {e}")))?;
    if !valid_key_id(&ptr.key_id) {
        return Err(AuthError::identity_corrupt("invalid key_id in current.json"));
    }
    Ok(Some(ptr.key_id))
}

pub fn load_private_identity(
    dir: &Path,
    key_override: Option<&str>,
) -> Result<StoredPrivateIdentity, AuthError> {
    if !dir.exists() {
        return Err(AuthError::identity_missing(format!(
            "no xdesign identity found at {}; run 'xdesign identity init --handle <you> --name \"<Your Name>\"'",
            dir.display()
        )));
    }
    ensure_private_dir(dir)?;
    let env_key = env::var("XDESIGN_IDENTITY_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let key_id = match key_override.or(env_key.as_deref()) {
        Some(id) => {
            if !valid_key_id(id) {
                return Err(AuthError::invalid_input(format!("invalid key_id: {id}")));
            }
            id.to_owned()
        }
        None => current_key_id(dir)?.ok_or_else(|| {
            AuthError::identity_missing(format!(
                "no active xdesign identity in {}; run 'xdesign identity init --handle <you> --name \"<Your Name>\"'",
                dir.display()
            ))
        })?,
    };
    let key_path = dir.join(format!("{key_id}.key.json"));
    verify_private_file(&key_path)?;
    let raw = fs::read_to_string(&key_path).map_err(|e| {
        AuthError::io_error(format!("cannot read {}: {e}", key_path.display()))
    })?;
    let identity: StoredPrivateIdentity = serde_json::from_str(&raw)
        .map_err(|e| AuthError::identity_corrupt(format!("corrupt private key file: {e}")))?;
    if identity.format != PRIVATE_IDENTITY_FORMAT
        || identity.schema_version != AUTH_SCHEMA_VERSION
    {
        return Err(AuthError::identity_corrupt(
            "unsupported private identity format or schema_version",
        ));
    }
    if identity.key_id != key_id {
        return Err(AuthError::identity_corrupt(
            "key_id inside private key file does not match filename",
        ));
    }
    identity.seed_bytes()?;
    Ok(identity)
}

pub fn select_current_identity(dir: &Path, key_id: &str) -> Result<LocalIdentitySummary, AuthError> {
    if !valid_key_id(key_id) {
        return Err(AuthError::invalid_input(format!("invalid key_id: {key_id}")));
    }
    let identity = load_private_identity(dir, Some(key_id))?;
    let current_path = dir.join("current.json");
    let ptr = serde_json::to_vec_pretty(&CurrentPointer {
        schema_version: AUTH_SCHEMA_VERSION,
        key_id: identity.key_id.clone(),
    })
    .map_err(|e| AuthError::io_error(format!("cannot encode current.json: {e}")))?;
    write_file_mode(&current_path, &ptr, 0o600)?;
    summarize_identity(dir, &identity, true)
}

pub fn list_identities(dir: &Path) -> Result<Vec<LocalIdentitySummary>, AuthError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    ensure_private_dir(dir)?;
    let active = current_key_id(dir)?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)
        .map_err(|e| AuthError::io_error(format!("cannot list {}: {e}", dir.display())))?
    {
        let entry = entry.map_err(|e| AuthError::io_error(e.to_string()))?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(key_id) = name_str.strip_suffix(".key.json") else {
            continue;
        };
        if !valid_key_id(key_id) {
            continue;
        }
        let identity = load_private_identity(dir, Some(key_id))?;
        let is_current = active.as_deref() == Some(key_id);
        entries.push(summarize_identity(dir, &identity, is_current)?);
    }
    entries.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.key_id.cmp(&b.key_id)));
    Ok(entries)
}

pub fn summarize_identity(
    dir: &Path,
    identity: &StoredPrivateIdentity,
    is_current: bool,
) -> Result<LocalIdentitySummary, AuthError> {
    let reg_path = dir.join(format!("{}.reg.json", identity.key_id));
    let reg = if reg_path.is_file() {
        IdentityRegistration::load_from_file(&reg_path)?
    } else {
        identity.build_registration()?
    };
    Ok(LocalIdentitySummary {
        key_id: identity.key_id.clone(),
        alg: identity.alg.clone(),
        handle: identity.handle.clone(),
        display_name: identity.display_name.clone(),
        device: identity.device.clone(),
        principal_kind: identity.principal_kind,
        public_key: identity.public_key.clone(),
        created_at: identity.created_at.clone(),
        is_current,
        registration_path: reg_path.to_string_lossy().to_string(),
        token: reg.to_token()?,
    })
}

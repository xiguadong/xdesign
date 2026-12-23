//! Named remote target configuration stored in `~/.xdesign/targets.json`
//! (or `$XDESIGN_TARGETS_FILE` for tests). Allows team members to bind a short
//! project alias (e.g. `hole`) to the single-source `xdesign web` URL once.

use super::{AuthError, AUTH_SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetEntry {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetsConfig {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_target: Option<String>,
    #[serde(default)]
    pub targets: BTreeMap<String, TargetEntry>,
}

pub fn default_targets_path() -> Result<PathBuf, AuthError> {
    if let Ok(explicit) = env::var("XDESIGN_TARGETS_FILE") {
        if !explicit.trim().is_empty() {
            return Ok(PathBuf::from(explicit));
        }
    }
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or_else(|| {
            AuthError::io_error(
                "HOME environment variable is not set; set XDESIGN_TARGETS_FILE explicitly",
            )
        })?;
    Ok(PathBuf::from(home).join(".xdesign").join("targets.json"))
}

pub fn valid_target_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    !name.is_empty()
        && name.len() <= 64
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn normalize_url(url: &str) -> Result<String, AuthError> {
    let trimmed = url.trim().trim_end_matches('/');
    if !trimmed.starts_with("http://") {
        return Err(AuthError::invalid_input(
            "target URL must start with 'http://' (use SSH port forwarding such as http://127.0.0.1:7788 for encrypted transport)",
        ));
    }
    let rest = &trimmed["http://".len()..];
    if rest.is_empty() || rest.contains('/') || rest.contains(' ') {
        return Err(AuthError::invalid_input(
            "target URL must be an origin like http://127.0.0.1:7788",
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn load_targets(path: &Path) -> Result<TargetsConfig, AuthError> {
    if !path.exists() {
        return Ok(TargetsConfig {
            schema_version: AUTH_SCHEMA_VERSION,
            default_target: None,
            targets: BTreeMap::new(),
        });
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| AuthError::io_error(format!("cannot read {}: {e}", path.display())))?;
    let cfg: TargetsConfig = serde_json::from_str(&raw)
        .map_err(|e| AuthError::invalid_input(format!("invalid {}: {e}", path.display())))?;
    Ok(cfg)
}

pub fn save_targets(path: &Path, cfg: &TargetsConfig) -> Result<(), AuthError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            AuthError::io_error(format!("cannot create {}: {e}", parent.display()))
        })?;
    }
    let bytes = serde_json::to_vec_pretty(cfg)
        .map_err(|e| AuthError::io_error(format!("cannot encode targets.json: {e}")))?;
    let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts
        .open(&tmp)
        .map_err(|e| AuthError::io_error(format!("cannot write {}: {e}", tmp.display())))?;
    #[cfg(unix)]
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
        .map_err(|e| AuthError::io_error(e.to_string()))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            AuthError::io_error(e.to_string())
        })?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        AuthError::io_error(e.to_string())
    })
}

pub fn set_target(
    path: &Path,
    name: &str,
    url: &str,
    key_id: Option<String>,
    make_default: bool,
) -> Result<TargetsConfig, AuthError> {
    if !valid_target_name(name) {
        return Err(AuthError::invalid_input(
            "target name must match [A-Za-z0-9][A-Za-z0-9._-]{0,63}",
        ));
    }
    let normalized = normalize_url(url)?;
    let mut cfg = load_targets(path)?;
    cfg.schema_version = AUTH_SCHEMA_VERSION;
    cfg.targets.insert(
        name.to_owned(),
        TargetEntry {
            url: normalized,
            key_id,
        },
    );
    if make_default || cfg.default_target.is_none() {
        cfg.default_target = Some(name.to_owned());
    }
    save_targets(path, &cfg)?;
    Ok(cfg)
}

pub fn use_target(path: &Path, name: &str) -> Result<TargetsConfig, AuthError> {
    let mut cfg = load_targets(path)?;
    if !cfg.targets.contains_key(name) {
        return Err(AuthError::new(
            404,
            "target_not_found",
            format!("target '{name}' is not configured"),
        ));
    }
    cfg.default_target = Some(name.to_owned());
    save_targets(path, &cfg)?;
    Ok(cfg)
}

pub fn remove_target(path: &Path, name: &str) -> Result<TargetsConfig, AuthError> {
    let mut cfg = load_targets(path)?;
    if cfg.targets.remove(name).is_none() {
        return Err(AuthError::new(
            404,
            "target_not_found",
            format!("target '{name}' is not configured"),
        ));
    }
    if cfg.default_target.as_deref() == Some(name) {
        cfg.default_target = cfg.targets.keys().next().cloned();
    }
    save_targets(path, &cfg)?;
    Ok(cfg)
}

/// Resolve an optional remote endpoint from explicit `--remote`, `--target`,
/// or `XDESIGN_REMOTE` / `XDESIGN_TARGET`. Returns `Ok(None)` when operating
/// locally.
pub fn resolve_remote(
    remote_flag: Option<&str>,
    target_flag: Option<&str>,
) -> Result<Option<(String, Option<String>)>, AuthError> {
    if let Some(url) = remote_flag {
        return Ok(Some((normalize_url(url)?, None)));
    }
    if let Some(name) = target_flag {
        let path = default_targets_path()?;
        let cfg = load_targets(&path)?;
        let entry = cfg.targets.get(name).ok_or_else(|| {
            AuthError::new(
                404,
                "target_not_found",
                format!("unknown target '{name}'; configure it with 'xdesign target set {name} --url http://...'"),
            )
        })?;
        return Ok(Some((entry.url.clone(), entry.key_id.clone())));
    }
    if let Ok(env_url) = env::var("XDESIGN_REMOTE") {
        if !env_url.trim().is_empty() {
            return Ok(Some((normalize_url(&env_url)?, None)));
        }
    }
    if let Ok(env_target) = env::var("XDESIGN_TARGET") {
        if !env_target.trim().is_empty() {
            let path = default_targets_path()?;
            let cfg = load_targets(&path)?;
            let entry = cfg.targets.get(env_target.trim()).ok_or_else(|| {
                AuthError::new(
                    404,
                    "target_not_found",
                    format!("XDESIGN_TARGET '{}' is not configured", env_target.trim()),
                )
            })?;
            return Ok(Some((entry.url.clone(), entry.key_id.clone())));
        }
    }
    Ok(None)
}

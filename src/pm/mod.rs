//! Native Project Management (PM) layer stored directly in `xdesign::storage::RsStore`.
//!
//! Unifies PM versions, features, decisions, explore graduations, and SysML
//! requirement baselines with single-iteration `wish` runs inside a single
//! immutable append-only ledger (zero SQLite schema changes).

use crate::storage::{cli, RsSaveRequest, RsStore, RsStoreError, SCHEMA_VERSION};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

pub const HELP: &str = "Usage: xdesign pm version save|delete|get|list [ID] [--title TEXT] [--status STATUS] [--goal TEXT] [--wish-id ID] [--req-baseline ID] [--extra-json FILE] [--operation-id ID] [--include-deleted] [--root PATH]
       xdesign pm feature save|delete|get|list [ID] [--version VER] [--title TEXT] [--status STATUS] [--priority P0|P1|P2] [--wish-id ID] [--req ID]... [--doc URI]... [--extra-json FILE] [--operation-id ID] [--include-deleted] [--root PATH]
       xdesign pm decision save|delete|get|list [ID] [--title TEXT] [--conclusion TEXT] [--version VER] [--status STATUS] [--doc URI]... [--extra-json FILE] [--operation-id ID] [--include-deleted] [--root PATH]
       xdesign pm explore save|delete|get|list [ID] [--source URI] [--title TEXT] [--version VER] [--status STATUS] [--target-doc URI] [--extra-json FILE] [--operation-id ID] [--include-deleted] [--root PATH]
       xdesign pm run save|delete|get|list [ID] --version VER [--verdict STATUS] [--tag TAG] [--branch BR] [--hole-sha SHA] [--extra-json FILE] [--operation-id ID] [--include-deleted] [--root PATH]
       xdesign pm req-baseline save|delete|get|list [ID] [--version VER] [--model-sha SHA256] [--model-uri URI] [--wish-id ID] [--req ID]... [--extra-json FILE] [--operation-id ID] [--include-deleted] [--root PATH]
       xdesign pm batch-save --file PATH [--root PATH]
       xdesign pm summary [--version VER] [--include-deleted] [--root PATH]";

const KIND_VERSION: &str = "pm-version";
const KIND_FEATURE: &str = "pm-feature";
const KIND_DECISION: &str = "pm-decision";
const KIND_EXPLORE: &str = "pm-explore";
const KIND_RUN: &str = "pm-run";
const KIND_REQ_BASELINE: &str = "req-baseline";

fn err_reply(code: &str, message: impl Into<String>, exit: i32) -> (Value, i32) {
    (
        json!({
            "schema_version": 1,
            "ok": false,
            "error": {"code": code, "message": message.into()}
        }),
        exit,
    )
}

fn kind_for_entity(entity: &str) -> Option<&'static str> {
    match entity {
        "version" => Some(KIND_VERSION),
        "feature" => Some(KIND_FEATURE),
        "decision" => Some(KIND_DECISION),
        "explore" => Some(KIND_EXPLORE),
        "run" => Some(KIND_RUN),
        "req-baseline" => Some(KIND_REQ_BASELINE),
        _ => None,
    }
}

fn store_item_id_for(kind: &str, id: &str) -> String {
    let prefix = format!("{kind}-");
    let raw = id.strip_prefix(&prefix).unwrap_or(id);
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("{kind}-{sanitized}")
}

fn resolve_store(root_opt: Option<&Path>, create: bool) -> Result<(PathBuf, RsStore), String> {
    let project = env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|e| format!("cannot resolve project root: {e}"))?;
    let explicit = root_opt
        .map(Path::to_path_buf)
        .or_else(|| env::var_os("XDESIGN_STORE_ROOT").map(PathBuf::from));
    let root = cli::resolve_store_root(&project, explicit.as_deref(), create)
        .map_err(|e| e.to_string())?;
    let store = if create && !root.join("store.db").exists() {
        RsStore::init(&root).map_err(|e| e.to_string())?
    } else {
        RsStore::open(&root).map_err(|e| e.to_string())?
    };
    Ok((project, store))
}

struct ParsedOpts {
    positional: Vec<String>,
    single: BTreeMap<String, String>,
    multi: BTreeMap<String, Vec<String>>,
    flags: BTreeSet<String>,
}

fn parse_opts(args: &[String], multi_keys: &[&str]) -> Result<ParsedOpts, String> {
    let mut positional = Vec::new();
    let mut single = BTreeMap::new();
    let mut multi: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut flags: BTreeSet<String> = BTreeSet::new();
    let multi_set: BTreeSet<&str> = multi_keys.iter().copied().collect();
    let bool_flags: BTreeSet<&str> = ["json", "include-deleted"].into_iter().collect();
    let mut i = 0;
    while i < args.len() {
        let tok = &args[i];
        if let Some(raw_key) = tok.strip_prefix("--") {
            if bool_flags.contains(raw_key) {
                flags.insert(raw_key.to_string());
                i += 1;
                continue;
            }
            let (key, val) = if let Some((k, v)) = raw_key.split_once('=') {
                (k.to_string(), v.to_string())
            } else {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| format!("missing value for --{raw_key}"))?;
                if v.starts_with("--") {
                    return Err(format!("missing value for --{raw_key}"));
                }
                i += 1;
                (raw_key.to_string(), v.clone())
            };
            let norm = if key == "store-root" {
                "root".to_string()
            } else {
                key
            };
            if multi_set.contains(norm.as_str()) {
                multi.entry(norm).or_default().push(val);
            } else {
                single.insert(norm, val);
            }
            i += 1;
        } else {
            positional.push(tok.clone());
            i += 1;
        }
    }
    Ok(ParsedOpts {
        positional,
        single,
        multi,
        flags,
    })
}

fn require_nonempty<'a>(opts: &'a ParsedOpts, key: &str) -> Result<&'a str, String> {
    opts.single
        .get(key)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("missing required --{key}"))
}

fn build_record(entity: &str, id: &str, opts: &ParsedOpts) -> Result<(Map<String, Value>, Value), String> {
    let mut meta = Map::new();
    meta.insert("entity".into(), json!(entity));
    meta.insert("pm_id".into(), json!(id));

    let payload = match entity {
        "version" => {
            let title = require_nonempty(opts, "title")?;
            let status = opts.single.get("status").map(String::as_str).unwrap_or("planning");
            let goal = opts.single.get("goal").cloned().unwrap_or_default();
            let wish_id = opts.single.get("wish-id").cloned().unwrap_or_default();
            let req_baseline = opts.single.get("req-baseline").cloned().unwrap_or_default();
            meta.insert("version_id".into(), json!(id));
            meta.insert("status".into(), json!(status));
            if !wish_id.is_empty() {
                meta.insert("wish_id".into(), json!(wish_id));
            }
            json!({
                "version_id": id,
                "title": title,
                "status": status,
                "goal": goal,
                "wish_id": wish_id,
                "req_baseline_id": req_baseline,
            })
        }
        "feature" => {
            let version_id = require_nonempty(opts, "version")?;
            let title = require_nonempty(opts, "title")?;
            let status = opts.single.get("status").map(String::as_str).unwrap_or("backlog");
            let priority = opts.single.get("priority").map(String::as_str).unwrap_or("P1");
            let wish_id = opts.single.get("wish-id").cloned().unwrap_or_default();
            let req_ids = opts.multi.get("req").cloned().unwrap_or_default();
            let docs = opts.multi.get("doc").cloned().unwrap_or_default();
            meta.insert("version_id".into(), json!(version_id));
            meta.insert("status".into(), json!(status));
            meta.insert("priority".into(), json!(priority));
            if !wish_id.is_empty() {
                meta.insert("wish_id".into(), json!(wish_id));
            }
            json!({
                "feature_id": id,
                "version_id": version_id,
                "title": title,
                "status": status,
                "priority": priority,
                "wish_id": wish_id,
                "req_ids": req_ids,
                "doc_links": docs,
            })
        }
        "decision" => {
            let title = require_nonempty(opts, "title")?;
            let conclusion = opts.single.get("conclusion").cloned().unwrap_or_default();
            let version_id = opts.single.get("version").cloned().unwrap_or_default();
            let status = opts.single.get("status").map(String::as_str).unwrap_or("accepted");
            let docs = opts.multi.get("doc").cloned().unwrap_or_default();
            if !version_id.is_empty() {
                meta.insert("version_id".into(), json!(version_id));
            }
            meta.insert("status".into(), json!(status));
            json!({
                "decision_id": id,
                "version_id": version_id,
                "title": title,
                "conclusion": conclusion,
                "status": status,
                "doc_links": docs,
            })
        }
        "explore" => {
            let source = require_nonempty(opts, "source")?;
            let title = require_nonempty(opts, "title")?;
            let version_id = opts.single.get("version").cloned().unwrap_or_default();
            let status = opts.single.get("status").map(String::as_str).unwrap_or("draft");
            let target_doc = opts.single.get("target-doc").cloned().unwrap_or_default();
            if !version_id.is_empty() {
                meta.insert("version_id".into(), json!(version_id));
            }
            meta.insert("status".into(), json!(status));
            json!({
                "explore_id": id,
                "version_id": version_id,
                "source_uri": source,
                "title": title,
                "status": status,
                "target_doc": target_doc,
            })
        }
        "run" => {
            let version_id = require_nonempty(opts, "version")?;
            let verdict = opts.single.get("verdict").map(String::as_str).unwrap_or("unknown");
            let tag_name = opts.single.get("tag").cloned().unwrap_or_default();
            let branch = opts.single.get("branch").cloned().unwrap_or_default();
            let hole_sha = opts.single.get("hole-sha").cloned().unwrap_or_default();
            meta.insert("version_id".into(), json!(version_id));
            meta.insert("verdict".into(), json!(verdict));
            if !tag_name.is_empty() {
                meta.insert("tag_name".into(), json!(tag_name));
            }
            json!({
                "run_record_id": id,
                "version_id": version_id,
                "verdict": verdict,
                "tag_name": tag_name,
                "branch": branch,
                "hole_sha": hole_sha,
            })
        }
        "req-baseline" => {
            let version_id = require_nonempty(opts, "version")?;
            let model_sha = require_nonempty(opts, "model-sha")?;
            let model_uri = opts.single.get("model-uri").cloned().unwrap_or_else(|| "model/".into());
            let wish_id = opts.single.get("wish-id").cloned().unwrap_or_default();
            let req_ids = opts.multi.get("req").cloned().unwrap_or_default();
            meta.insert("version_id".into(), json!(version_id));
            meta.insert("model_sha256".into(), json!(model_sha));
            if !wish_id.is_empty() {
                meta.insert("wish_id".into(), json!(wish_id));
            }
            json!({
                "baseline_id": id,
                "version_id": version_id,
                "model_sha256": model_sha,
                "model_uri": model_uri,
                "wish_id": wish_id,
                "req_ids": req_ids,
            })
        }
        _ => return Err(format!("unsupported pm entity: {entity}")),
    };
    let mut payload = payload;
    if let Some(extra_path) = opts.single.get("extra-json") {
        let raw = fs::read_to_string(extra_path)
            .map_err(|e| format!("cannot read --extra-json {extra_path}: {e}"))?;
        let extra: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("invalid JSON in --extra-json {extra_path}: {e}"))?;
        let Some(extra_obj) = extra.as_object() else {
            return Err("--extra-json must contain a JSON object".into());
        };
        if let Some(target) = payload.as_object_mut() {
            for (k, v) in extra_obj {
                if !target.contains_key(k) {
                    target.insert(k.clone(), v.clone());
                }
            }
        }
    }
    if let Some(target) = payload.as_object_mut() {
        target.entry("deleted".to_string()).or_insert(json!(false));
    }
    meta.entry("deleted".to_string()).or_insert(json!(false));
    Ok((meta, payload))
}

fn load_kind_records(
    store: &RsStore,
    kind: &str,
    version_filter: Option<&str>,
    include_deleted: bool,
) -> Result<Vec<Value>, String> {
    let summaries = store.list(Some(kind), None).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for s in summaries {
        let rev = store.get(&s.item_id, None).map_err(|e| e.to_string())?;
        let latest_result = store
            .outcome(&rev.operation_id)
            .map(|o| o.result)
            .unwrap_or_else(|_| Value::Object(rev.metadata.clone()));
        let is_deleted = latest_result
            .get("deleted")
            .and_then(Value::as_bool)
            .or_else(|| rev.metadata.get("deleted").and_then(Value::as_bool))
            .unwrap_or(false);
        if is_deleted && !include_deleted {
            continue;
        }
        if let Some(vf) = version_filter {
            let item_ver = latest_result
                .get("version_id")
                .and_then(Value::as_str)
                .or_else(|| rev.metadata.get("version_id").and_then(Value::as_str))
                .unwrap_or("");
            if item_ver != vf {
                continue;
            }
        }
        out.push(json!({
            "item_id": rev.item_id,
            "kind": rev.kind,
            "revision": rev.revision,
            "operation_id": rev.operation_id,
            "deleted": is_deleted,
            "data": latest_result,
        }));
    }
    Ok(out)
}

fn dispatch_entity(entity: &str, kind: &str, args: &[String]) -> (Value, i32) {
    let Some(action) = args.first().map(String::as_str) else {
        return err_reply("invalid_input", format!("pm {entity} requires save|delete|get|list"), 2);
    };
    let opts = match parse_opts(&args[1..], &["req", "doc"]) {
        Ok(o) => o,
        Err(msg) => return err_reply("invalid_input", msg, 2),
    };
    let root_opt = opts.single.get("root").map(PathBuf::from);
    let include_deleted = opts.flags.contains("include-deleted");

    match action {
        "save" => {
            let Some(id) = opts.positional.first().map(String::as_str) else {
                return err_reply("invalid_input", format!("pm {entity} save requires ID"), 2);
            };
            let (meta, payload) = match build_record(entity, id, &opts) {
                Ok(v) => v,
                Err(msg) => return err_reply("invalid_input", msg, 2),
            };
            let (project, store) = match resolve_store(root_opt.as_deref(), true) {
                Ok(v) => v,
                Err(msg) => return err_reply("store_error", msg, 5),
            };
            let store_item_id = store_item_id_for(kind, id);
            let expected_revision = match store.get(&store_item_id, None) {
                Ok(rev) => rev.revision,
                Err(RsStoreError::NotFound(_)) => 0,
                Err(e) => return err_reply("store_error", e.to_string(), 5),
            };
            let op_id = opts
                .single
                .get("operation-id")
                .cloned()
                .unwrap_or_else(|| format!("op-{store_item_id}-{}", uuid::Uuid::new_v4()));
            let req = RsSaveRequest {
                schema_version: SCHEMA_VERSION,
                operation_id: op_id,
                item_id: store_item_id.clone(),
                kind: kind.to_string(),
                expected_revision,
                metadata: meta,
                materials: vec![],
                result: payload.clone(),
            };
            match store.save(&project, &req) {
                Ok(receipt) => (
                    json!({
                        "schema_version": 1,
                        "ok": true,
                        "item_id": store_item_id,
                        "kind": kind,
                        "revision": receipt.revision,
                        "operation_id": receipt.operation_id,
                        "outcome": receipt.outcome,
                        "data": payload,
                    }),
                    0,
                ),
                Err(e) => err_reply("store_save_failed", e.to_string(), 4),
            }
        }
        "delete" => {
            let Some(id) = opts.positional.first().map(String::as_str) else {
                return err_reply("invalid_input", format!("pm {entity} delete requires ID"), 2);
            };
            let (project, store) = match resolve_store(root_opt.as_deref(), false) {
                Ok(v) => v,
                Err(msg) => return err_reply("store_error", msg, 3),
            };
            let store_item_id = store_item_id_for(kind, id);
            let rev = match store.get(&store_item_id, None) {
                Ok(r) => r,
                Err(RsStoreError::NotFound(m)) => return err_reply("not_found", m, 3),
                Err(e) => return err_reply("store_error", e.to_string(), 5),
            };
            let mut payload = store
                .outcome(&rev.operation_id)
                .map(|o| o.result)
                .unwrap_or_else(|_| Value::Object(rev.metadata.clone()));
            let mut meta = rev.metadata.clone();
            meta.insert("deleted".into(), json!(true));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("deleted".into(), json!(true));
                if let Some(reason) = opts.single.get("reason") {
                    obj.insert("deleted_reason".into(), json!(reason));
                }
            }
            let op_id = opts
                .single
                .get("operation-id")
                .cloned()
                .unwrap_or_else(|| format!("del-{store_item_id}-{}", uuid::Uuid::new_v4()));
            let req = RsSaveRequest {
                schema_version: SCHEMA_VERSION,
                operation_id: op_id,
                item_id: store_item_id.clone(),
                kind: kind.to_string(),
                expected_revision: rev.revision,
                metadata: meta,
                materials: vec![],
                result: payload.clone(),
            };
            match store.save(&project, &req) {
                Ok(receipt) => (
                    json!({
                        "schema_version": 1,
                        "ok": true,
                        "item_id": store_item_id,
                        "kind": kind,
                        "revision": receipt.revision,
                        "operation_id": receipt.operation_id,
                        "deleted": true,
                        "data": payload,
                    }),
                    0,
                ),
                Err(e) => err_reply("store_save_failed", e.to_string(), 4),
            }
        }
        "get" => {
            let Some(id) = opts.positional.first().map(String::as_str) else {
                return err_reply("invalid_input", format!("pm {entity} get requires ID"), 2);
            };
            let (_project, store) = match resolve_store(root_opt.as_deref(), false) {
                Ok(v) => v,
                Err(msg) => return err_reply("store_error", msg, 3),
            };
            let store_item_id = store_item_id_for(kind, id);
            let rev = match store.get(&store_item_id, None) {
                Ok(r) => r,
                Err(RsStoreError::NotFound(m)) => return err_reply("not_found", m, 3),
                Err(e) => return err_reply("store_error", e.to_string(), 5),
            };
            let data = store
                .outcome(&rev.operation_id)
                .map(|o| o.result)
                .unwrap_or_else(|_| Value::Object(rev.metadata.clone()));
            (
                json!({
                    "schema_version": 1,
                    "ok": true,
                    "item_id": rev.item_id,
                    "kind": rev.kind,
                    "revision": rev.revision,
                    "operation_id": rev.operation_id,
                    "deleted": data.get("deleted").and_then(Value::as_bool).unwrap_or(false),
                    "data": data,
                }),
                0,
            )
        }
        "list" => {
            let version_filter = opts.single.get("version").map(String::as_str);
            let (_project, store) = match resolve_store(root_opt.as_deref(), false) {
                Ok(v) => v,
                Err(_) => {
                    return (
                        json!({"schema_version": 1, "ok": true, "kind": kind, "items": []}),
                        0,
                    );
                }
            };
            match load_kind_records(&store, kind, version_filter, include_deleted) {
                Ok(items) => (
                    json!({"schema_version": 1, "ok": true, "kind": kind, "items": items}),
                    0,
                ),
                Err(msg) => err_reply("store_error", msg, 5),
            }
        }
        other => err_reply("invalid_input", format!("unknown pm {entity} action: {other}"), 2),
    }
}

fn dispatch_batch_save(args: &[String]) -> (Value, i32) {
    let opts = match parse_opts(args, &[]) {
        Ok(o) => o,
        Err(msg) => return err_reply("invalid_input", msg, 2),
    };
    let file_path = match require_nonempty(&opts, "file") {
        Ok(p) => p,
        Err(msg) => return err_reply("invalid_input", msg, 2),
    };
    let root_opt = opts.single.get("root").map(PathBuf::from);
    let raw = match fs::read_to_string(file_path) {
        Ok(s) => s,
        Err(e) => return err_reply("invalid_input", format!("cannot read --file {file_path}: {e}"), 2),
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => return err_reply("invalid_input", format!("invalid JSON in {file_path}: {e}"), 2),
    };
    let entries = if let Some(arr) = parsed.as_array() {
        arr
    } else if let Some(arr) = parsed.get("items").and_then(Value::as_array) {
        arr
    } else {
        return err_reply("invalid_input", "batch-save file must be a JSON array or {\"items\": [...]}", 2);
    };

    let (project, store) = match resolve_store(root_opt.as_deref(), true) {
        Ok(v) => v,
        Err(msg) => return err_reply("store_error", msg, 5),
    };

    let mut results = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            return err_reply("invalid_input", format!("batch entry #{idx} must be an object"), 2);
        };
        let Some(entity) = obj.get("entity").and_then(Value::as_str) else {
            return err_reply("invalid_input", format!("batch entry #{idx} missing entity"), 2);
        };
        let Some(kind) = kind_for_entity(entity) else {
            return err_reply("invalid_input", format!("batch entry #{idx} unsupported entity: {entity}"), 2);
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
            return err_reply("invalid_input", format!("batch entry #{idx} missing id"), 2);
        };
        let action = obj.get("action").and_then(Value::as_str).unwrap_or("save");
        let store_item_id = store_item_id_for(kind, id);
        let cur_rev = match store.get(&store_item_id, None) {
            Ok(r) => Some(r),
            Err(RsStoreError::NotFound(_)) => None,
            Err(e) => return err_reply("store_error", e.to_string(), 5),
        };
        let expected_revision = cur_rev.as_ref().map(|r| r.revision).unwrap_or(0);

        let (meta, payload) = if action == "delete" {
            let Some(rev) = cur_rev else {
                return err_reply("not_found", format!("cannot delete missing item {store_item_id}"), 3);
            };
            let mut p = store
                .outcome(&rev.operation_id)
                .map(|o| o.result)
                .unwrap_or_else(|_| Value::Object(rev.metadata.clone()));
            let mut m = rev.metadata.clone();
            m.insert("deleted".into(), json!(true));
            if let Some(pobj) = p.as_object_mut() {
                pobj.insert("deleted".into(), json!(true));
                if let Some(reason) = obj.get("reason").and_then(Value::as_str) {
                    pobj.insert("deleted_reason".into(), json!(reason));
                }
            }
            (m, p)
        } else {
            let mut p = obj.get("data").cloned().unwrap_or_else(|| json!({}));
            if let Some(pobj) = p.as_object_mut() {
                pobj.entry("deleted".to_string()).or_insert(json!(false));
            }
            let mut m = obj
                .get("metadata")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            m.entry("entity".to_string()).or_insert(json!(entity));
            m.entry("pm_id".to_string()).or_insert(json!(id));
            if let Some(ver) = p.get("version_id").and_then(Value::as_str) {
                if !ver.is_empty() {
                    m.entry("version_id".to_string()).or_insert(json!(ver));
                }
            }
            if let Some(st) = p.get("status").and_then(Value::as_str) {
                if !st.is_empty() {
                    m.entry("status".to_string()).or_insert(json!(st));
                }
            }
            let deleted_flag = p.get("deleted").and_then(Value::as_bool).unwrap_or(false);
            m.insert("deleted".into(), json!(deleted_flag));
            (m, p)
        };

        let op_id = obj
            .get("operation_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("op-{store_item_id}-{}", uuid::Uuid::new_v4()));

        let req = RsSaveRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: op_id,
            item_id: store_item_id.clone(),
            kind: kind.to_string(),
            expected_revision,
            metadata: meta,
            materials: vec![],
            result: payload,
        };
        match store.save(&project, &req) {
            Ok(receipt) => results.push(json!({
                "item_id": store_item_id,
                "kind": kind,
                "revision": receipt.revision,
                "operation_id": receipt.operation_id,
                "outcome": receipt.outcome,
            })),
            Err(e) => return err_reply("store_save_failed", format!("batch entry #{idx} ({store_item_id}): {e}"), 4),
        }
    }

    (
        json!({
            "schema_version": 1,
            "ok": true,
            "saved": results.len(),
            "results": results,
        }),
        0,
    )
}

fn dispatch_summary(args: &[String]) -> (Value, i32) {
    let opts = match parse_opts(args, &[]) {
        Ok(o) => o,
        Err(msg) => return err_reply("invalid_input", msg, 2),
    };
    let root_opt = opts.single.get("root").map(PathBuf::from);
    let version_filter = opts.single.get("version").map(String::as_str);
    let include_deleted = opts.flags.contains("include-deleted");

    let (_project, store) = match resolve_store(root_opt.as_deref(), false) {
        Ok(v) => v,
        Err(_) => {
            return (
                json!({
                    "schema_version": 1,
                    "ok": true,
                    "store_available": false,
                    "versions": [],
                    "features": [],
                    "decisions": [],
                    "explores": [],
                    "runs": [],
                    "req_baselines": [],
                    "wishes": [],
                }),
                0,
            );
        }
    };

    let versions = match load_kind_records(&store, KIND_VERSION, version_filter, include_deleted) {
        Ok(v) => v,
        Err(e) => return err_reply("store_error", e, 5),
    };
    let features = match load_kind_records(&store, KIND_FEATURE, version_filter, include_deleted) {
        Ok(v) => v,
        Err(e) => return err_reply("store_error", e, 5),
    };
    let decisions = match load_kind_records(&store, KIND_DECISION, version_filter, include_deleted) {
        Ok(v) => v,
        Err(e) => return err_reply("store_error", e, 5),
    };
    let explores = match load_kind_records(&store, KIND_EXPLORE, version_filter, include_deleted) {
        Ok(v) => v,
        Err(e) => return err_reply("store_error", e, 5),
    };
    let runs = match load_kind_records(&store, KIND_RUN, version_filter, include_deleted) {
        Ok(v) => v,
        Err(e) => return err_reply("store_error", e, 5),
    };
    let req_baselines = match load_kind_records(&store, KIND_REQ_BASELINE, version_filter, include_deleted) {
        Ok(v) => v,
        Err(e) => return err_reply("store_error", e, 5),
    };
    let wishes: Vec<Value> = store
        .list(Some("wish"), None)
        .unwrap_or_default()
        .into_iter()
        .map(|w| {
            json!({
                "wish_id": w.item_id,
                "head_revision": w.head_revision,
                "projection": w.projection,
            })
        })
        .collect();

    (
        json!({
            "schema_version": 1,
            "ok": true,
            "store_available": true,
            "store_root": store.root().display().to_string(),
            "versions": versions,
            "features": features,
            "decisions": decisions,
            "explores": explores,
            "runs": runs,
            "req_baselines": req_baselines,
            "wishes": wishes,
        }),
        0,
    )
}

pub fn dispatch(args: &[String]) -> (Value, i32) {
    let Some(sub) = args.first().map(String::as_str) else {
        return err_reply("invalid_input", HELP, 2);
    };
    if sub == "--help" || sub == "help" {
        return (json!({"schema_version": 1, "ok": true, "help": HELP}), 0);
    }
    if sub == "summary" {
        return dispatch_summary(&args[1..]);
    }
    if sub == "batch-save" {
        return dispatch_batch_save(&args[1..]);
    }
    if let Some(kind) = kind_for_entity(sub) {
        return dispatch_entity(sub, kind, &args[1..]);
    }
    err_reply("invalid_input", format!("unknown pm command: {sub}\n{HELP}"), 2)
}

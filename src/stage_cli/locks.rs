//! Read-only swimlane freeze-lock query (`xdesign locks [--wish ID] [--store-root PATH] [--json]`).
//!
//! Consumed by `scripts/doc_guard_hook.py` (via `scripts/swimlane_lock.py`) to
//! block out-of-band edits to upstream frozen R / L1 / L2 artifacts while an
//! active run is in a downstream swimlane stage.

use super::{persistent, restore, store, StageError};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    env, fs,
    path::PathBuf,
};
use xdesign::core::{RsFlowRun, RsFlowStatus, RsStageStatus};
use xdesign::storage::{cli, RsStore};

fn stage_layer_rank(stage_id: &str) -> Option<(&'static str, u8)> {
    match stage_id {
        "requirements" => Some(("R", 0)),
        "arch_design" => Some(("L1", 1)),
        "detail_design" => Some(("L2", 2)),
        "design" => Some(("L1/L2", 2)),
        "implement" => Some(("IMPL", 3)),
        "rule_check" => Some(("RULE", 4)),
        "goal_review" => Some(("GOAL", 5)),
        _ => None,
    }
}

fn extract_run_lock(wish_id: &str, flow_id: &str, run: &RsFlowRun) -> Option<Value> {
    if run.status() == RsFlowStatus::Completed {
        return None;
    }
    let cur_stage = run.current().stage_id();
    let (_, cur_rank) = stage_layer_rank(cur_stage)?;
    if cur_rank == 0 {
        return None;
    }

    let mut frozen_layers = Vec::new();
    for freezable in ["requirements", "arch_design", "detail_design", "design"] {
        let Some((layer, rank)) = stage_layer_rank(freezable) else {
            continue;
        };
        if rank >= cur_rank {
            continue;
        }
        let latest_completed = run
            .visits()
            .iter()
            .filter(|v| v.stage_id() == freezable && v.status() == RsStageStatus::Completed)
            .last();
        let Some(visit) = latest_completed else {
            continue;
        };
        let artifacts: BTreeSet<String> = visit
            .artifact_digests()
            .iter()
            .map(|d| d.uri.trim_start_matches("./").to_string())
            .filter(|u| !u.is_empty())
            .collect();
        if !artifacts.is_empty() {
            frozen_layers.push(json!({
                "layer": layer,
                "stage_id": freezable,
                "visit_index": visit.visit_index(),
                "artifact_revision": visit.artifact_revision(),
                "snapshot_digest": visit.artifact_snapshot_digest(),
                "artifacts": artifacts.into_iter().collect::<Vec<_>>(),
            }));
        }
    }

    if frozen_layers.is_empty() {
        return None;
    }

    Some(json!({
        "wish_id": wish_id,
        "flow_id": flow_id,
        "run_id": run.run_id(),
        "status": run.status(),
        "current_stage": cur_stage,
        "frozen_layers": frozen_layers,
    }))
}

fn load_wish_lock(wish_id: &str, store_opt: Option<&RsStore>) -> Result<Option<Value>, StageError> {
    store::wish_id(wish_id)?;
    if let Some(handle) = store_opt {
        if !persistent::item_exists(wish_id, handle)? {
            return Ok(None);
        }
    }
    let stored = match store::load(wish_id, store_opt) {
        Ok(s) => s,
        Err(_) => return Ok(None),
    };
    let run = restore(&stored, Box::new(super::unjudged()), false)?;
    Ok(extract_run_lock(wish_id, &stored.registry.flow_id, &run))
}

pub fn dispatch_locks(args: &[String]) -> Result<(Value, i32), String> {
    let mut wish_filter: Option<String> = None;
    let mut store_root_flag: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => i += 1,
            "--wish" => {
                let v = args.get(i + 1).ok_or("missing value for --wish")?;
                wish_filter = Some(v.clone());
                i += 2;
            }
            "--store-root" | "--root" => {
                let v = args.get(i + 1).ok_or("missing value for --store-root")?;
                store_root_flag = Some(PathBuf::from(v));
                i += 2;
            }
            other if other.starts_with("--wish=") => {
                wish_filter = Some(other["--wish=".len()..].to_string());
                i += 1;
            }
            other if other.starts_with("--store-root=") => {
                store_root_flag = Some(PathBuf::from(&other["--store-root=".len()..]));
                i += 1;
            }
            other => return Err(format!("unknown locks option: {other}")),
        }
    }

    let project = env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|e| e.to_string())?;
    let explicit = store_root_flag
        .or_else(|| env::var_os("XDESIGN_STORE_ROOT").map(PathBuf::from));

    let mut active_runs = Vec::new();
    let mut seen_wishes = BTreeSet::new();

    if let Ok(root) = cli::resolve_store_root(&project, explicit.as_deref(), false) {
        if root.join("store.db").exists() {
            if let Ok(handle) = RsStore::open(&root) {
                let _root_ctx = persistent::RootContext::enter(root.clone());
                let wish_ids: Vec<String> = if let Some(ref wid) = wish_filter {
                    vec![wid.clone()]
                } else {
                    handle
                        .list(Some("wish"), None)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|s| s.item_id)
                        .collect()
                };
                for wid in wish_ids {
                    if let Ok(Some(entry)) = load_wish_lock(&wid, Some(&handle)) {
                        seen_wishes.insert(wid);
                        active_runs.push(entry);
                    }
                }
            }
        }
    }

    // Also inspect legacy cache/xdesign/<wish_id> runs when not already covered by persistent store.
    let cache_root = project.join("cache/xdesign");
    if cache_root.is_dir() && explicit.is_none() {
        let legacy_ids: Vec<String> = if let Some(ref wid) = wish_filter {
            vec![wid.clone()]
        } else {
            fs::read_dir(&cache_root)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.is_dir() && p.join("run.json").is_file() {
                        e.file_name().into_string().ok()
                    } else {
                        None
                    }
                })
                .collect()
        };
        for wid in legacy_ids {
            if seen_wishes.contains(&wid) {
                continue;
            }
            if let Ok(Some(entry)) = load_wish_lock(&wid, None) {
                seen_wishes.insert(wid);
                active_runs.push(entry);
            }
        }
    }

    Ok((
        json!({
            "schema_version": 1,
            "ok": true,
            "active_runs": active_runs,
        }),
        0,
    ))
}

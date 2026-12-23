use super::store::{self, Stored};
use super::StageError;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use xdesign::core::{
    hash_artifact, RsCheckpointOutcome, RsCheckpointSpec, RsCriterionVerdict, RsFlowRun,
    RsJudgeAuthority, RsJudgeVerdict, RsStageStatus,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticExecutorResponse {
    #[serde(default)]
    verdicts: Vec<RsJudgeVerdict>,
    #[serde(default)]
    judgments: Vec<SemanticJudgmentGroup>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    evidence_uris: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticJudgmentGroup {
    checkpoint_id: String,
    verdicts: Vec<RsJudgeVerdict>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActionPluginResponse {
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub produced_artifacts: Vec<String>,
    #[serde(default)]
    pub report_uri: Option<String>,
    #[serde(default)]
    pub details: Value,
}

pub(super) fn upstream_snapshots_map(run: &RsFlowRun) -> Value {
    let mut map = serde_json::Map::new();
    for visit in run.visits() {
        if visit.status() == RsStageStatus::Completed {
            map.insert(
                visit.stage_id().to_owned(),
                json!({
                    "visit_index": visit.visit_index(),
                    "artifact_revision": visit.artifact_revision(),
                    "artifact_snapshot_digest": visit.artifact_snapshot_digest(),
                    "artifacts": visit.artifact_digests(),
                }),
            );
        }
    }
    Value::Object(map)
}

fn prior_verdicts_for_checkpoint(
    run: &RsFlowRun,
    checkpoint_id: &str,
    snapshot_digest: &str,
) -> Vec<RsJudgeVerdict> {
    let mut out = Vec::new();
    for assessment in run.current().assessments() {
        if assessment.checkpoint_id == checkpoint_id
            && assessment.evaluated_snapshot_digest == snapshot_digest
        {
            for verdict in &assessment.judge_verdicts {
                if !out.contains(verdict) {
                    out.push(verdict.clone());
                }
            }
        }
    }
    out
}

fn synthesize_blocked_verdict(
    spec: &RsCheckpointSpec,
    executor_id: &str,
    snapshot_digest: &str,
    reason: String,
) -> RsJudgeVerdict {
    let require_criteria = spec
        .review_policy
        .as_ref()
        .is_some_and(|p| p.require_per_criterion_verdicts);
    let criterion_verdicts = if require_criteria {
        (0..spec.criteria.len())
            .map(|i| RsCriterionVerdict {
                criterion_index: i as u32,
                outcome: RsCheckpointOutcome::Failed,
                rationale: reason.clone(),
                evidence_refs: vec![],
            })
            .collect()
    } else {
        vec![]
    };
    let (payload_schema, payload) = match spec
        .review_policy
        .as_ref()
        .and_then(|p| p.require_payload_schema.clone())
    {
        Some(schema) => (
            Some(schema),
            Some(json!({
                "executor_blocked": true,
                "executor_id": executor_id,
                "reason": reason,
            })),
        ),
        None => (None, None),
    };
    RsJudgeVerdict {
        authority: RsJudgeAuthority::Agent,
        identity: format!("executor:{executor_id}"),
        outcome: RsCheckpointOutcome::Failed,
        rationale: reason,
        artifact_snapshot_digest: snapshot_digest.to_owned(),
        criterion_verdicts,
        out_of_scope_notes: vec![],
        crystallize_candidates: vec![],
        dispatch_ref: None,
        route_lane: None,
        suggested_return_stage: None,
        arbiter: false,
        payload_schema,
        payload,
    }
}

/// Execute frozen semantic executors for active semantic checkpoints that are
/// agent-judgeable and not already supplied by caller `--result`.
pub(super) fn run_semantic_executors(
    stored: &Stored,
    run: &RsFlowRun,
    supplied_checkpoints: &BTreeSet<String>,
) -> Result<BTreeMap<String, Vec<RsJudgeVerdict>>, String> {
    let mut results: BTreeMap<String, Vec<RsJudgeVerdict>> = BTreeMap::new();
    let visit = run.current();
    let stage_id = visit.stage_id();
    let snapshot_digest = visit.artifact_snapshot_digest();
    let reports_dir = format!("{}/reports", store::directory(&stored.registry.wish_id));
    store::state_path(&reports_dir)?;
    fs::create_dir_all(&reports_dir).map_err(|e| format!("cannot create {reports_dir}: {e}"))?;

    let commands = xdesign::simple_flow::resources::command_map(run.plan());
    let prompts: Vec<Value> = run
        .plan()
        .prompts_for_stage(stage_id)
        .into_iter()
        .map(|p| json!(p))
        .collect();
    let upstream_snapshots = upstream_snapshots_map(run);

    for gate in run.active_checkpoints_for_current() {
        if gate.kind != xdesign::core::RsCheckKind::Semantic || !gate.agent_may_judge {
            continue;
        }
        if supplied_checkpoints.contains(&gate.checkpoint_id) {
            continue;
        }
        let Some(sem_exec) = &gate.semantic_executor else {
            continue;
        };
        let nonce = uuid::Uuid::new_v4();
        let prefix = format!(
            "{reports_dir}/semantic_{}_{}_{}",
            gate.checkpoint_id,
            visit.artifact_revision(),
            nonce
        );
        let req_uri = format!("{prefix}.semantic.req.json");
        let resp_uri = format!("{prefix}.semantic.resp.json");
        let stdout_uri = format!("{prefix}.semantic.stdout.log");
        let stderr_uri = format!("{prefix}.semantic.stderr.log");
        let attempt_dir = format!(
            "{}/attempts/semantic-{}-{}",
            store::directory(&stored.registry.wish_id),
            gate.checkpoint_id,
            nonce
        );

        let request_doc = json!({
            "schema_version": 1,
            "wish_id": stored.registry.wish_id,
            "run_id": run.run_id(),
            "flow_id": stored.registry.flow_id,
            "plan_id": run.plan().plan_id,
            "plan_sha256": run.plan().plan_sha256,
            "wish_model_uri": stored.registry.wish_model_uri,
            "run_record_uri": run.run_record_uri(),
            "stage_id": stage_id,
            "visit_index": visit.visit_index(),
            "artifact_revision": visit.artifact_revision(),
            "artifact_snapshot_digest": snapshot_digest,
            "checkpoint_id": gate.checkpoint_id,
            "criteria": gate.criteria,
            "review_policy": gate.review_policy,
            "artifacts": visit.artifact_digests(),
            "prior_verdicts": prior_verdicts_for_checkpoint(run, &gate.checkpoint_id, snapshot_digest),
            "upstream_snapshots": upstream_snapshots,
            "prompts": prompts,
        });
        let req_bytes = serde_json::to_vec_pretty(&request_doc).map_err(|e| e.to_string())?;
        store::write_new(&req_uri, &req_bytes)?;

        let mut command = xdesign::simple_flow::resources::python_command_for_bundle(
            &sem_exec.command_uri,
            sem_exec.bundle.as_ref(),
            &attempt_dir,
            &commands,
        )?;
        command
            .arg("--request")
            .arg(&req_uri)
            .arg("--output")
            .arg(&resp_uri);

        let outcome = xdesign::simple_flow::run_command_with_timeout(
            &mut command,
            xdesign::simple_flow::checker_timeout(),
        )
        .map_err(|e| format!("failed to invoke semantic executor {}: {e}", sem_exec.executor_id))?;

        let _ = store::write_new(&stdout_uri, &outcome.stdout);
        let _ = store::write_new(&stderr_uri, &outcome.stderr);
        let _ = fs::remove_dir_all(&attempt_dir);

        if outcome.timed_out {
            // Timeout leaves this checkpoint Unevaluated (never fabricated Pass or premature Rollback).
            continue;
        }

        let exit_code = if outcome.success {
            0
        } else {
            // Re-run exit status isn't separately exposed on CommandOutcome, so
            // inspect response file to distinguish explicit block (structured failed
            // verdicts or exit-1 marker) vs environment unevaluated (no response).
            if Path::new(&resp_uri).is_file() {
                1
            } else {
                2
            }
        };

        let parsed: Option<SemanticExecutorResponse> = fs::read(&resp_uri)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());

        let mut extracted_verdicts: Vec<RsJudgeVerdict> = Vec::new();
        if let Some(resp) = &parsed {
            if !resp.verdicts.is_empty() {
                extracted_verdicts.extend(resp.verdicts.iter().cloned());
            } else if let Some(group) = resp
                .judgments
                .iter()
                .find(|g| g.checkpoint_id == gate.checkpoint_id)
            {
                extracted_verdicts.extend(group.verdicts.iter().cloned());
            }
            for uri in &resp.evidence_uris {
                let _ = store::artifact_path(uri);
            }
        }

        // Security invariant: an automated semantic executor can NEVER forge
        // Human authority or bypass snapshot binding.
        let has_forged_human = extracted_verdicts
            .iter()
            .any(|v| v.authority != RsJudgeAuthority::Agent);
        if has_forged_human {
            results.insert(
                gate.checkpoint_id.clone(),
                vec![synthesize_blocked_verdict(
                    gate,
                    &sem_exec.executor_id,
                    snapshot_digest,
                    format!(
                        "SecurityViolation: semantic executor '{}' attempted forged human authority",
                        sem_exec.executor_id
                    ),
                )],
            );
            continue;
        }
        let has_stale_snapshot = extracted_verdicts
            .iter()
            .any(|v| v.artifact_snapshot_digest != snapshot_digest);
        if has_stale_snapshot {
            continue;
        }

        if exit_code == 0 {
            if !extracted_verdicts.is_empty() {
                results.insert(gate.checkpoint_id.clone(), extracted_verdicts);
            }
        } else if exit_code == 1 {
            let has_explicit_failed = extracted_verdicts
                .iter()
                .any(|v| v.outcome == RsCheckpointOutcome::Failed);
            if has_explicit_failed {
                results.insert(gate.checkpoint_id.clone(), extracted_verdicts);
            } else {
                let stderr_text = String::from_utf8_lossy(&outcome.stderr).trim().to_owned();
                let summary_text = parsed
                    .as_ref()
                    .and_then(|r| r.summary.clone())
                    .filter(|s| !s.trim().is_empty());
                let diag = summary_text
                    .or_else(|| (!stderr_text.is_empty()).then_some(stderr_text))
                    .unwrap_or_else(|| {
                        format!(
                            "Semantic executor '{}' exited non-zero and blocked submission.",
                            sem_exec.executor_id
                        )
                    });
                // Check if response explicitly signaled unevaluated (e.g. missing offline tool).
                let explicitly_unevaluated = !extracted_verdicts.is_empty()
                    && extracted_verdicts
                        .iter()
                        .all(|v| v.outcome == RsCheckpointOutcome::Unevaluated);
                if explicitly_unevaluated {
                    results.insert(gate.checkpoint_id.clone(), extracted_verdicts);
                } else {
                    results.insert(
                        gate.checkpoint_id.clone(),
                        vec![synthesize_blocked_verdict(
                            gate,
                            &sem_exec.executor_id,
                            snapshot_digest,
                            diag,
                        )],
                    );
                }
            }
        }
        // exit_code == 2 (no response JSON): stays Unevaluated cleanly.
    }

    Ok(results)
}

/// Execute a declarative in-stage action plugin via `xdesign act WISH_ID ACTION_ID`.
pub(super) fn run_stage_action(
    stored: &Stored,
    run: &RsFlowRun,
    action_id: &str,
    dry_run: bool,
    extra_args: &[String],
) -> Result<(ActionPluginResponse, Vec<xdesign::core::RsArtifactDigest>, String), StageError> {
    let stage_id = run.current().stage_id();
    let Some(action) = run.plan().action(action_id) else {
        let allowed: Vec<&str> = run
            .plan()
            .actions_for_stage(stage_id)
            .into_iter()
            .map(|a| a.action_id.as_str())
            .collect();
        return Err(format!(
            "unknown action '{action_id}' (available for stage '{stage_id}': {allowed:?})"
        )
        .into());
    };
    if !action.stages.iter().any(|s| s == stage_id) {
        return Err(format!(
            "action '{action_id}' is only allowed in stages {:?}, not current stage '{stage_id}'",
            action.stages
        )
        .into());
    }

    let nonce = uuid::Uuid::new_v4();
    let actions_dir = format!("{}/actions", store::directory(&stored.registry.wish_id));
    store::state_path(&actions_dir)?;
    fs::create_dir_all(&actions_dir).map_err(|e| format!("cannot create {actions_dir}: {e}"))?;
    let req_uri = format!("{actions_dir}/{action_id}_{nonce}.req.json");
    let resp_uri = format!("{actions_dir}/{action_id}_{nonce}.resp.json");
    let attempt_dir = format!(
        "{}/attempts/action-{action_id}-{nonce}",
        store::directory(&stored.registry.wish_id)
    );

    let prompts: Vec<Value> = run
        .plan()
        .prompts_for_stage(stage_id)
        .into_iter()
        .map(|p| json!(p))
        .collect();
    let request_doc = json!({
        "schema_version": 1,
        "wish_id": stored.registry.wish_id,
        "run_id": run.run_id(),
        "flow_id": stored.registry.flow_id,
        "stage_id": stage_id,
        "visit_index": run.current().visit_index(),
        "artifact_revision": run.current().artifact_revision(),
        "artifact_snapshot_digest": run.current().artifact_snapshot_digest(),
        "wish_model_uri": stored.registry.wish_model_uri,
        "run_record_uri": run.run_record_uri(),
        "action_id": action.action_id,
        "dry_run": dry_run,
        "extra_args": extra_args,
        "current_artifacts": run.current().artifact_digests(),
        "upstream_snapshots": upstream_snapshots_map(run),
        "prompts": prompts,
    });
    store::write_new(
        &req_uri,
        &serde_json::to_vec_pretty(&request_doc).map_err(|e| e.to_string())?,
    )?;

    let commands = xdesign::simple_flow::resources::command_map(run.plan());
    let mut command = xdesign::simple_flow::resources::python_command_for_bundle(
        &action.command_uri,
        action.bundle.as_ref(),
        &attempt_dir,
        &commands,
    )?;
    command
        .arg("--request")
        .arg(&req_uri)
        .arg("--output")
        .arg(&resp_uri);

    let outcome = xdesign::simple_flow::run_command_with_timeout(
        &mut command,
        xdesign::simple_flow::checker_timeout(),
    )
    .map_err(|e| format!("failed to run stage action '{action_id}': {e}"))?;
    let _ = fs::remove_dir_all(&attempt_dir);

    if outcome.timed_out {
        return Err(format!("stage action '{action_id}' timed out").into());
    }
    let resp_bytes = fs::read(&resp_uri).map_err(|e| {
        let stderr = String::from_utf8_lossy(&outcome.stderr);
        format!(
            "stage action '{action_id}' did not produce valid response JSON ({e}); stderr: {}",
            stderr.trim()
        )
    })?;
    let resp: ActionPluginResponse = serde_json::from_slice(&resp_bytes)
        .map_err(|e| format!("invalid response JSON from action '{action_id}': {e}"))?;
    if !matches!(resp.status.as_str(), "ok" | "failed" | "unevaluated") {
        return Err(format!(
            "stage action '{action_id}' returned unsupported status: {}",
            resp.status
        )
        .into());
    }

    let mut digests = Vec::new();
    let mut seen = BTreeSet::new();
    for uri in &resp.produced_artifacts {
        store::artifact_path(uri)?;
        if seen.insert(uri.clone()) {
            digests.push(hash_artifact(uri)?);
        }
    }
    if let Some(report_uri) = resp.report_uri.as_deref() {
        store::state_path(report_uri)?;
    }

    Ok((resp, digests, resp_uri))
}

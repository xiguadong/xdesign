use super::actions::upstream_snapshots_map;
use super::store::Stored;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use xdesign::core::{
    RsAssessmentEntry, RsCheckKind, RsCheckpointOutcome, RsFlowRun, RsFlowStatus,
    RsJudgeAuthority, RsStageStatus,
};

fn latest_assessments_by_checkpoint(
    assessments: &[RsAssessmentEntry],
) -> BTreeMap<&str, &RsAssessmentEntry> {
    let mut latest = BTreeMap::new();
    for entry in assessments {
        latest.insert(entry.checkpoint_id.as_str(), entry);
    }
    latest
}

fn is_human_target_blocked(entry: &RsAssessmentEntry) -> bool {
    entry.judge_verdicts.iter().any(|v| {
        v.authority == RsJudgeAuthority::Human
            && v.outcome == RsCheckpointOutcome::Failed
            && v.payload_schema.as_deref() == Some("xdesign.human_signoff.v1")
            && v.payload
                .as_ref()
                .and_then(|p| p.get("decision"))
                .and_then(Value::as_str)
                == Some("target_blocked")
    })
}

fn is_human_rejected(entry: &RsAssessmentEntry) -> bool {
    entry.outcome == RsCheckpointOutcome::Failed
        && (entry.judged_by == RsJudgeAuthority::Human
            || entry
                .judge_verdicts
                .iter()
                .any(|v| v.authority == RsJudgeAuthority::Human && v.outcome == RsCheckpointOutcome::Failed))
}

/// Strictly read-only full-chain verification audit over a stored run.
/// Never mutates `.xdesign` storage or working tree files.
pub(super) fn verify_run(stored: &Stored, run: &RsFlowRun) -> (Value, i32) {
    let plan = run.plan();
    let plan_valid = plan.validate().is_ok();
    let upstream_drift = run.upstream_design_drift();

    let mut integrity_failures: Vec<String> = Vec::new();
    let mut stage_reports: Vec<Value> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();

    if !plan_valid {
        reasons.push("Frozen plan failed structural validation.".into());
    }
    for d in &upstream_drift {
        reasons.push(format!("WorkspaceDrift: {d}"));
    }

    for (idx, visit) in run.visits().iter().enumerate() {
        let is_current = idx == run.current_visit_index();
        let diags = if visit.status() == RsStageStatus::Completed || is_current {
            visit.artifact_diagnostics()
        } else {
            vec![]
        };
        for d in &diags {
            integrity_failures.push(d.clone());
        }
        let latest = latest_assessments_by_checkpoint(visit.assessments());
        let required = plan.checkpoints_of(visit.stage_id());
        let mut checkpoints_json = Vec::new();
        for gate in &required {
            let assessment = latest.get(gate.checkpoint_id.as_str()).copied();
            let current_match = assessment.is_some_and(|a| {
                a.evaluated_revision == visit.artifact_revision()
                    && a.evaluated_snapshot_digest == visit.artifact_snapshot_digest()
            });
            let status_str = match assessment {
                Some(a) if current_match => match a.outcome {
                    RsCheckpointOutcome::Passed => "passed",
                    RsCheckpointOutcome::Failed => "failed",
                    RsCheckpointOutcome::Unevaluated => "unevaluated",
                },
                Some(_) => "stale",
                None => "missing",
            };
            if visit.status() == RsStageStatus::Completed && status_str != "passed" {
                integrity_failures.push(format!(
                    "completed visit {}[{}] checkpoint {} is {}",
                    visit.stage_id(),
                    visit.visit_index(),
                    gate.checkpoint_id,
                    status_str
                ));
            }
            checkpoints_json.push(json!({
                "checkpoint_id": gate.checkpoint_id,
                "kind": gate.kind,
                "human_only": gate.kind == RsCheckKind::Semantic && gate.human_may_judge && !gate.agent_may_judge,
                "status": status_str,
                "verdict_count": assessment.map_or(0, |a| a.judge_verdicts.len()),
                "rationale": assessment.map(|a| a.rationale.as_str()).unwrap_or(""),
            }));
        }
        stage_reports.push(json!({
            "stage_id": visit.stage_id(),
            "visit_index": visit.visit_index(),
            "status": visit.status(),
            "is_current": is_current,
            "artifact_revision": visit.artifact_revision(),
            "artifact_snapshot_digest": visit.artifact_snapshot_digest(),
            "artifact_count": visit.artifact_digests().len(),
            "returned_from": visit.returned_from(),
            "artifact_diagnostics": diags,
            "checkpoints": checkpoints_json,
        }));
    }

    for f in &integrity_failures {
        reasons.push(format!("IntegrityFailure: {f}"));
    }

    // Inspect current stage state to derive authoritative top-level verdict.
    let current = run.current();
    let current_stage = current.stage_id();
    let is_terminal_stage = plan
        .stage(current_stage)
        .is_some_and(|s| s.completes_flow);
    let current_latest = latest_assessments_by_checkpoint(current.assessments());
    let active_gates = run.active_checkpoints_for_current();

    let mut any_target_blocked = false;
    let mut any_human_rejected = false;
    let mut any_failed = false;
    let mut any_non_human_unpassed = false;
    let mut any_human_pending = false;
    let mut pending_human_checkpoints: Vec<String> = Vec::new();

    // Also inspect the most recent Rejected visit if a human rejection rolled back
    // the run from the terminal stage.
    let mut prior_human_rejected = false;
    for visit in run.visits() {
        if visit.status() == RsStageStatus::Rejected {
            let latest = latest_assessments_by_checkpoint(visit.assessments());
            for entry in latest.values() {
                if entry.evaluated_revision == visit.artifact_revision()
                    && entry.evaluated_snapshot_digest == visit.artifact_snapshot_digest()
                {
                    if is_human_target_blocked(entry) {
                        any_target_blocked = true;
                    } else if is_human_rejected(entry) {
                        prior_human_rejected = true;
                    }
                }
            }
        }
    }

    for gate in &active_gates {
        let is_human_only =
            gate.kind == RsCheckKind::Semantic && gate.human_may_judge && !gate.agent_may_judge;
        let entry = current_latest.get(gate.checkpoint_id.as_str()).copied().filter(|a| {
            a.evaluated_revision == current.artifact_revision()
                && a.evaluated_snapshot_digest == current.artifact_snapshot_digest()
        });
        match entry {
            Some(a) if a.outcome == RsCheckpointOutcome::Passed => {}
            Some(a) if a.outcome == RsCheckpointOutcome::Failed => {
                if is_human_target_blocked(a) {
                    any_target_blocked = true;
                    reasons.push(format!("TargetBlocked({}): {}", gate.checkpoint_id, a.rationale));
                } else if is_human_only || is_human_rejected(a) {
                    any_human_rejected = true;
                    reasons.push(format!("RejectedByHuman({}): {}", gate.checkpoint_id, a.rationale));
                } else {
                    any_failed = true;
                    reasons.push(format!("Failed({}): {}", gate.checkpoint_id, a.rationale));
                }
            }
            Some(a) => {
                if is_human_only {
                    any_human_pending = true;
                    pending_human_checkpoints.push(gate.checkpoint_id.clone());
                } else {
                    any_non_human_unpassed = true;
                    reasons.push(format!("Unevaluated({}): {}", gate.checkpoint_id, a.rationale));
                }
            }
            None => {
                if is_human_only {
                    any_human_pending = true;
                    pending_human_checkpoints.push(gate.checkpoint_id.clone());
                } else {
                    any_non_human_unpassed = true;
                    reasons.push(format!(
                        "NotEvaluated({}): no assessment for revision {}",
                        gate.checkpoint_id,
                        current.artifact_revision()
                    ));
                }
            }
        }
    }

    let (verdict, exit_code) = if !plan_valid || !upstream_drift.is_empty() || !integrity_failures.is_empty() {
        ("BLOCKED", 1)
    } else if any_target_blocked {
        ("TARGET_BLOCKED", 1)
    } else if any_human_rejected {
        ("REJECTED_BY_HUMAN", 1)
    } else if run.status() == RsFlowStatus::Completed {
        ("COMPLETED_SIGNED", 0)
    } else if any_failed {
        ("BLOCKED", 1)
    } else if is_terminal_stage && !any_non_human_unpassed && any_human_pending {
        ("AWAITING_HUMAN_SIGNOFF", 0)
    } else if prior_human_rejected && current.returned_from().is_some() {
        reasons.push("Run was rolled back after human rejection and awaits revised artifacts and re-verification.".into());
        ("NOT_EVALUATED", 1)
    } else {
        ("NOT_EVALUATED", 1)
    };

    let available_actions: Vec<Value> = plan
        .actions_for_stage(current_stage)
        .into_iter()
        .map(|a| {
            json!({
                "action_id": a.action_id,
                "description": a.description,
                "mutates_artifacts": a.mutates_artifacts,
                "auto_record_artifacts": a.auto_record_artifacts,
            })
        })
        .collect();

    let report = json!({
        "schema_version": 1,
        "command": "verify",
        "readonly": true,
        "wish_id": stored.registry.wish_id,
        "run_id": run.run_id(),
        "flow_id": stored.registry.flow_id,
        "plan_id": plan.plan_id,
        "plan_sha256": plan.plan_sha256,
        "run_status": run.status(),
        "current_stage": current_stage,
        "current_visit_index": current.visit_index(),
        "verdict": verdict,
        "pending_human_checkpoints": pending_human_checkpoints,
        "upstream_drift": upstream_drift,
        "integrity_failures": integrity_failures,
        "reasons": reasons,
        "upstream_snapshots": upstream_snapshots_map(run),
        "frozen_prompts": plan.prompts,
        "available_actions": available_actions,
        "stages": stage_reports,
    });
    (report, exit_code)
}

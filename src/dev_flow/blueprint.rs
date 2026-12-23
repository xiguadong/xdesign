use crate::checkpoint::{RsCheckpointExecutorMode, RsCheckpointKind, RsCheckpointLibrary};
use crate::core::{
    sha256_bytes, valid_checker_id, valid_library_id, valid_relative_path, RsCheckKind,
    RsCheckerRuleSpec, RsCheckerSpec, RsCheckpointSpec, RsConformanceKind, RsCustomChecker,
    RsCustomRunner, RsFlowPlan, RsPlanError, RsPromptTemplateRef, RsReviewPolicy,
    RsSemanticExecutorSpec, RsStageActionSpec, RsStageSpec,
};
use crate::simple_flow::{valid_custom_command_uri, RsCheckBindingConfig, RsCheckBindingMode};
use std::collections::{BTreeMap, HashSet};

pub const DEV_FLOW_PLAN_ID: &str = "designedDevFlow";
pub const DEV_FLOW_ID: &str = "dev-flow";
pub const DEV_FLOW_STAGES: [&str; 4] = ["design", "implement", "rule_check", "goal_review"];

pub const DEV_FLOW_V2_PLAN_ID: &str = "designedDevFlowV2";
pub const DEV_FLOW_V2_ID: &str = "dev-flow-v2";
pub const DEV_FLOW_V2_STAGES: [&str; 6] = [
    "requirements",
    "arch_design",
    "detail_design",
    "implement",
    "rule_check",
    "goal_review",
];

pub fn is_dev_flow_plan_id(plan_id: &str) -> bool {
    matches!(plan_id, DEV_FLOW_PLAN_ID | DEV_FLOW_V2_PLAN_ID)
}

pub const DEFAULT_CHECKER_URI: &str = "tools/checks/dev_flow_default.py";

pub const DEFAULT_CHECKER_SCRIPT: &str = r#"#!/usr/bin/env python3
"""Default deterministic syntactic checker for designedDevFlow stages."""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path, PurePosixPath


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def snapshot_digest(artifacts: list[dict]) -> str:
    rows = [(item["uri"], item["sha256"]) for item in artifacts]
    canonical = b"".join(
        uri.encode("utf-8") + b"\0" + digest.encode("ascii") + b"\n"
        for uri, digest in sorted(rows)
    )
    return sha256_bytes(canonical)


def fail_input(message: str) -> None:
    print(f"dev_flow_default: unevaluated: {message}", file=sys.stderr)
    raise SystemExit(2)


def main() -> int:
    parser = argparse.ArgumentParser(description="Default dev-flow syntactic checker")
    parser.add_argument("--list-inputs", action="store_true")
    parser.add_argument("--wish-model")
    parser.add_argument("--record")
    parser.add_argument("--checker-id")
    parser.add_argument("--plan-id")
    parser.add_argument("--plan-uri")
    parser.add_argument("--plan-sha256")
    parser.add_argument("--stage")
    parser.add_argument("--artifact-revision", type=int)
    parser.add_argument("--snapshot-digest")
    parser.add_argument("--report")
    args = parser.parse_args()
    if args.list_inputs:
        print("[]")
        return 0
    for field in (
        "wish_model",
        "record",
        "checker_id",
        "plan_id",
        "plan_uri",
        "plan_sha256",
        "stage",
        "artifact_revision",
        "snapshot_digest",
        "report",
    ):
        if getattr(args, field) is None:
            fail_input(f"--{field.replace('_', '-')} is required")
    if args.plan_id not in ("designedDevFlow", "designedDevFlowV2"):
        fail_input(f"unsupported plan_id: {args.plan_id}")
    root = Path.cwd().resolve()
    plan_path = (root / args.plan_uri).resolve()
    if not plan_path.is_file():
        fail_input(f"missing plan: {args.plan_uri}")
    plan_bytes = plan_path.read_bytes()
    if sha256_bytes(plan_bytes) != args.plan_sha256:
        fail_input("plan digest mismatch")
    record_path = (root / args.record).resolve()
    if not record_path.is_file():
        fail_input(f"missing record: {args.record}")
    record_bytes = record_path.read_bytes()
    record = json.loads(record_bytes.decode("utf-8"))
    if (
        record.get("plan_id") != args.plan_id
        or record.get("plan_uri") != args.plan_uri
        or record.get("plan_sha256") != args.plan_sha256
    ):
        fail_input("record does not match plan")
    wish_path = (root / args.wish_model).resolve()
    if not wish_path.is_file():
        fail_input(f"missing wish model: {args.wish_model}")
    wish_bytes = wish_path.read_bytes()
    visits = record.get("visits", [])
    idx = record.get("current_visit")
    if not isinstance(idx, int) or not (0 <= idx < len(visits)):
        fail_input("invalid current_visit")
    visit = visits[idx]
    if visit.get("stage_id") != args.stage:
        fail_input("stage mismatch")
    if visit.get("artifact_revision") != args.artifact_revision:
        fail_input("artifact_revision mismatch")
    if visit.get("artifact_snapshot_digest") != args.snapshot_digest:
        fail_input("snapshot_digest mismatch")
    artifacts = visit.get("artifact_digests", [])
    input_sha256 = {
        args.wish_model: sha256_bytes(wish_bytes),
        args.record: sha256_bytes(record_bytes),
        args.plan_uri: sha256_bytes(plan_bytes),
    }
    uris = []
    for item in artifacts:
        uri = item["uri"]
        digest = item["sha256"]
        pure = PurePosixPath(uri)
        if pure.is_absolute() or ".." in pure.parts or pure.as_posix() != uri:
            fail_input(f"invalid artifact uri: {uri}")
        path = (root / uri).resolve()
        if not path.is_relative_to(root) or not path.is_file():
            fail_input(f"missing artifact: {uri}")
        raw = path.read_bytes()
        if sha256_bytes(raw) != digest:
            fail_input(f"artifact digest mismatch: {uri}")
        input_sha256[uri] = digest
        uris.append(uri)
    if snapshot_digest(artifacts) != args.snapshot_digest:
        fail_input("canonical snapshot digest mismatch")
    visit_id = f"{visit['stage_id']}[{visit.get('visit_index')}]"
    r1_failures = [] if visit.get("stage_id") == args.stage else [f"No current visit for {args.stage}."]
    r2_failures = [] if uris else [f"Current visit {visit_id} records no artifact URI."]
    rules = [
        {
            "rule_id": "visit-exists",
            "verdict": "failed" if r1_failures else "passed",
            "inputs": [args.record],
            "observed": {"visit_id": visit_id, "stage_id": args.stage},
            "failures": r1_failures,
        },
        {
            "rule_id": "artifacts-of-current-visit-exist",
            "verdict": "failed" if r2_failures else "passed",
            "inputs": [args.record] + uris,
            "observed": {"visit_id": visit_id, "artifact_uris": uris},
            "failures": r2_failures,
        },
    ]
    report = {
        "checker_id": args.checker_id,
        "stage": args.stage,
        "artifact_revision": args.artifact_revision,
        "snapshot_digest": args.snapshot_digest,
        "report_uri": args.report,
        "overall_verdict": "passed" if all(r["verdict"] == "passed" for r in rules) else "failed",
        "rules": rules,
        "input_sha256": dict(sorted(input_sha256.items())),
    }
    report_path = (root / args.report).resolve()
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
"#;

pub fn default_syntactic_checkpoint_id(stage_id: &str) -> Option<&'static str> {
    match stage_id {
        "requirements" => Some("reqSyntacticAccepted"),
        "arch_design" => Some("archSyntacticAccepted"),
        "detail_design" => Some("detailSyntacticAccepted"),
        "design" => Some("designSyntacticAccepted"),
        "implement" => Some("implSyntacticAccepted"),
        "rule_check" => Some("ruleSyntacticAccepted"),
        "goal_review" => Some("goalEvidenceAccepted"),
        _ => None,
    }
}

pub fn default_syntactic_checker_id(stage_id: &str) -> Option<&'static str> {
    match stage_id {
        "requirements" => Some("reqSyntacticCheck"),
        "arch_design" => Some("archSyntacticCheck"),
        "detail_design" => Some("detailSyntacticCheck"),
        "design" => Some("designSyntacticCheck"),
        "implement" => Some("implSyntacticCheck"),
        "rule_check" => Some("ruleSyntacticCheck"),
        "goal_review" => Some("goalEvidenceCheck"),
        _ => None,
    }
}

pub fn fixed_semantic_checkpoint_ids(stage_id: &str) -> &'static [&'static str] {
    match stage_id {
        "requirements" => &["reqSemanticAccepted"],
        "arch_design" => &["archSemanticAccepted"],
        "detail_design" => &["detailSemanticAccepted"],
        "design" => &["designFormatAccepted", "designSemanticAccepted"],
        "implement" => &[],
        "rule_check" => &["ruleFormatAccepted", "ruleSemanticAccepted"],
        "goal_review" => &["goalPanelAccepted", "humanReleaseAccepted"],
        _ => &[],
    }
}

pub fn all_default_checkpoint_ids() -> [&'static str; 10] {
    [
        "designSyntacticAccepted",
        "designFormatAccepted",
        "designSemanticAccepted",
        "implSyntacticAccepted",
        "ruleSyntacticAccepted",
        "ruleFormatAccepted",
        "ruleSemanticAccepted",
        "goalEvidenceAccepted",
        "goalPanelAccepted",
        "humanReleaseAccepted",
    ]
}

pub fn all_v2_default_checkpoint_ids() -> [&'static str; 12] {
    [
        "reqSyntacticAccepted",
        "reqSemanticAccepted",
        "archSyntacticAccepted",
        "archSemanticAccepted",
        "detailSyntacticAccepted",
        "detailSemanticAccepted",
        "implSyntacticAccepted",
        "ruleSyntacticAccepted",
        "ruleSemanticAccepted",
        "goalEvidenceAccepted",
        "goalPanelAccepted",
        "humanReleaseAccepted",
    ]
}

fn default_checker(stage_id: &str) -> RsCheckerSpec {
    RsCheckerSpec {
        checker_id: default_syntactic_checker_id(stage_id)
            .expect("known dev-flow stage")
            .into(),
        command_uri: DEFAULT_CHECKER_URI.into(),
        bundle: None,
        establishes: vec![RsConformanceKind::ArtifactPresence],
        rules: vec![
            RsCheckerRuleSpec {
                rule_id: "visit-exists".into(),
                condition: "The checked stage has a current visit in the run record.".into(),
                reads: vec!["runtime run record JSON".into()],
            },
            RsCheckerRuleSpec {
                rule_id: "artifacts-of-current-visit-exist".into(),
                condition: "The current visit records at least one artifact URI and every recorded artifact exists at that URI.".into(),
                reads: vec!["runtime run record JSON".into(), "recorded artifact URIs".into()],
            },
        ],
        custom: None,
    }
}

fn syntactic_gate(stage_id: &str) -> RsCheckpointSpec {
    RsCheckpointSpec {
        checkpoint_id: default_syntactic_checkpoint_id(stage_id)
            .expect("known dev-flow stage")
            .into(),
        stage_id: stage_id.into(),
        kind: RsCheckKind::Syntactic,
        criteria: vec![format!(
            "All deterministic syntactic checks declared for stage '{stage_id}' pass on the current artifact snapshot."
        )],
        checker: Some(default_checker(stage_id)),
        agent_may_judge: false,
        human_may_judge: false,
        library: None,
        review_policy: None,
        semantic_executor: None,
    }
}

fn format_policy() -> RsReviewPolicy {
    RsReviewPolicy {
        min_judges: 1,
        required_approvals: 1,
        require_distinct_judges: false,
        require_independent_judge: false,
        require_per_criterion_verdicts: false,
        enforce_goal_scope: true,
        allow_lane_scaling: false,
        allow_arbiter_tiebreak: false,
        require_payload_schema: None,
    }
}

fn panel_policy(min_judges: u32) -> RsReviewPolicy {
    RsReviewPolicy {
        min_judges,
        required_approvals: min_judges,
        require_distinct_judges: true,
        require_independent_judge: true,
        require_per_criterion_verdicts: true,
        enforce_goal_scope: true,
        allow_lane_scaling: false,
        allow_arbiter_tiebreak: false,
        require_payload_schema: None,
    }
}

fn v2_bidirectional_policy(allow_lane_scaling: bool) -> RsReviewPolicy {
    RsReviewPolicy {
        min_judges: 2,
        required_approvals: 2,
        require_distinct_judges: true,
        require_independent_judge: true,
        require_per_criterion_verdicts: true,
        enforce_goal_scope: true,
        allow_lane_scaling,
        allow_arbiter_tiebreak: true,
        require_payload_schema: None,
    }
}

fn human_release_policy() -> RsReviewPolicy {
    RsReviewPolicy {
        min_judges: 1,
        required_approvals: 1,
        require_distinct_judges: true,
        require_independent_judge: false,
        require_per_criterion_verdicts: false,
        enforce_goal_scope: true,
        allow_lane_scaling: false,
        allow_arbiter_tiebreak: false,
        require_payload_schema: None,
    }
}

/// The designed `dev-flow` blueprint before `freeze` binds its bytes.
pub fn designed_dev_flow_plan() -> RsFlowPlan {
    RsFlowPlan {
        plan_id: DEV_FLOW_PLAN_ID.into(),
        plan_uri: String::new(),
        plan_sha256: String::new(),
        initial_stage_id: "design".into(),
        stages: vec![
            RsStageSpec {
                stage_id: "design".into(),
                next_stage_ids: vec!["implement".into()],
                exit_checkpoint_ids: vec![
                    "designSyntacticAccepted".into(),
                    "designFormatAccepted".into(),
                    "designSemanticAccepted".into(),
                ],
                completes_flow: false,
                on_reject_stage_id: None,
            },
            RsStageSpec {
                stage_id: "implement".into(),
                next_stage_ids: vec!["rule_check".into()],
                exit_checkpoint_ids: vec!["implSyntacticAccepted".into()],
                completes_flow: false,
                on_reject_stage_id: None,
            },
            RsStageSpec {
                stage_id: "rule_check".into(),
                next_stage_ids: vec!["goal_review".into()],
                exit_checkpoint_ids: vec![
                    "ruleSyntacticAccepted".into(),
                    "ruleFormatAccepted".into(),
                    "ruleSemanticAccepted".into(),
                ],
                completes_flow: false,
                on_reject_stage_id: Some("design".into()),
            },
            RsStageSpec {
                stage_id: "goal_review".into(),
                next_stage_ids: vec![],
                exit_checkpoint_ids: vec![
                    "goalEvidenceAccepted".into(),
                    "goalPanelAccepted".into(),
                    "humanReleaseAccepted".into(),
                ],
                completes_flow: true,
                on_reject_stage_id: Some("design".into()),
            },
        ],
        checkpoints: vec![
            syntactic_gate("design"),
            RsCheckpointSpec {
                checkpoint_id: "designFormatAccepted".into(),
                stage_id: "design".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Design documents satisfy required structure, anchor naming, glossary rules, diagram captions, and receipt schema.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(format_policy()),
                semantic_executor: None,
            },
            RsCheckpointSpec {
                checkpoint_id: "designSemanticAccepted".into(),
                stage_id: "design".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Clean-room implementability: an engineer reading only the design documents can produce a compilable, boundary-complete implementation without reverse-engineering source code.".into(),
                    "Architecture boundaries, error handling, invariants, and one-way-door decisions are sound and scoped strictly to the current goal manifest.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(panel_policy(3)),
                semantic_executor: None,
            },
            syntactic_gate("implement"),
            syntactic_gate("rule_check"),
            RsCheckpointSpec {
                checkpoint_id: "ruleFormatAccepted".into(),
                stage_id: "rule_check".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Updated documents and rule-check receipts satisfy required formatting, links, and schema conventions.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(format_policy()),
                semantic_executor: None,
            },
            RsCheckpointSpec {
                checkpoint_id: "ruleSemanticAccepted".into(),
                stage_id: "rule_check".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "The implementation is faithfully derivable from the current design documents without undocumented assumptions.".into(),
                    "Tests cover critical paths and negative boundaries within the declared goal scope.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(panel_policy(3)),
                semantic_executor: None,
            },
            syntactic_gate("goal_review"),
            RsCheckpointSpec {
                checkpoint_id: "goalPanelAccepted".into(),
                stage_id: "goal_review".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "All in-scope acceptance conditions in the current goal manifest are supported by exact, revision-bound evidence.".into(),
                    "Verification reporting is honest with explicit deferred items and no hidden regressions or relaxed targets.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(panel_policy(4)),
                semantic_executor: None,
            },
            RsCheckpointSpec {
                checkpoint_id: "humanReleaseAccepted".into(),
                stage_id: "goal_review".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Human owner reviewed one-way-door changes, panel summary, and residual risks and explicitly authorized release (or rejected back to design).".into(),
                ],
                checker: None,
                agent_may_judge: false,
                human_may_judge: true,
                library: None,
                review_policy: Some(human_release_policy()),
                semantic_executor: None,
            },
        ],
        actions: vec![],
        prompts: vec![],
    }
}

/// The 6-stage `dev-flow-v2` blueprint separating requirements, L1 architecture,
/// and L2 detailed design before implementation, rule checks, and goal review.
pub fn designed_dev_flow_v2_plan() -> RsFlowPlan {
    RsFlowPlan {
        plan_id: DEV_FLOW_V2_PLAN_ID.into(),
        plan_uri: String::new(),
        plan_sha256: String::new(),
        initial_stage_id: "requirements".into(),
        stages: vec![
            RsStageSpec {
                stage_id: "requirements".into(),
                next_stage_ids: vec!["arch_design".into()],
                exit_checkpoint_ids: vec![
                    "reqSyntacticAccepted".into(),
                    "reqSemanticAccepted".into(),
                ],
                completes_flow: false,
                on_reject_stage_id: None,
            },
            RsStageSpec {
                stage_id: "arch_design".into(),
                next_stage_ids: vec!["detail_design".into()],
                exit_checkpoint_ids: vec![
                    "archSyntacticAccepted".into(),
                    "archSemanticAccepted".into(),
                ],
                completes_flow: false,
                on_reject_stage_id: None,
            },
            RsStageSpec {
                stage_id: "detail_design".into(),
                next_stage_ids: vec!["implement".into()],
                exit_checkpoint_ids: vec![
                    "detailSyntacticAccepted".into(),
                    "detailSemanticAccepted".into(),
                ],
                completes_flow: false,
                on_reject_stage_id: None,
            },
            RsStageSpec {
                stage_id: "implement".into(),
                next_stage_ids: vec!["rule_check".into()],
                exit_checkpoint_ids: vec!["implSyntacticAccepted".into()],
                completes_flow: false,
                on_reject_stage_id: None,
            },
            RsStageSpec {
                stage_id: "rule_check".into(),
                next_stage_ids: vec!["goal_review".into()],
                exit_checkpoint_ids: vec![
                    "ruleSyntacticAccepted".into(),
                    "ruleSemanticAccepted".into(),
                ],
                completes_flow: false,
                on_reject_stage_id: Some("detail_design".into()),
            },
            RsStageSpec {
                stage_id: "goal_review".into(),
                next_stage_ids: vec![],
                exit_checkpoint_ids: vec![
                    "goalEvidenceAccepted".into(),
                    "goalPanelAccepted".into(),
                    "humanReleaseAccepted".into(),
                ],
                completes_flow: true,
                on_reject_stage_id: Some("detail_design".into()),
            },
        ],
        checkpoints: vec![
            syntactic_gate("requirements"),
            RsCheckpointSpec {
                checkpoint_id: "reqSemanticAccepted".into(),
                stage_id: "requirements".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Confirm: the decomposed structured requirements, acceptance criteria, oracles, and independent test vectors satisfy the original wish without scope drift.".into(),
                    "Falsify: no ambiguous glossary terms, hidden contradictions, untestable claims, or unapproved scope reductions remain.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(v2_bidirectional_policy(false)),
                semantic_executor: None,
            },
            syntactic_gate("arch_design"),
            RsCheckpointSpec {
                checkpoint_id: "archSemanticAccepted".into(),
                stage_id: "arch_design".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Confirm: L1 module decomposition, unidirectional dependencies, and boundary ports allocate every frozen requirement cleanly.".into(),
                    "Falsify: no implicit cross-module coupling, broken performance/resource assumptions, or scope leakage exists.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(v2_bidirectional_policy(false)),
                semantic_executor: None,
            },
            syntactic_gate("detail_design"),
            RsCheckpointSpec {
                checkpoint_id: "detailSemanticAccepted".into(),
                stage_id: "detail_design".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Confirm: generated interfaces, invariants, and executable behavior specifications support every in-scope requirement and goal.".into(),
                    "Falsify: deletion, merge, and replacement alternatives plus boundary/failure counterexamples are addressed without unresolved P0 defects.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(v2_bidirectional_policy(false)),
                semantic_executor: None,
            },
            syntactic_gate("implement"),
            syntactic_gate("rule_check"),
            RsCheckpointSpec {
                checkpoint_id: "ruleSemanticAccepted".into(),
                stage_id: "rule_check".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "The implementation conforms to frozen requirements, L1 boundaries, and L2 interfaces without undocumented assumptions.".into(),
                    "Executed tests cover positive witnesses, negative boundaries, and failure recovery within declared goal scope.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(v2_bidirectional_policy(true)),
                semantic_executor: None,
            },
            syntactic_gate("goal_review"),
            RsCheckpointSpec {
                checkpoint_id: "goalPanelAccepted".into(),
                stage_id: "goal_review".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "All in-scope acceptance conditions in the frozen requirements and goal manifest are backed by revision-bound real evidence.".into(),
                    "Verification reporting is honest with explicit deferred items, external oracle checks, and zero hidden regressions.".into(),
                ],
                checker: None,
                agent_may_judge: true,
                human_may_judge: true,
                library: None,
                review_policy: Some(panel_policy(3)),
                semantic_executor: None,
            },
            RsCheckpointSpec {
                checkpoint_id: "humanReleaseAccepted".into(),
                stage_id: "goal_review".into(),
                kind: RsCheckKind::Semantic,
                criteria: vec![
                    "Human owner reviewed one-way-door decisions, panel evidence, and residual risks and explicitly authorized release (or rejected/marked target_blocked).".into(),
                ],
                checker: None,
                agent_may_judge: false,
                human_may_judge: true,
                library: None,
                review_policy: Some(human_release_policy()),
                semantic_executor: None,
            },
        ],
        actions: vec![],
        prompts: vec![],
    }
}

fn build_syntactic_checkpoint_from_library(
    checkpoint_id: String,
    stage_id: &str,
    entry: &crate::checkpoint::RsCheckpointEntry,
    builtin: bool,
    existing_checker_ids: &mut HashSet<String>,
) -> Result<(RsCheckpointSpec, Vec<String>), String> {
    if entry.kind != RsCheckpointKind::Syntactic {
        return Err(format!(
            "checkpoint {checkpoint_id}: kind mismatch; library checkpoint {} is semantic but the gate is syntactic",
            entry.checkpoint_id
        ));
    }
    let executor = entry.executor.as_ref().ok_or_else(|| {
        format!(
            "checkpoint {}: syntactic library entry has no executor",
            entry.checkpoint_id
        )
    })?;
    if executor.mode != RsCheckpointExecutorMode::Script {
        return Err(format!(
            "checkpoint {}: agent CLI executors are no longer supported",
            entry.checkpoint_id
        ));
    }
    let command_uri = executor
        .command_uri
        .as_deref()
        .ok_or_else(|| {
            format!(
                "checkpoint {}: script executor has no command_uri",
                entry.checkpoint_id
            )
        })?
        .to_owned();
    if !builtin && !valid_custom_command_uri(&command_uri) {
        return Err(format!(
            "checkpoint {}: library script does not exist: {command_uri}",
            entry.checkpoint_id
        ));
    }
    let base_checker_id = entry
        .checker_id
        .clone()
        .unwrap_or_else(|| entry.checkpoint_id.clone());
    if !valid_checker_id(&base_checker_id) {
        return Err(format!(
            "checkpoint {}: invalid checker_id: {base_checker_id}",
            entry.checkpoint_id
        ));
    }
    if !existing_checker_ids.insert(base_checker_id.clone()) {
        return Err(format!(
            "duplicate checker_id across dev-flow plan: {base_checker_id}"
        ));
    }
    let bundle = if builtin {
        None
    } else {
        Some(crate::simple_flow::resources::project_bundle(
            &command_uri,
            &executor.files,
            executor.python.as_deref(),
        )?)
    };
    let spec = RsCheckpointSpec {
        checkpoint_id,
        stage_id: stage_id.to_owned(),
        kind: RsCheckKind::Syntactic,
        criteria: vec![format!(
            "Library syntactic checkpoint '{}' passes all declared rules.",
            entry.checkpoint_id
        )],
        checker: Some(RsCheckerSpec {
            checker_id: base_checker_id,
            command_uri,
            bundle,
            establishes: vec![RsConformanceKind::ArtifactPresence],
            rules: entry.rules.clone(),
            custom: Some(RsCustomChecker {
                runner: RsCustomRunner::Process,
                cli: None,
                model: None,
            }),
        }),
        agent_may_judge: false,
        human_may_judge: false,
        library: Some(entry.checkpoint_id.clone()),
        review_policy: None,
        semantic_executor: None,
    };
    Ok((spec, entry.inputs.clone()))
}

/// Apply `checks[]`, multi-syntactic `stage_checks[]`, declarative `actions[]`,
/// and controlled `prompts[]` bindings to an unfrozen `dev-flow` or `dev-flow-v2`
/// plan. Returns per-stage unioned library inputs.
pub fn apply_dev_flow_check_bindings(
    plan: &mut RsFlowPlan,
    config: &RsCheckBindingConfig,
    library: Option<&RsCheckpointLibrary>,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    if config.schema_version != 1 {
        return Err(format!(
            "unsupported check binding schema_version {} (expected 1)",
            config.schema_version
        ));
    }
    let is_v2 = plan.plan_id == DEV_FLOW_V2_PLAN_ID;
    let valid_stages: &[&str] = if is_v2 {
        &DEV_FLOW_V2_STAGES
    } else {
        &DEV_FLOW_STAGES
    };
    let valid_ids: Vec<&str> = if is_v2 {
        all_v2_default_checkpoint_ids().to_vec()
    } else {
        all_default_checkpoint_ids().to_vec()
    };
    let mut seen_checks = HashSet::new();
    for binding in &config.checks {
        if !seen_checks.insert(binding.checkpoint_id.as_str()) {
            return Err(format!(
                "duplicate check binding for checkpoint {}",
                binding.checkpoint_id
            ));
        }
        if !valid_ids.contains(&binding.checkpoint_id.as_str()) {
            return Err(format!(
                "unknown checkpoint in dev-flow check bindings: {}",
                binding.checkpoint_id
            ));
        }
        if binding.mode == RsCheckBindingMode::Cli
            || (binding.cli.is_some() || binding.model.is_some())
        {
            return Err(format!(
                "checkpoint {}: cli and model bindings are not supported",
                binding.checkpoint_id
            ));
        }
        if binding.mode != RsCheckBindingMode::Command
            && (!binding.files.is_empty() || binding.python.is_some())
        {
            return Err(
                "files and python belong to command bindings or the selected library executor"
                    .into(),
            );
        }
    }

    let mut seen_stages = HashSet::new();
    for sc in &config.stage_checks {
        if !valid_stages.contains(&sc.stage_id.as_str()) {
            return Err(format!("unknown stage_id in stage_checks: {}", sc.stage_id));
        }
        if !seen_stages.insert(sc.stage_id.as_str()) {
            return Err(format!(
                "duplicate stage_checks entry for stage {}",
                sc.stage_id
            ));
        }
        if sc.library_ids.is_empty() {
            return Err(format!(
                "stage_checks for stage {} must declare at least one library_id",
                sc.stage_id
            ));
        }
        let default_syn = default_syntactic_checkpoint_id(&sc.stage_id).unwrap();
        if seen_checks.contains(default_syn) {
            return Err(format!(
                "stage {} cannot bind both stage_checks and checks[{default_syn}]",
                sc.stage_id
            ));
        }
        let mut seen_libs = HashSet::new();
        for lib_id in &sc.library_ids {
            if !valid_library_id(lib_id) {
                return Err(format!(
                    "stage {}: invalid library_id in stage_checks: {lib_id}",
                    sc.stage_id
                ));
            }
            if !seen_libs.insert(lib_id.as_str()) {
                return Err(format!(
                    "stage {}: duplicate library_id in stage_checks: {lib_id}",
                    sc.stage_id
                ));
            }
        }
    }

    let mut library_inputs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut checker_ids_used: HashSet<String> = HashSet::new();

    // Seed checker ids from syntactic checkpoints that are NOT replaced.
    let replaced_stages: HashSet<&str> = config
        .stage_checks
        .iter()
        .map(|s| s.stage_id.as_str())
        .collect();
    let replaced_checkpoints: HashSet<&str> = config
        .checks
        .iter()
        .filter(|b| matches!(b.mode, RsCheckBindingMode::Library))
        .map(|b| b.checkpoint_id.as_str())
        .collect();
    for gate in &plan.checkpoints {
        if let Some(checker) = &gate.checker {
            if !replaced_stages.contains(gate.stage_id.as_str())
                && !replaced_checkpoints.contains(gate.checkpoint_id.as_str())
            {
                checker_ids_used.insert(checker.checker_id.clone());
            }
        }
    }

    // Apply per-checkpoint bindings in `config.checks`.
    for binding in &config.checks {
        match binding.mode {
            RsCheckBindingMode::Default => {}
            RsCheckBindingMode::Omit => {
                if !matches!(
                    binding.checkpoint_id.as_str(),
                    "designFormatAccepted" | "ruleFormatAccepted"
                ) {
                    return Err(format!(
                        "checkpoint {}: only optional format checkpoints (designFormatAccepted, ruleFormatAccepted) may use mode 'omit'",
                        binding.checkpoint_id
                    ));
                }
                plan.checkpoints
                    .retain(|g| g.checkpoint_id != binding.checkpoint_id);
                for stage in &mut plan.stages {
                    stage
                        .exit_checkpoint_ids
                        .retain(|id| id != &binding.checkpoint_id);
                }
            }
            RsCheckBindingMode::Cli => unreachable!("rejected above"),
            RsCheckBindingMode::Command => {
                let command_uri = binding.command_uri.as_deref().ok_or_else(|| {
                    format!(
                        "checkpoint {}: command mode requires a command_uri",
                        binding.checkpoint_id
                    )
                })?;
                if !valid_custom_command_uri(command_uri) {
                    return Err(format!(
                        "checkpoint {}: command mode requires a normalized project-relative .py command_uri that exists: {command_uri}",
                        binding.checkpoint_id
                    ));
                }
                let gate = plan
                    .checkpoints
                    .iter_mut()
                    .find(|g| g.checkpoint_id == binding.checkpoint_id)
                    .ok_or_else(|| format!("missing checkpoint {}", binding.checkpoint_id))?;
                if gate.kind == RsCheckKind::Semantic {
                    if !gate.agent_may_judge {
                        return Err(format!(
                            "checkpoint {} is human-only and cannot bind a semantic executor",
                            binding.checkpoint_id
                        ));
                    }
                    let bundle = crate::simple_flow::resources::project_bundle(
                        command_uri,
                        &binding.files,
                        binding.python.as_deref(),
                    )?;
                    gate.semantic_executor = Some(RsSemanticExecutorSpec {
                        executor_id: format!("sem_{}", binding.checkpoint_id),
                        command_uri: command_uri.to_owned(),
                        bundle: Some(bundle),
                    });
                } else {
                    let checker = gate.checker.as_mut().ok_or_else(|| {
                        format!(
                            "checkpoint {} is not a syntactic gate",
                            binding.checkpoint_id
                        )
                    })?;
                    checker.bundle = Some(crate::simple_flow::resources::project_bundle(
                        command_uri,
                        &binding.files,
                        binding.python.as_deref(),
                    )?);
                    checker.command_uri = command_uri.to_owned();
                    checker.custom = Some(RsCustomChecker {
                        runner: RsCustomRunner::Process,
                        cli: None,
                        model: None,
                    });
                }
            }
            RsCheckBindingMode::Library => {
                let library = library.ok_or_else(|| {
                    format!(
                        "checkpoint {}: library bindings require the project checkpoint library",
                        binding.checkpoint_id
                    )
                })?;
                let library_id = binding
                    .library_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| {
                        format!(
                            "checkpoint {}: library mode requires a library_id",
                            binding.checkpoint_id
                        )
                    })?;
                if !valid_library_id(library_id) {
                    return Err(format!(
                        "checkpoint {}: invalid library_id: {library_id}",
                        binding.checkpoint_id
                    ));
                }
                let (entry, builtin) = library.entry(library_id).ok_or_else(|| {
                    format!(
                        "checkpoint {}: unknown library checkpoint: {library_id}",
                        binding.checkpoint_id
                    )
                })?;
                let gate_idx = plan
                    .checkpoints
                    .iter()
                    .position(|g| g.checkpoint_id == binding.checkpoint_id)
                    .ok_or_else(|| format!("missing checkpoint {}", binding.checkpoint_id))?;
                let gate_kind = plan.checkpoints[gate_idx].kind;
                let stage_id = plan.checkpoints[gate_idx].stage_id.clone();
                if gate_kind == RsCheckKind::Semantic {
                    if entry.kind != RsCheckpointKind::Semantic {
                        return Err(format!(
                            "checkpoint {}: kind mismatch; library checkpoint {library_id} is syntactic but the gate is semantic",
                            binding.checkpoint_id
                        ));
                    }
                    let judges = entry.judges.as_ref().ok_or_else(|| {
                        format!("checkpoint {library_id}: semantic library entry has no judges")
                    })?;
                    if !(judges.agent || judges.human) {
                        return Err(format!(
                            "checkpoint {library_id}: semantic library entry permits no judge"
                        ));
                    }
                    if binding.checkpoint_id == "humanReleaseAccepted"
                        && (judges.agent || !judges.human)
                    {
                        return Err(
                            "checkpoint humanReleaseAccepted must remain human-only (agent=false, human=true)".into(),
                        );
                    }
                    if let Some(policy) = &entry.review_policy {
                        if !policy.valid() {
                            return Err(format!(
                                "checkpoint {library_id}: invalid review_policy"
                            ));
                        }
                        plan.checkpoints[gate_idx].review_policy = Some(policy.clone());
                    }
                    plan.checkpoints[gate_idx].library = Some(entry.checkpoint_id.clone());
                    plan.checkpoints[gate_idx].criteria = entry.criteria.clone();
                    plan.checkpoints[gate_idx].agent_may_judge = judges.agent;
                    plan.checkpoints[gate_idx].human_may_judge = judges.human;
                    if let Some(exec) = &entry.executor {
                        if !judges.agent {
                            return Err(format!(
                                "checkpoint {library_id}: human-only semantic entry cannot bind an executor"
                            ));
                        }
                        if exec.mode != RsCheckpointExecutorMode::Script {
                            return Err(format!(
                                "checkpoint {library_id}: semantic executor must use mode 'script'"
                            ));
                        }
                        let cmd_uri = exec.command_uri.as_deref().ok_or_else(|| {
                            format!(
                                "checkpoint {library_id}: semantic script executor has no command_uri"
                            )
                        })?;
                        if !valid_custom_command_uri(cmd_uri) {
                            return Err(format!(
                                "checkpoint {library_id}: semantic executor script does not exist: {cmd_uri}"
                            ));
                        }
                        let bundle = crate::simple_flow::resources::project_bundle(
                            cmd_uri,
                            &exec.files,
                            exec.python.as_deref(),
                        )?;
                        plan.checkpoints[gate_idx].semantic_executor =
                            Some(RsSemanticExecutorSpec {
                                executor_id: format!("sem_{}", entry.checkpoint_id),
                                command_uri: cmd_uri.to_owned(),
                                bundle: Some(bundle),
                            });
                    } else {
                        plan.checkpoints[gate_idx].semantic_executor = None;
                    }
                } else {
                    let (new_gate, inputs) = build_syntactic_checkpoint_from_library(
                        binding.checkpoint_id.clone(),
                        &stage_id,
                        entry,
                        builtin,
                        &mut checker_ids_used,
                    )?;
                    plan.checkpoints[gate_idx] = new_gate;
                    let slot = library_inputs.entry(stage_id).or_default();
                    for input in inputs {
                        if !slot.contains(&input) {
                            slot.push(input);
                        }
                    }
                    slot.sort();
                }
            }
        }
    }

    // Apply multi-syntactic `stage_checks[]` bindings.
    if !config.stage_checks.is_empty() {
        let library = library.ok_or_else(|| {
            "stage_checks bindings require the project checkpoint library".to_owned()
        })?;
        for sc in &config.stage_checks {
            let default_syn = default_syntactic_checkpoint_id(&sc.stage_id).unwrap();
            let mut new_gates = Vec::new();
            let mut stage_inputs = HashSet::new();
            for (idx, lib_id) in sc.library_ids.iter().enumerate() {
                let (entry, builtin) = library.entry(lib_id).ok_or_else(|| {
                    format!(
                        "stage {}: unknown library checkpoint in stage_checks: {lib_id}",
                        sc.stage_id
                    )
                })?;
                let checkpoint_id = if idx == 0 {
                    default_syn.to_owned()
                } else {
                    format!("{default_syn}__{lib_id}")
                };
                let (gate, inputs) = build_syntactic_checkpoint_from_library(
                    checkpoint_id,
                    &sc.stage_id,
                    entry,
                    builtin,
                    &mut checker_ids_used,
                )?;
                new_gates.push(gate);
                stage_inputs.extend(inputs);
            }
            let new_ids: Vec<String> = new_gates.iter().map(|g| g.checkpoint_id.clone()).collect();
            let semantic_tail: Vec<RsCheckpointSpec> = plan
                .checkpoints
                .iter()
                .filter(|g| g.stage_id == sc.stage_id && g.kind == RsCheckKind::Semantic)
                .cloned()
                .collect();
            let semantic_ids: Vec<String> = semantic_tail
                .iter()
                .map(|g| g.checkpoint_id.clone())
                .collect();
            // Rebuild plan.checkpoints in stage order, replacing this stage's syntactic gates.
            let mut rebuilt_checkpoints = Vec::new();
            let mut inserted = false;
            for existing in &plan.checkpoints {
                if existing.stage_id == sc.stage_id {
                    if !inserted {
                        rebuilt_checkpoints.extend(new_gates.clone());
                        rebuilt_checkpoints.extend(semantic_tail.clone());
                        inserted = true;
                    }
                } else {
                    rebuilt_checkpoints.push(existing.clone());
                }
            }
            plan.checkpoints = rebuilt_checkpoints;
            if let Some(stage) = plan.stages.iter_mut().find(|s| s.stage_id == sc.stage_id) {
                let mut exits = new_ids;
                exits.extend(semantic_ids);
                stage.exit_checkpoint_ids = exits;
            }
            let mut sorted_inputs: Vec<String> = stage_inputs.into_iter().collect();
            sorted_inputs.sort();
            library_inputs.insert(sc.stage_id.clone(), sorted_inputs);
        }
    }

    // Apply declarative in-stage `actions[]` bindings.
    if !config.actions.is_empty() {
        let mut seen_actions = HashSet::new();
        let mut specs = Vec::with_capacity(config.actions.len());
        for action in &config.actions {
            if !valid_library_id(&action.action_id) {
                return Err(format!("invalid action_id: {}", action.action_id));
            }
            if !seen_actions.insert(action.action_id.as_str()) {
                return Err(format!("duplicate action_id: {}", action.action_id));
            }
            if action.stages.is_empty() {
                return Err(format!(
                    "action {} must target at least one stage",
                    action.action_id
                ));
            }
            for s in &action.stages {
                if !valid_stages.contains(&s.as_str()) {
                    return Err(format!(
                        "action {} names unknown stage: {s}",
                        action.action_id
                    ));
                }
            }
            if action.description.trim().is_empty() {
                return Err(format!(
                    "action {} requires a non-empty description",
                    action.action_id
                ));
            }
            if !valid_custom_command_uri(&action.command_uri) {
                return Err(format!(
                    "action {}: command_uri must be an existing normalized .py file: {}",
                    action.action_id, action.command_uri
                ));
            }
            let bundle = crate::simple_flow::resources::project_bundle(
                &action.command_uri,
                &action.files,
                action.python.as_deref(),
            )?;
            specs.push(RsStageActionSpec {
                action_id: action.action_id.clone(),
                stages: action.stages.clone(),
                description: action.description.clone(),
                command_uri: action.command_uri.clone(),
                bundle: Some(bundle),
                mutates_artifacts: action.mutates_artifacts,
                auto_record_artifacts: action.auto_record_artifacts,
            });
        }
        plan.actions = specs;
    }

    // Apply controlled `prompts[]` bindings and freeze their SHA-256 digests.
    if !config.prompts.is_empty() {
        let mut seen_prompts = HashSet::new();
        let mut refs = Vec::with_capacity(config.prompts.len());
        for p in &config.prompts {
            if !valid_stages.contains(&p.stage_id.as_str()) {
                return Err(format!("prompt names unknown stage: {}", p.stage_id));
            }
            if p.role.trim().is_empty() {
                return Err(format!(
                    "prompt for stage {} requires a non-empty role",
                    p.stage_id
                ));
            }
            if !seen_prompts.insert((p.stage_id.as_str(), p.role.as_str())) {
                return Err(format!(
                    "duplicate prompt binding for ({}, {})",
                    p.stage_id, p.role
                ));
            }
            let raw = crate::simple_flow::resources::read_project_file(&p.uri)?;
            refs.push(RsPromptTemplateRef {
                stage_id: p.stage_id.clone(),
                role: p.role.clone(),
                uri: p.uri.clone(),
                sha256: sha256_bytes(&raw),
            });
        }
        plan.prompts = refs;
    }

    Ok(library_inputs)
}

/// Structural and blueprint conformance check for `designedDevFlow`.
pub fn validate_dev_flow_plan(plan: &RsFlowPlan) -> Result<(), RsPlanError> {
    if plan.plan_id != DEV_FLOW_PLAN_ID {
        return Err(RsPlanError::InvalidPlanFile);
    }
    if plan.initial_stage_id != DEV_FLOW_STAGES[0] || plan.stages.len() != DEV_FLOW_STAGES.len() {
        return Err(RsPlanError::InvalidDesignedFlow);
    }
    let mut checker_ids = HashSet::new();
    let mut checkpoint_ids = HashSet::new();
    for (i, stage) in plan.stages.iter().enumerate() {
        let expected_next: Vec<String> = if i == 3 {
            vec![]
        } else {
            vec![DEV_FLOW_STAGES[i + 1].to_owned()]
        };
        let reject_ok = match i {
            0 | 1 => stage.on_reject_stage_id.is_none(),
            2 | 3 => matches!(
                stage.on_reject_stage_id.as_deref(),
                Some("design" | "implement")
            ),
            _ => false,
        };
        if stage.stage_id != DEV_FLOW_STAGES[i]
            || stage.next_stage_ids != expected_next
            || stage.completes_flow != (i == 3)
            || !reject_ok
            || stage.exit_checkpoint_ids.is_empty()
        {
            return Err(RsPlanError::InvalidDesignedFlow);
        }
        let gates = plan.checkpoints_of(&stage.stage_id);
        let gate_ids: Vec<&str> = gates.iter().map(|g| g.checkpoint_id.as_str()).collect();
        let exit_ids: Vec<&str> = stage
            .exit_checkpoint_ids
            .iter()
            .map(String::as_str)
            .collect();
        if gate_ids != exit_ids {
            return Err(RsPlanError::InvalidDesignedFlow);
        }
        let mut syntactic_count = 0usize;
        let mut saw_semantic = false;
        let mut semantic_ids = Vec::new();
        for gate in gates {
            if !checkpoint_ids.insert(gate.checkpoint_id.as_str()) {
                return Err(RsPlanError::InvalidDesignedFlow);
            }
            if gate.criteria.is_empty() || gate.criteria.iter().any(|c| c.trim().is_empty()) {
                return Err(RsPlanError::MissingCriteria);
            }
            match gate.kind {
                RsCheckKind::Syntactic => {
                    if saw_semantic || gate.agent_may_judge || gate.human_may_judge {
                        return Err(RsPlanError::InvalidDesignedFlow);
                    }
                    if gate.review_policy.is_some() {
                        return Err(RsPlanError::InvalidDesignedFlow);
                    }
                    let checker = gate.checker.as_ref().ok_or(RsPlanError::InvalidChecker)?;
                    if !checker_ids.insert(checker.checker_id.as_str())
                        || !valid_relative_path(&checker.command_uri)
                        || checker.rules.is_empty()
                        || checker.establishes.is_empty()
                    {
                        return Err(RsPlanError::InvalidChecker);
                    }
                    let mut rule_ids = HashSet::new();
                    if checker.rules.iter().any(|rule| {
                        rule.rule_id.trim().is_empty()
                            || rule.condition.trim().is_empty()
                            || rule.reads.is_empty()
                            || rule.reads.iter().any(|r| r.trim().is_empty())
                            || !rule_ids.insert(rule.rule_id.as_str())
                    }) {
                        return Err(RsPlanError::InvalidChecker);
                    }
                    syntactic_count += 1;
                }
                RsCheckKind::Semantic => {
                    saw_semantic = true;
                    if gate.checker.is_some() {
                        return Err(RsPlanError::SemanticSpecWithChecker);
                    }
                    if !(gate.agent_may_judge || gate.human_may_judge) {
                        return Err(RsPlanError::NoPermittedJudge);
                    }
                    if gate.checkpoint_id == "humanReleaseAccepted"
                        && (gate.agent_may_judge || !gate.human_may_judge)
                    {
                        return Err(RsPlanError::InvalidDesignedFlow);
                    }
                    if let Some(policy) = &gate.review_policy {
                        if !policy.valid() {
                            return Err(RsPlanError::InvalidDesignedFlow);
                        }
                    }
                    semantic_ids.push(gate.checkpoint_id.as_str());
                }
            }
        }
        let semantic_ok = match stage.stage_id.as_str() {
            "design" => {
                semantic_ids == ["designSemanticAccepted"]
                    || semantic_ids == ["designFormatAccepted", "designSemanticAccepted"]
            }
            "rule_check" => {
                semantic_ids == ["ruleSemanticAccepted"]
                    || semantic_ids == ["ruleFormatAccepted", "ruleSemanticAccepted"]
            }
            _ => semantic_ids == fixed_semantic_checkpoint_ids(&stage.stage_id),
        };
        if syntactic_count == 0 || !semantic_ok {
            return Err(RsPlanError::InvalidDesignedFlow);
        }
    }
    if plan.checkpoints.len() != checkpoint_ids.len() {
        return Err(RsPlanError::InvalidDesignedFlow);
    }
    Ok(())
}

fn v2_fixed_semantic_checkpoint_ids(stage_id: &str) -> &'static [&'static str] {
    match stage_id {
        "requirements" => &["reqSemanticAccepted"],
        "arch_design" => &["archSemanticAccepted"],
        "detail_design" => &["detailSemanticAccepted"],
        "implement" => &[],
        "rule_check" => &["ruleSemanticAccepted"],
        "goal_review" => &["goalPanelAccepted", "humanReleaseAccepted"],
        _ => &[],
    }
}

/// Structural and blueprint conformance check for 6-stage `designedDevFlowV2`.
pub fn validate_dev_flow_v2_plan(plan: &RsFlowPlan) -> Result<(), RsPlanError> {
    if plan.plan_id != DEV_FLOW_V2_PLAN_ID {
        return Err(RsPlanError::InvalidPlanFile);
    }
    if plan.initial_stage_id != DEV_FLOW_V2_STAGES[0]
        || plan.stages.len() != DEV_FLOW_V2_STAGES.len()
    {
        return Err(RsPlanError::InvalidDesignedFlow);
    }
    let mut checker_ids = HashSet::new();
    let mut checkpoint_ids = HashSet::new();
    for (i, stage) in plan.stages.iter().enumerate() {
        let expected_next: Vec<String> = if i + 1 == DEV_FLOW_V2_STAGES.len() {
            vec![]
        } else {
            vec![DEV_FLOW_V2_STAGES[i + 1].to_owned()]
        };
        let reject_ok = match stage.stage_id.as_str() {
            "requirements" | "implement" => stage.on_reject_stage_id.is_none(),
            "arch_design" => matches!(
                stage.on_reject_stage_id.as_deref(),
                None | Some("requirements")
            ),
            "detail_design" => matches!(
                stage.on_reject_stage_id.as_deref(),
                None | Some("requirements" | "arch_design")
            ),
            "rule_check" | "goal_review" => matches!(
                stage.on_reject_stage_id.as_deref(),
                Some("requirements" | "arch_design" | "detail_design" | "implement")
            ),
            _ => false,
        };
        if stage.stage_id != DEV_FLOW_V2_STAGES[i]
            || stage.next_stage_ids != expected_next
            || stage.completes_flow != (i + 1 == DEV_FLOW_V2_STAGES.len())
            || !reject_ok
            || stage.exit_checkpoint_ids.is_empty()
        {
            return Err(RsPlanError::InvalidDesignedFlow);
        }
        let gates = plan.checkpoints_of(&stage.stage_id);
        let gate_ids: Vec<&str> = gates.iter().map(|g| g.checkpoint_id.as_str()).collect();
        let exit_ids: Vec<&str> = stage
            .exit_checkpoint_ids
            .iter()
            .map(String::as_str)
            .collect();
        if gate_ids != exit_ids {
            return Err(RsPlanError::InvalidDesignedFlow);
        }
        let mut syntactic_count = 0usize;
        let mut saw_semantic = false;
        let mut semantic_ids = Vec::new();
        for gate in gates {
            if !checkpoint_ids.insert(gate.checkpoint_id.as_str()) {
                return Err(RsPlanError::InvalidDesignedFlow);
            }
            if gate.criteria.is_empty() || gate.criteria.iter().any(|c| c.trim().is_empty()) {
                return Err(RsPlanError::MissingCriteria);
            }
            match gate.kind {
                RsCheckKind::Syntactic => {
                    if saw_semantic
                        || gate.agent_may_judge
                        || gate.human_may_judge
                        || gate.review_policy.is_some()
                        || gate.semantic_executor.is_some()
                    {
                        return Err(RsPlanError::InvalidDesignedFlow);
                    }
                    let checker = gate.checker.as_ref().ok_or(RsPlanError::InvalidChecker)?;
                    if !checker_ids.insert(checker.checker_id.as_str())
                        || !valid_relative_path(&checker.command_uri)
                        || checker.rules.is_empty()
                        || checker.establishes.is_empty()
                    {
                        return Err(RsPlanError::InvalidChecker);
                    }
                    let mut rule_ids = HashSet::new();
                    if checker.rules.iter().any(|rule| {
                        rule.rule_id.trim().is_empty()
                            || rule.condition.trim().is_empty()
                            || rule.reads.is_empty()
                            || rule.reads.iter().any(|r| r.trim().is_empty())
                            || !rule_ids.insert(rule.rule_id.as_str())
                    }) {
                        return Err(RsPlanError::InvalidChecker);
                    }
                    syntactic_count += 1;
                }
                RsCheckKind::Semantic => {
                    saw_semantic = true;
                    if gate.checker.is_some() {
                        return Err(RsPlanError::SemanticSpecWithChecker);
                    }
                    if !(gate.agent_may_judge || gate.human_may_judge) {
                        return Err(RsPlanError::NoPermittedJudge);
                    }
                    if gate.checkpoint_id == "humanReleaseAccepted"
                        && (gate.agent_may_judge
                            || !gate.human_may_judge
                            || gate.semantic_executor.is_some())
                    {
                        return Err(RsPlanError::InvalidDesignedFlow);
                    }
                    if let Some(policy) = &gate.review_policy {
                        if !policy.valid() {
                            return Err(RsPlanError::InvalidDesignedFlow);
                        }
                    }
                    semantic_ids.push(gate.checkpoint_id.as_str());
                }
            }
        }
        if syntactic_count == 0
            || semantic_ids != v2_fixed_semantic_checkpoint_ids(&stage.stage_id)
        {
            return Err(RsPlanError::InvalidDesignedFlow);
        }
    }
    if plan.checkpoints.len() != checkpoint_ids.len() {
        return Err(RsPlanError::InvalidDesignedFlow);
    }
    Ok(())
}

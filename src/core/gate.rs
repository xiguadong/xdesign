use super::{
    plan::{valid_relative_path, valid_route_lane, RsCheckpointSpec, RsCustomRunner, RsReviewPolicy},
    ports::{RsCheckCommand, RsJudge},
    record::{RsAssessmentEntry, RsJudgeVerdict, RsStageVisit, MAX_VERDICT_PAYLOAD_BYTES},
    status::{RsCheckKind, RsCheckpointOutcome, RsGateError, RsJudgeAuthority},
};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};

/// Strip a trailing ` (xdkey_...)` fingerprint suffix so handle-level identity
/// matching catches the same author across key rotations or raw handles.
pub fn normalize_identity_handle(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.ends_with(')') {
        if let Some(pos) = trimmed.rfind(" (xdkey_") {
            return trimmed[..pos].trim().to_owned();
        }
    }
    trimmed.to_owned()
}

fn default_semantic_authority(spec: &RsCheckpointSpec) -> RsJudgeAuthority {
    if spec.human_may_judge && !spec.agent_may_judge {
        RsJudgeAuthority::Human
    } else {
        RsJudgeAuthority::Agent
    }
}

fn permitted_authority(spec: &RsCheckpointSpec, authority: RsJudgeAuthority) -> bool {
    match authority {
        RsJudgeAuthority::Script => false,
        RsJudgeAuthority::Agent => spec.agent_may_judge,
        RsJudgeAuthority::Human => spec.human_may_judge,
    }
}

fn collect_upstream_authors(all_visits: &[RsStageVisit]) -> Vec<String> {
    let mut authors = Vec::new();
    for stage in [
        "requirements",
        "arch_design",
        "detail_design",
        "design",
        "implement",
    ] {
        if let Some(visit) = all_visits
            .iter()
            .filter(|v| v.stage_id() == stage)
            .max_by_key(|v| v.visit_index())
        {
            for activity in visit.activities() {
                if !activity.performed_by.trim().is_empty() {
                    authors.push(activity.performed_by.clone());
                }
            }
        }
    }
    authors
}

fn prior_verdicts_for_snapshot(
    visit: &RsStageVisit,
    checkpoint_id: &str,
    snapshot_digest: &str,
) -> Vec<RsJudgeVerdict> {
    let mut prior: Vec<RsJudgeVerdict> = Vec::new();
    for assessment in visit.assessments() {
        if assessment.checkpoint_id != checkpoint_id
            || assessment.evaluated_snapshot_digest != snapshot_digest
        {
            continue;
        }
        for verdict in &assessment.judge_verdicts {
            if !prior.contains(verdict) {
                prior.push(verdict.clone());
            }
        }
    }
    prior
}

fn validate_and_derive_verdict(
    verdict: &mut RsJudgeVerdict,
    spec: &RsCheckpointSpec,
    policy: &RsReviewPolicy,
    snapshot_digest: &str,
    upstream_authors: &[String],
) -> Result<(), RsGateError> {
    if !permitted_authority(spec, verdict.authority) || verdict.identity.trim().is_empty() {
        return Err(RsGateError::JudgeNotPermitted);
    }
    if verdict.rationale.trim().is_empty() || verdict.artifact_snapshot_digest != snapshot_digest {
        return Err(RsGateError::JudgmentRefused);
    }
    if let Some(lane) = verdict.route_lane.as_deref() {
        if !valid_route_lane(lane) {
            return Err(RsGateError::JudgmentRefused);
        }
    }
    if let Some(schema) = verdict.payload_schema.as_deref() {
        if schema.trim().is_empty() || schema.len() > 128 {
            return Err(RsGateError::JudgmentRefused);
        }
    }
    if let Some(payload) = &verdict.payload {
        if verdict
            .payload_schema
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(RsGateError::JudgmentRefused);
        }
        let encoded = serde_json::to_vec(payload).map_err(|_| RsGateError::JudgmentRefused)?;
        if encoded.len() > MAX_VERDICT_PAYLOAD_BYTES {
            return Err(RsGateError::JudgmentRefused);
        }
    }
    if let Some(expected_schema) = policy.require_payload_schema.as_deref() {
        if verdict.payload_schema.as_deref() != Some(expected_schema)
            || !verdict.payload.as_ref().is_some_and(serde_json::Value::is_object)
        {
            return Err(RsGateError::JudgmentRefused);
        }
    }
    if policy.require_independent_judge {
        let verdict_handle = normalize_identity_handle(&verdict.identity);
        let conflicts = upstream_authors.iter().any(|author| {
            author == &verdict.identity
                || (!verdict_handle.is_empty()
                    && verdict_handle == normalize_identity_handle(author))
        });
        if conflicts {
            return Err(RsGateError::AuthorConflict);
        }
    }
    if policy.require_per_criterion_verdicts {
        if verdict.criterion_verdicts.len() != spec.criteria.len() {
            return Err(RsGateError::IncompleteCriteria);
        }
        let mut seen = BTreeSet::new();
        let expected_len = spec.criteria.len() as u32;
        for cv in &verdict.criterion_verdicts {
            if cv.criterion_index >= expected_len
                || !seen.insert(cv.criterion_index)
                || cv.rationale.trim().is_empty()
            {
                return Err(RsGateError::IncompleteCriteria);
            }
        }
    }
    if !verdict.criterion_verdicts.is_empty() {
        if verdict
            .criterion_verdicts
            .iter()
            .any(|cv| cv.outcome == RsCheckpointOutcome::Failed)
        {
            verdict.outcome = RsCheckpointOutcome::Failed;
        } else if policy.require_per_criterion_verdicts
            && verdict
                .criterion_verdicts
                .iter()
                .any(|cv| cv.outcome == RsCheckpointOutcome::Unevaluated)
        {
            verdict.outcome = RsCheckpointOutcome::Unevaluated;
        }
    }
    Ok(())
}

pub fn evaluate_checkpoint(
    spec: &RsCheckpointSpec,
    visit: &RsStageVisit,
    plan_id: &str,
    plan_uri: &str,
    plan_sha256: &str,
    wish_model_uri: &str,
    run_record_uri: &str,
    check: &dyn RsCheckCommand,
    judge: &dyn RsJudge,
) -> Result<RsAssessmentEntry, RsGateError> {
    let visits = [visit.clone()];
    evaluate_checkpoint_with_visits(
        spec,
        visit,
        &visits,
        plan_id,
        plan_uri,
        plan_sha256,
        wish_model_uri,
        run_record_uri,
        check,
        judge,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_checkpoint_with_visits(
    spec: &RsCheckpointSpec,
    visit: &RsStageVisit,
    all_visits: &[RsStageVisit],
    plan_id: &str,
    plan_uri: &str,
    plan_sha256: &str,
    wish_model_uri: &str,
    run_record_uri: &str,
    check: &dyn RsCheckCommand,
    judge: &dyn RsJudge,
) -> Result<RsAssessmentEntry, RsGateError> {
    if !visit.verify_artifacts() {
        return Err(RsGateError::CommandFailed);
    }
    match spec.kind {
        RsCheckKind::Syntactic => {
            let checker = spec.checker.as_ref().ok_or(RsGateError::CheckerMissing)?;
            if checker
                .custom
                .as_ref()
                .is_some_and(|custom| custom.runner == RsCustomRunner::Cli)
            {
                return Err(RsGateError::CommandFailed);
            }
            let report = check.run_check(
                checker,
                plan_id,
                plan_uri,
                plan_sha256,
                wish_model_uri,
                run_record_uri,
                &spec.stage_id,
                visit.artifact_revision(),
                visit.artifact_snapshot_digest(),
            )?;
            let mut ids = HashSet::new();
            let declared: HashSet<_> = checker.rules.iter().map(|r| r.rule_id.as_str()).collect();
            if report.artifact_revision != visit.artifact_revision()
                || report.artifact_snapshot_digest != visit.artifact_snapshot_digest()
                || !valid_relative_path(&report.report_uri)
                || !Path::new(&report.report_uri).is_file()
                || report.rules.len() != checker.rules.len()
                || report.rules.iter().any(|r| {
                    !ids.insert(r.rule_id.as_str())
                        || !declared.contains(r.rule_id.as_str())
                        || (!r.holds && r.diagnostic.as_ref().is_none_or(|d| d.trim().is_empty()))
                })
                || report.holds != report.rules.iter().all(|r| r.holds)
            {
                return Err(RsGateError::CommandFailed);
            }
            let failures = report
                .rules
                .iter()
                .filter_map(|r| r.diagnostic.as_deref())
                .collect::<Vec<_>>()
                .join("; ");
            Ok(RsAssessmentEntry {
                checkpoint_id: spec.checkpoint_id.clone(),
                evaluated_revision: visit.artifact_revision(),
                evaluated_snapshot_digest: visit.artifact_snapshot_digest().to_owned(),
                outcome: if report.holds {
                    RsCheckpointOutcome::Passed
                } else {
                    RsCheckpointOutcome::Failed
                },
                judged_by: RsJudgeAuthority::Script,
                assessor: checker.checker_id.clone(),
                rationale: if report.holds {
                    "All declared checker rules passed".to_owned()
                } else {
                    failures
                },
                evidence_uris: vec![report.report_uri],
                judge_verdicts: vec![],
            })
        }
        RsCheckKind::Semantic => {
            let evidence = visit.evidence_uris();
            let routed = judge.review_checkpoint(&spec.checkpoint_id, &spec.criteria, &evidence);
            if routed.is_none() && spec.review_policy.is_none() {
                let authority = judge.authority();
                if authority == RsJudgeAuthority::Script
                    || authority == RsJudgeAuthority::Agent && !spec.agent_may_judge
                    || authority == RsJudgeAuthority::Human && !spec.human_may_judge
                    || judge.identity().trim().is_empty()
                {
                    return Err(RsGateError::JudgeNotPermitted);
                }
                let (outcome, rationale) = judge.review(&spec.criteria, &evidence);
                if outcome == RsCheckpointOutcome::Unevaluated || rationale.trim().is_empty() {
                    return Err(RsGateError::JudgmentRefused);
                }
                if outcome == RsCheckpointOutcome::Passed
                    && (visit.artifact_digests().is_empty()
                        || evidence.is_empty()
                        || evidence
                            .iter()
                            .any(|uri| !valid_relative_path(uri) || !Path::new(uri).is_file()))
                {
                    return Err(RsGateError::MissingEvidence);
                }
                return Ok(RsAssessmentEntry {
                    checkpoint_id: spec.checkpoint_id.clone(),
                    evaluated_revision: visit.artifact_revision(),
                    evaluated_snapshot_digest: visit.artifact_snapshot_digest().to_owned(),
                    outcome,
                    judged_by: authority,
                    assessor: judge.identity().to_owned(),
                    rationale,
                    evidence_uris: evidence,
                    judge_verdicts: vec![],
                });
            }

            let policy = spec.review_policy.clone().unwrap_or(RsReviewPolicy {
                min_judges: 1,
                required_approvals: 1,
                require_distinct_judges: false,
                require_independent_judge: false,
                require_per_criterion_verdicts: false,
                enforce_goal_scope: false,
                allow_lane_scaling: false,
                allow_arbiter_tiebreak: false,
                require_payload_schema: None,
            });
            let snapshot_digest = visit.artifact_snapshot_digest();
            let incoming = match routed {
                Some(verdicts) => verdicts,
                None => {
                    let (outcome, rationale) = judge.review(&spec.criteria, &evidence);
                    if judge.identity() == "no-supplied-judgment"
                        && outcome == RsCheckpointOutcome::Unevaluated
                    {
                        vec![]
                    } else {
                        vec![RsJudgeVerdict {
                            authority: judge.authority(),
                            identity: judge.identity().to_owned(),
                            outcome,
                            rationale,
                            artifact_snapshot_digest: snapshot_digest.to_owned(),
                            criterion_verdicts: vec![],
                            out_of_scope_notes: vec![],
                            crystallize_candidates: vec![],
                            dispatch_ref: None,
                            route_lane: None,
                            suggested_return_stage: None,
                            arbiter: false,
                            payload_schema: None,
                            payload: None,
                        }]
                    }
                }
            };

            let prior =
                prior_verdicts_for_snapshot(visit, &spec.checkpoint_id, snapshot_digest);
            let mut merged = prior.clone();

            if policy.require_distinct_judges {
                let mut seen_incoming = HashSet::new();
                for verdict in &incoming {
                    let handle = normalize_identity_handle(&verdict.identity);
                    if !seen_incoming.insert(handle.clone()) {
                        return Err(RsGateError::DuplicateJudge);
                    }
                    if prior
                        .iter()
                        .any(|existing| normalize_identity_handle(&existing.identity) == handle)
                    {
                        return Err(RsGateError::DuplicateJudge);
                    }
                }
                merged.extend(incoming);
            } else {
                for verdict in incoming {
                    let handle = normalize_identity_handle(&verdict.identity);
                    if let Some(slot) = merged
                        .iter_mut()
                        .find(|existing| normalize_identity_handle(&existing.identity) == handle)
                    {
                        *slot = verdict;
                    } else {
                        merged.push(verdict);
                    }
                }
            }

            let upstream_authors = if policy.require_independent_judge {
                collect_upstream_authors(all_visits)
            } else {
                vec![]
            };
            for verdict in &mut merged {
                validate_and_derive_verdict(
                    verdict,
                    spec,
                    &policy,
                    snapshot_digest,
                    &upstream_authors,
                )?;
            }

            let default_authority = default_semantic_authority(spec);

            // Independent Arbiter binding adjudication: permitted only on agent-judgeable
            // checkpoints whose policy enables `allow_arbiter_tiebreak`. A Passed arbiter
            // ruling is restricted to genuine reviewer split tie-breaks (both passed and
            // failed non-arbiter verdicts present) or rework convergence (visit_index >= 2
            // without a unanimous fresh rejection), preventing a single arbiter from
            // overriding unanimous non-arbiter rejection or bypassing initial reviewers.
            let arbiters: Vec<&RsJudgeVerdict> = merged.iter().filter(|v| v.arbiter).collect();
            if policy.allow_arbiter_tiebreak && spec.agent_may_judge && !arbiters.is_empty() {
                if arbiters.len() > 1 {
                    return Err(RsGateError::JudgmentRefused);
                }
                let arbiter = arbiters[0];
                let non_arbiters: Vec<&RsJudgeVerdict> = merged.iter().filter(|v| !v.arbiter).collect();
                let non_arbiter_passed = non_arbiters
                    .iter()
                    .filter(|v| v.outcome == RsCheckpointOutcome::Passed)
                    .count();
                let non_arbiter_failed = non_arbiters
                    .iter()
                    .filter(|v| v.outcome == RsCheckpointOutcome::Failed)
                    .count();
                match arbiter.outcome {
                    RsCheckpointOutcome::Passed => {
                        let is_split_tiebreak = non_arbiter_passed > 0 && non_arbiter_failed > 0;
                        let is_rework_convergence =
                            non_arbiter_failed == 0 && visit.visit_index() >= 2;
                        if !is_split_tiebreak && !is_rework_convergence {
                            return Err(RsGateError::JudgmentRefused);
                        }
                        if visit.artifact_digests().is_empty()
                            || evidence.is_empty()
                            || evidence
                                .iter()
                                .any(|uri| !valid_relative_path(uri) || !Path::new(uri).is_file())
                        {
                            return Err(RsGateError::MissingEvidence);
                        }
                        return Ok(RsAssessmentEntry {
                            checkpoint_id: spec.checkpoint_id.clone(),
                            evaluated_revision: visit.artifact_revision(),
                            evaluated_snapshot_digest: snapshot_digest.to_owned(),
                            outcome: RsCheckpointOutcome::Passed,
                            judged_by: arbiter.authority,
                            assessor: format!("arbiter:{}", arbiter.identity),
                            rationale: format!(
                                "Arbiter {} ruled Passed: {}",
                                arbiter.identity, arbiter.rationale
                            ),
                            evidence_uris: evidence,
                            judge_verdicts: merged,
                        });
                    }
                    RsCheckpointOutcome::Failed => {
                        return Ok(RsAssessmentEntry {
                            checkpoint_id: spec.checkpoint_id.clone(),
                            evaluated_revision: visit.artifact_revision(),
                            evaluated_snapshot_digest: snapshot_digest.to_owned(),
                            outcome: RsCheckpointOutcome::Failed,
                            judged_by: arbiter.authority,
                            assessor: format!("arbiter:{}", arbiter.identity),
                            rationale: format!(
                                "Arbiter {} ruled Failed: {}",
                                arbiter.identity, arbiter.rationale
                            ),
                            evidence_uris: evidence,
                            judge_verdicts: merged,
                        });
                    }
                    RsCheckpointOutcome::Unevaluated => {
                        return Ok(RsAssessmentEntry {
                            checkpoint_id: spec.checkpoint_id.clone(),
                            evaluated_revision: visit.artifact_revision(),
                            evaluated_snapshot_digest: snapshot_digest.to_owned(),
                            outcome: RsCheckpointOutcome::Unevaluated,
                            judged_by: default_authority,
                            assessor: "unavailable".into(),
                            rationale: format!(
                                "Arbiter {} returned Unevaluated: {}",
                                arbiter.identity, arbiter.rationale
                            ),
                            evidence_uris: vec![],
                            judge_verdicts: merged,
                        });
                    }
                }
            }

            let failed: Vec<&RsJudgeVerdict> = merged
                .iter()
                .filter(|v| v.outcome == RsCheckpointOutcome::Failed)
                .collect();
            if !failed.is_empty() {
                let assessor = failed
                    .iter()
                    .map(|v| v.identity.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let rationale = failed
                    .iter()
                    .map(|v| format!("{}: {}", v.identity, v.rationale))
                    .collect::<Vec<_>>()
                    .join("; ");
                let judged_by = if failed.len() == 1 {
                    failed[0].authority
                } else {
                    default_authority
                };
                return Ok(RsAssessmentEntry {
                    checkpoint_id: spec.checkpoint_id.clone(),
                    evaluated_revision: visit.artifact_revision(),
                    evaluated_snapshot_digest: snapshot_digest.to_owned(),
                    outcome: RsCheckpointOutcome::Failed,
                    judged_by,
                    assessor,
                    rationale,
                    evidence_uris: evidence,
                    judge_verdicts: merged,
                });
            }

            let evaluated_count = merged
                .iter()
                .filter(|v| v.outcome != RsCheckpointOutcome::Unevaluated)
                .count() as u32;
            let passed_count = merged
                .iter()
                .filter(|v| v.outcome == RsCheckpointOutcome::Passed)
                .count() as u32;

            let scaled_down_lane = policy.allow_lane_scaling
                && spec.agent_may_judge
                && !merged.is_empty()
                && merged.iter().all(|v| {
                    matches!(
                        v.route_lane.as_deref(),
                        Some("lane_0_syntactic_only" | "lane_1_light_semantic")
                    )
                });
            let effective_min_judges = if scaled_down_lane { 1 } else { policy.min_judges };
            let effective_required_approvals = if scaled_down_lane {
                1
            } else {
                policy.required_approvals
            };

            if evaluated_count < effective_min_judges || passed_count < effective_required_approvals {
                return Ok(RsAssessmentEntry {
                    checkpoint_id: spec.checkpoint_id.clone(),
                    evaluated_revision: visit.artifact_revision(),
                    evaluated_snapshot_digest: snapshot_digest.to_owned(),
                    outcome: RsCheckpointOutcome::Unevaluated,
                    judged_by: default_authority,
                    assessor: "unavailable".into(),
                    rationale: format!(
                        "QuorumNotMet: {passed_count}/{effective_required_approvals} approvals ({evaluated_count}/{effective_min_judges} verdicts)"
                    ),
                    evidence_uris: vec![],
                    judge_verdicts: merged,
                });
            }

            if visit.artifact_digests().is_empty()
                || evidence.is_empty()
                || evidence
                    .iter()
                    .any(|uri| !valid_relative_path(uri) || !Path::new(uri).is_file())
            {
                return Err(RsGateError::MissingEvidence);
            }

            let assessor = merged
                .iter()
                .map(|v| v.identity.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let rationale = merged
                .iter()
                .map(|v| format!("{}: {}", v.identity, v.rationale))
                .collect::<Vec<_>>()
                .join("; ");
            let judged_by = if merged.len() == 1 {
                merged[0].authority
            } else {
                default_authority
            };
            Ok(RsAssessmentEntry {
                checkpoint_id: spec.checkpoint_id.clone(),
                evaluated_revision: visit.artifact_revision(),
                evaluated_snapshot_digest: snapshot_digest.to_owned(),
                outcome: RsCheckpointOutcome::Passed,
                judged_by,
                assessor,
                rationale,
                evidence_uris: evidence,
                judge_verdicts: merged,
            })
        }
    }
}

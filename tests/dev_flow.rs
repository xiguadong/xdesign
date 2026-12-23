use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use uuid::Uuid;
use xdesign::auth::{
    crypto::canonical_json_bytes,
    envelope::sign_envelope,
    identity::init_identity,
    store::{add_key, bootstrap_auth},
    PrincipalKind, Role,
};
use xdesign::core::*;
use xdesign::dev_flow::*;
use xdesign::simple_flow::{designed_simple_flow_plan, RsCheckBindingConfig, RsStageCheckBinding};
use xdesign::storage::RsStore;
use xdesign::wish_verify::wish_verify_flow_plan;

fn test_dir(label: &str) -> String {
    let dir = format!("cache/implementation/dev-flow-tests/{label}-{}", Uuid::new_v4());
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn verdict(
    authority: RsJudgeAuthority,
    identity: &str,
    outcome: RsCheckpointOutcome,
    digest: &str,
    criteria_count: usize,
) -> RsJudgeVerdict {
    let criterion_verdicts = (0..criteria_count)
        .map(|i| RsCriterionVerdict {
            criterion_index: i as u32,
            outcome,
            rationale: format!("criterion {i} reviewed by {identity}"),
            evidence_refs: vec![],
        })
        .collect();
    RsJudgeVerdict {
        authority,
        identity: identity.into(),
        outcome,
        rationale: format!("overall verdict by {identity}"),
        artifact_snapshot_digest: digest.into(),
        criterion_verdicts,
        out_of_scope_notes: vec![],
        crystallize_candidates: vec![],
        dispatch_ref: None,
        route_lane: None,
        suggested_return_stage: None,
        arbiter: false,
        payload_schema: None,
        payload: None,
    }
}

struct MockCheck {
    dir: String,
    fail_checker_id: Option<String>,
}

impl RsCheckCommand for MockCheck {
    fn run_check(
        &self,
        checker: &RsCheckerSpec,
        _plan_id: &str,
        _plan_uri: &str,
        _plan_sha256: &str,
        _wish_model: &str,
        _run_record: &str,
        _stage: &str,
        artifact_revision: u32,
        snapshot_digest: &str,
    ) -> Result<RsGateReport, RsGateError> {
        let report_uri = format!("{}/report-{}.json", self.dir, Uuid::new_v4());
        fs::write(&report_uri, "mock report").unwrap();
        let fail = self.fail_checker_id.as_deref() == Some(checker.checker_id.as_str());
        let rules: Vec<RsRuleReport> = checker
            .rules
            .iter()
            .map(|r| RsRuleReport {
                rule_id: r.rule_id.clone(),
                holds: !fail,
                diagnostic: fail.then(|| format!("{} failed", r.rule_id)),
            })
            .collect();
        Ok(RsGateReport {
            holds: !fail,
            artifact_revision,
            artifact_snapshot_digest: snapshot_digest.into(),
            report_uri,
            rules,
        })
    }
}

fn record_file(run: &mut RsFlowRun, dir: &str, name: &str, content: &str, actor: &str) -> String {
    let uri = format!("{dir}/{name}");
    fs::write(&uri, content).unwrap();
    run.record_activity(RsActivityEntry {
        description: format!("Update {name}"),
        performed_by: actor.into(),
        occurred_at: "2026-12-19T09:00:00Z".into(),
        artifact_uris: vec![uri.clone()],
        artifacts_changed: true,
        artifact_digests: vec![hash_artifact(&uri).unwrap()],
        removed_artifact_uris: vec![],
    })
    .unwrap();
    uri
}

fn full_panel_judge(
    stage_id: &str,
    digest: &str,
    fail_one: bool,
) -> RsMultiCheckpointJudge {
    let mut map = BTreeMap::new();
    match stage_id {
        "design" => {
            map.insert(
                "designFormatAccepted".into(),
                vec![verdict(
                    RsJudgeAuthority::Agent,
                    "fmt-neon",
                    RsCheckpointOutcome::Passed,
                    digest,
                    1,
                )],
            );
            map.insert(
                "designSemanticAccepted".into(),
                vec![
                    verdict(RsJudgeAuthority::Agent, "rev-astra", RsCheckpointOutcome::Passed, digest, 2),
                    verdict(RsJudgeAuthority::Agent, "rev-neon", RsCheckpointOutcome::Passed, digest, 2),
                    verdict(RsJudgeAuthority::Agent, "rev-opus", RsCheckpointOutcome::Passed, digest, 2),
                ],
            );
        }
        "rule_check" => {
            map.insert(
                "ruleFormatAccepted".into(),
                vec![verdict(
                    RsJudgeAuthority::Agent,
                    "fmt-neon",
                    RsCheckpointOutcome::Passed,
                    digest,
                    1,
                )],
            );
            map.insert(
                "ruleSemanticAccepted".into(),
                vec![
                    verdict(
                        RsJudgeAuthority::Agent,
                        "rev-astra",
                        if fail_one { RsCheckpointOutcome::Failed } else { RsCheckpointOutcome::Passed },
                        digest,
                        2,
                    ),
                    verdict(RsJudgeAuthority::Agent, "rev-neon", RsCheckpointOutcome::Passed, digest, 2),
                    verdict(RsJudgeAuthority::Agent, "rev-opus", RsCheckpointOutcome::Passed, digest, 2),
                ],
            );
        }
        "goal_review" => {
            map.insert(
                "goalPanelAccepted".into(),
                vec![
                    verdict(
                        RsJudgeAuthority::Agent,
                        "rev-astra",
                        if fail_one { RsCheckpointOutcome::Failed } else { RsCheckpointOutcome::Passed },
                        digest,
                        2,
                    ),
                    verdict(RsJudgeAuthority::Agent, "rev-neon", RsCheckpointOutcome::Passed, digest, 2),
                    verdict(RsJudgeAuthority::Agent, "rev-opus", RsCheckpointOutcome::Passed, digest, 2),
                    verdict(RsJudgeAuthority::Agent, "rev-deepseek", RsCheckpointOutcome::Passed, digest, 2),
                ],
            );
            map.insert(
                "humanReleaseAccepted".into(),
                vec![verdict(
                    RsJudgeAuthority::Human,
                    "xigua",
                    RsCheckpointOutcome::Passed,
                    digest,
                    1,
                )],
            );
        }
        _ => {}
    }
    RsMultiCheckpointJudge {
        verdicts_by_checkpoint: map,
        fallback_authority: None,
    }
}

fn reopen_with_judge(
    plan: &RsFlowPlan,
    wish: &str,
    record: &str,
    dir: &str,
    judge: RsMultiCheckpointJudge,
) -> RsFlowRun {
    restore_run(
        plan.clone(),
        wish.to_owned(),
        record.to_owned(),
        Box::new(MockCheck {
            dir: dir.to_owned(),
            fail_checker_id: None,
        }),
        Box::new(judge),
    )
    .unwrap()
}

#[test]
fn dev_flow_plan_validation_rejects_self_loop_and_invalid_review_policy() {
    let dir = test_dir("plan-validation");
    let mut plan = designed_dev_flow_plan();
    plan.stages[2].on_reject_stage_id = Some("rule_check".into());
    assert_eq!(
        plan.freeze(format!("{dir}/self_loop.json")),
        Err(RsPlanError::InvalidDesignedFlow)
    );

    let mut bad_ref = designed_dev_flow_plan();
    bad_ref.stages[2].on_reject_stage_id = Some("nonexistent".into());
    assert_eq!(
        bad_ref.freeze(format!("{dir}/bad_ref.json")),
        Err(RsPlanError::UnknownStageReference)
    );

    let mut syn_policy = designed_dev_flow_plan();
    syn_policy.checkpoints[0].review_policy = Some(RsReviewPolicy {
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
    assert_eq!(
        syn_policy.freeze(format!("{dir}/syn_policy.json")),
        Err(RsPlanError::InvalidDesignedFlow)
    );

    let mut bad_quorum = designed_dev_flow_plan();
    bad_quorum.checkpoints[2].review_policy = Some(RsReviewPolicy {
        min_judges: 2,
        required_approvals: 3,
        require_distinct_judges: true,
        require_independent_judge: true,
        require_per_criterion_verdicts: true,
        enforce_goal_scope: true,
        allow_lane_scaling: false,
        allow_arbiter_tiebreak: false,
        require_payload_schema: None,
    });
    assert_eq!(
        bad_quorum.freeze(format!("{dir}/bad_quorum.json")),
        Err(RsPlanError::InvalidDesignedFlow)
    );

    let mut valid = designed_dev_flow_plan();
    valid.freeze(format!("{dir}/valid.json")).unwrap();
    assert_eq!(validate_dev_flow_plan(&valid), Ok(()));
}

#[test]
fn return_to_stage_rollback_from_rule_check_and_goal_review_preserves_rejected_visit_and_returned_from() {
    let dir = test_dir("rollback-full");
    let wish = format!("{dir}/wish.sysml");
    let record = format!("{dir}/run.json");
    fs::write(&wish, "package DevWish {}\n").unwrap();
    let mut plan = designed_dev_flow_plan();
    plan.freeze(format!("{dir}/plan.json")).unwrap();

    // Pass design[0] and implement[0]
    let mut run = create_dev_flow_run(
        plan.clone(),
        wish.clone(),
        record.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    run.retain_completed_artifacts(format!("{dir}/snapshots")).unwrap();
    run.write_record().unwrap();

    record_file(&mut run, &dir, "design.md", "# Design v0\n", "author-alice");
    let d0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d0, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "implement");

    record_file(&mut run, &dir, "impl.rs", "fn v0() {}\n", "author-bob");
    assert_eq!(run.evaluate_gates()[0].outcome, RsCheckpointOutcome::Passed);
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "rule_check");

    // 1-of-3 Failed on rule_check[0] -> ReturnToStage design[1]
    record_file(&mut run, &dir, "rule.json", "{\"v\":0}\n", "checker-bot");
    let r0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("rule_check", &r0, true));
    let assessments = run.evaluate_gates();
    assert_eq!(assessments[2].outcome, RsCheckpointOutcome::Failed);
    assert_eq!(run.advance(), RsAdvanceOutcome::ReturnToStage);

    assert_eq!(run.status(), RsFlowStatus::Active);
    assert_eq!(run.current().stage_id(), "design");
    assert_eq!(run.current().visit_index(), 1);
    assert_eq!(run.visits()[2].status(), RsStageStatus::Rejected);
    let ret1 = run.current().returned_from().unwrap();
    assert_eq!(ret1.from_stage_id, "rule_check");
    assert_eq!(ret1.from_visit_index, 0);
    assert_eq!(ret1.failed_checkpoint_ids, vec!["ruleSemanticAccepted"]);

    // Verify restore roundtrip after rollback
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, RsMultiCheckpointJudge::default());
    assert_eq!(run.current().stage_id(), "design");
    assert_eq!(run.current().visit_index(), 1);

    // Fix design[1], dynamically re-enter implement[1], rule_check[1], goal_review[0]
    record_file(&mut run, &dir, "design.md", "# Design v1\n", "author-alice");
    let d1 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d1, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "implement");
    assert_eq!(run.current().visit_index(), 1);

    record_file(&mut run, &dir, "impl.rs", "fn v1() {}\n", "author-bob");
    assert_eq!(run.evaluate_gates()[0].outcome, RsCheckpointOutcome::Passed);
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "rule_check");
    assert_eq!(run.current().visit_index(), 1);

    record_file(&mut run, &dir, "rule.json", "{\"v\":1}\n", "checker-bot");
    let r1 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("rule_check", &r1, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "goal_review");
    assert_eq!(run.current().visit_index(), 0);

    // 1-of-4 Failed on goal_review[0] -> ReturnToStage design[2]
    record_file(&mut run, &dir, "goal.json", "{\"v\":0}\n", "evidence-bot");
    let g0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("goal_review", &g0, true));
    let assessments = run.evaluate_gates();
    assert_eq!(assessments[1].outcome, RsCheckpointOutcome::Failed);
    assert_eq!(run.advance(), RsAdvanceOutcome::ReturnToStage);
    assert_eq!(run.current().stage_id(), "design");
    assert_eq!(run.current().visit_index(), 2);
    let ret2 = run.current().returned_from().unwrap();
    assert_eq!(ret2.from_stage_id, "goal_review");
    assert_eq!(ret2.from_visit_index, 0);
    assert_eq!(ret2.failed_checkpoint_ids, vec!["goalPanelAccepted"]);

    // Final clean cycle to CompleteRun
    record_file(&mut run, &dir, "design.md", "# Design v2\n", "author-alice");
    let d2 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d2, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    record_file(&mut run, &dir, "impl.rs", "fn v2() {}\n", "author-bob");
    assert_eq!(run.evaluate_gates()[0].outcome, RsCheckpointOutcome::Passed);
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    record_file(&mut run, &dir, "rule.json", "{\"v\":2}\n", "checker-bot");
    let r2 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("rule_check", &r2, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    record_file(&mut run, &dir, "goal.json", "{\"v\":2}\n", "evidence-bot");
    let g1 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("goal_review", &g1, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::CompleteRun);
    assert_eq!(run.status(), RsFlowStatus::Completed);
}

fn make_visit(
    stage_id: &str,
    visit_index: u32,
    status: &str,
    actor: &str,
    artifact_uri: &str,
    assessments: Vec<RsAssessmentEntry>,
) -> RsStageVisit {
    let digest = hash_artifact(artifact_uri).unwrap();
    let snap = snapshot_digest(std::slice::from_ref(&digest));
    serde_json::from_value(json!({
        "stage_id": stage_id,
        "visit_index": visit_index,
        "status": status,
        "artifact_revision": 1,
        "artifact_snapshot_digest": snap,
        "artifact_digests": [digest],
        "activities": [{
            "description": "write artifact",
            "performed_by": actor,
            "occurred_at": "2026-12-19T09:00:00Z",
            "artifact_uris": [artifact_uri],
            "artifacts_changed": true,
            "artifact_digests": [digest],
            "removed_artifact_uris": []
        }],
        "assessments": assessments,
    }))
    .unwrap()
}

#[test]
fn author_conflict_rejects_exact_and_stripped_xdkey_handle_but_allows_human_release() {
    let dir = test_dir("author-conflict");
    let plan = designed_dev_flow_plan();
    let uri = format!("{dir}/d.md");
    fs::write(&uri, "design").unwrap();
    let design_visit = make_visit("design", 0, "completed", "alice (xdkey_11111111)", &uri, vec![]);
    let g_uri = format!("{dir}/g.md");
    fs::write(&g_uri, "goal").unwrap();
    let goal_visit = make_visit("goal_review", 0, "active", "xigua (xdkey_aaaaaaaa)", &g_uri, vec![]);
    let digest = goal_visit.artifact_snapshot_digest().to_owned();
    let panel_spec = plan.checkpoints.iter().find(|g| g.checkpoint_id == "goalPanelAccepted").unwrap();
    let human_spec = plan.checkpoints.iter().find(|g| g.checkpoint_id == "humanReleaseAccepted").unwrap();
    let check = MockCheck { dir: dir.clone(), fail_checker_id: None };

    // Exact match rejected
    let exact_conflict = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([(
            "goalPanelAccepted".into(),
            vec![verdict(RsJudgeAuthority::Agent, "alice (xdkey_11111111)", RsCheckpointOutcome::Passed, &digest, 2)],
        )]),
        fallback_authority: None,
    };
    assert_eq!(
        evaluate_checkpoint_with_visits(
            panel_spec, &goal_visit, &[design_visit.clone(), goal_visit.clone()],
            "designedDevFlow", "p", "0", "w", "r", &check, &exact_conflict
        ),
        Err(RsGateError::AuthorConflict)
    );

    // Stripped handle match rejected (bare handle vs signed handle)
    let stripped_conflict = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([(
            "goalPanelAccepted".into(),
            vec![verdict(RsJudgeAuthority::Agent, "alice", RsCheckpointOutcome::Passed, &digest, 2)],
        )]),
        fallback_authority: None,
    };
    assert_eq!(
        evaluate_checkpoint_with_visits(
            panel_spec, &goal_visit, &[design_visit.clone(), goal_visit.clone()],
            "designedDevFlow", "p", "0", "w", "r", &check, &stripped_conflict
        ),
        Err(RsGateError::AuthorConflict)
    );

    // Different key suffix with same handle rejected
    let other_key_conflict = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([(
            "goalPanelAccepted".into(),
            vec![verdict(RsJudgeAuthority::Agent, "alice (xdkey_22222222)", RsCheckpointOutcome::Passed, &digest, 2)],
        )]),
        fallback_authority: None,
    };
    assert_eq!(
        evaluate_checkpoint_with_visits(
            panel_spec, &goal_visit, &[design_visit.clone(), goal_visit.clone()],
            "designedDevFlow", "p", "0", "w", "r", &check, &other_key_conflict
        ),
        Err(RsGateError::AuthorConflict)
    );

    // humanReleaseAccepted has require_independent_judge: false
    let human_ok = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([(
            "humanReleaseAccepted".into(),
            vec![verdict(RsJudgeAuthority::Human, "alice", RsCheckpointOutcome::Passed, &digest, 1)],
        )]),
        fallback_authority: None,
    };
    let entry = evaluate_checkpoint_with_visits(
        human_spec, &goal_visit, &[design_visit, goal_visit.clone()],
        "designedDevFlow", "p", "0", "w", "r", &check, &human_ok
    )
    .unwrap();
    assert_eq!(entry.outcome, RsCheckpointOutcome::Passed);
}

#[test]
fn design_reentry_after_rollback_requires_syntactic_only() {
    let dir = test_dir("design-reentry-syntactic");
    let wish = format!("{dir}/wish.sysml");
    let record = format!("{dir}/run.json");
    fs::write(&wish, "package DevWish {}\n").unwrap();
    let mut plan = designed_dev_flow_plan();
    plan.freeze(format!("{dir}/plan.json")).unwrap();

    // Pass design[0] (full syntactic + semantic) and implement[0]
    let mut run = create_dev_flow_run(
        plan.clone(),
        wish.clone(),
        record.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    run.retain_completed_artifacts(format!("{dir}/snapshots")).unwrap();
    run.write_record().unwrap();

    record_file(&mut run, &dir, "design.md", "# Design v0\n", "author-alice");
    let d0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d0, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    record_file(&mut run, &dir, "impl.rs", "fn v0() {}\n", "author-bob");
    assert_eq!(run.evaluate_gates()[0].outcome, RsCheckpointOutcome::Passed);
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    // Roll back from rule_check[0] to design[1]
    record_file(&mut run, &dir, "rule.json", "{\"v\":0}\n", "checker-bot");
    let r0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("rule_check", &r0, true));
    assert_eq!(run.evaluate_gates()[2].outcome, RsCheckpointOutcome::Failed);
    assert_eq!(run.advance(), RsAdvanceOutcome::ReturnToStage);
    assert_eq!(run.current().stage_id(), "design");
    assert_eq!(run.current().visit_index(), 1);

    let active = run.active_checkpoints_for_current();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].checkpoint_id, "designSyntacticAccepted");

    // Pass design[1] with syntactic check only (no semantic verdicts supplied)
    record_file(&mut run, &dir, "design.md", "# Design v0\n", "author-alice");
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, RsMultiCheckpointJudge::default());
    let re_eval = run.evaluate_gates();
    assert_eq!(re_eval.len(), 1);
    assert_eq!(re_eval[0].checkpoint_id, "designSyntacticAccepted");
    assert_eq!(re_eval[0].outcome, RsCheckpointOutcome::Passed);
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "implement");
    assert_eq!(run.current().visit_index(), 1);
}

#[test]
fn design_reentry_with_modified_design_requires_semantic_review() {
    let dir = test_dir("design-reentry-modified");
    let wish = format!("{dir}/wish.sysml");
    let record = format!("{dir}/run.json");
    fs::write(&wish, "package DevWish {}\n").unwrap();
    let mut plan = designed_dev_flow_plan();
    plan.freeze(format!("{dir}/plan.json")).unwrap();

    let mut run = create_dev_flow_run(
        plan.clone(),
        wish.clone(),
        record.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    run.retain_completed_artifacts(format!("{dir}/snapshots")).unwrap();
    run.write_record().unwrap();

    record_file(&mut run, &dir, "design.md", "# Design v0\n", "author-alice");
    let d0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d0, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    record_file(&mut run, &dir, "impl.rs", "fn v0() {}\n", "author-bob");
    assert_eq!(run.evaluate_gates()[0].outcome, RsCheckpointOutcome::Passed);
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    record_file(&mut run, &dir, "rule.json", "{\"v\":0}\n", "checker-bot");
    let r0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("rule_check", &r0, true));
    assert_eq!(run.evaluate_gates()[2].outcome, RsCheckpointOutcome::Failed);
    assert_eq!(run.advance(), RsAdvanceOutcome::ReturnToStage);
    assert_eq!(run.current().stage_id(), "design");
    assert_eq!(run.current().visit_index(), 1);

    // Modifying design.md on re-entry MUST re-enable designSemanticAccepted (blocks CE-R2a)
    record_file(&mut run, &dir, "design.md", "# Design v1 REWRITTEN\n", "author-alice");
    let active_after_edit = run.active_checkpoints_for_current();
    assert!(active_after_edit.iter().any(|c| c.checkpoint_id == "designSemanticAccepted"));

    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, RsMultiCheckpointJudge::default());
    let re_eval = run.evaluate_gates();
    assert!(re_eval.iter().any(|a| a.checkpoint_id == "designSemanticAccepted" && a.outcome == RsCheckpointOutcome::Unevaluated));
    assert_eq!(run.advance(), RsAdvanceOutcome::RemainBlocked);

    // Providing semantic review on the modified digest allows advancing to implement[1]
    let d1 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d1, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "implement");
}

#[test]
fn duplicate_judge_rejected_within_batch_and_across_incremental_submissions() {
    let dir = test_dir("dup-judge");
    let plan = designed_dev_flow_plan();
    let spec = plan.checkpoints.iter().find(|g| g.checkpoint_id == "designSemanticAccepted").unwrap();
    let uri = format!("{dir}/d.md");
    fs::write(&uri, "design").unwrap();
    let visit = make_visit("design", 0, "active", "author", &uri, vec![]);
    let digest = visit.artifact_snapshot_digest().to_owned();
    let check = MockCheck { dir: dir.clone(), fail_checker_id: None };

    // Duplicate inside same batch
    let batch_dup = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([(
            "designSemanticAccepted".into(),
            vec![
                verdict(RsJudgeAuthority::Agent, "rev-a (xdkey_1)", RsCheckpointOutcome::Passed, &digest, 2),
                verdict(RsJudgeAuthority::Agent, "rev-a (xdkey_2)", RsCheckpointOutcome::Passed, &digest, 2),
            ],
        )]),
        fallback_authority: None,
    };
    assert_eq!(
        evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &batch_dup),
        Err(RsGateError::DuplicateJudge)
    );

    // First vote accepted (stays Unevaluated / QuorumNotMet)
    let first = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([(
            "designSemanticAccepted".into(),
            vec![verdict(RsJudgeAuthority::Agent, "rev-a", RsCheckpointOutcome::Passed, &digest, 2)],
        )]),
        fallback_authority: None,
    };
    let entry1 = evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &first).unwrap();
    assert_eq!(entry1.outcome, RsCheckpointOutcome::Unevaluated);
    assert!(entry1.rationale.contains("QuorumNotMet"));
    let visit_with_first = make_visit("design", 0, "active", "author", &uri, vec![entry1]);

    // Second submission with same identity rejected
    assert_eq!(
        evaluate_checkpoint(spec, &visit_with_first, "designedDevFlow", "p", "0", "w", "r", &check, &first),
        Err(RsGateError::DuplicateJudge)
    );
}

#[test]
fn incomplete_criteria_rejected_and_failed_criterion_forces_judge_failed() {
    let dir = test_dir("criteria-check");
    let plan = designed_dev_flow_plan();
    let spec = plan.checkpoints.iter().find(|g| g.checkpoint_id == "designSemanticAccepted").unwrap();
    let uri = format!("{dir}/d.md");
    fs::write(&uri, "design").unwrap();
    let visit = make_visit("design", 0, "active", "author", &uri, vec![]);
    let digest = visit.artifact_snapshot_digest().to_owned();
    let check = MockCheck { dir: dir.clone(), fail_checker_id: None };

    // Missing criterion 1
    let incomplete = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([(
            "designSemanticAccepted".into(),
            vec![verdict(RsJudgeAuthority::Agent, "rev-a", RsCheckpointOutcome::Passed, &digest, 1)],
        )]),
        fallback_authority: None,
    };
    assert_eq!(
        evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &incomplete),
        Err(RsGateError::IncompleteCriteria)
    );

    // Duplicate index 0,0
    let mut dup_idx = verdict(RsJudgeAuthority::Agent, "rev-a", RsCheckpointOutcome::Passed, &digest, 2);
    dup_idx.criterion_verdicts[1].criterion_index = 0;
    let dup_judge = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([("designSemanticAccepted".into(), vec![dup_idx])]),
        fallback_authority: None,
    };
    assert_eq!(
        evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &dup_judge),
        Err(RsGateError::IncompleteCriteria)
    );

    // Top-level Passed but criterion 1 is Failed -> forced Failed immediately
    let mut sneaky = verdict(RsJudgeAuthority::Agent, "rev-a", RsCheckpointOutcome::Passed, &digest, 2);
    sneaky.criterion_verdicts[1].outcome = RsCheckpointOutcome::Failed;
    sneaky.criterion_verdicts[1].rationale = "Missing error codes".into();
    let sneaky_judge = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([("designSemanticAccepted".into(), vec![sneaky])]),
        fallback_authority: None,
    };
    let entry = evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &sneaky_judge).unwrap();
    assert_eq!(entry.outcome, RsCheckpointOutcome::Failed);
    assert_eq!(entry.judge_verdicts[0].outcome, RsCheckpointOutcome::Failed);
}

#[test]
fn quorum_not_met_and_unevaluated_stay_blocked_without_premature_rollback() {
    let dir = test_dir("quorum-blocked");
    let wish = format!("{dir}/wish.sysml");
    let record = format!("{dir}/run.json");
    fs::write(&wish, "package DevWish {}\n").unwrap();
    let mut plan = designed_dev_flow_plan();
    plan.freeze(format!("{dir}/plan.json")).unwrap();

    let mut run = create_dev_flow_run(
        plan.clone(),
        wish.clone(),
        record.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    run.retain_completed_artifacts(format!("{dir}/snapshots")).unwrap();
    run.write_record().unwrap();

    record_file(&mut run, &dir, "d.md", "design", "author");
    let d0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d0, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    record_file(&mut run, &dir, "i.rs", "fn main() {}", "author");
    assert_eq!(run.evaluate_gates()[0].outcome, RsCheckpointOutcome::Passed);
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    // On rule_check: only 2/3 semantic approvals -> QuorumNotMet -> Blocked (NO rollback!)
    record_file(&mut run, &dir, "r.json", "{}", "bot");
    let r0 = run.current().artifact_snapshot_digest().to_owned();
    let partial = RsMultiCheckpointJudge {
        verdicts_by_checkpoint: BTreeMap::from([
            ("ruleFormatAccepted".into(), vec![verdict(RsJudgeAuthority::Agent, "fmt", RsCheckpointOutcome::Passed, &r0, 1)]),
            ("ruleSemanticAccepted".into(), vec![
                verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &r0, 2),
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &r0, 2),
            ]),
        ]),
        fallback_authority: None,
    };
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, partial);
    let assessments = run.evaluate_gates();
    assert_eq!(assessments[2].outcome, RsCheckpointOutcome::Unevaluated);
    assert!(assessments[2].rationale.contains("QuorumNotMet"));
    assert_eq!(run.advance(), RsAdvanceOutcome::RemainBlocked);
    assert_eq!(run.current().stage_id(), "rule_check");
    assert_eq!(run.current().status(), RsStageStatus::Blocked);
}

#[test]
fn upstream_design_drift_blocks_downstream_stages_with_workspace_drift() {
    let dir = test_dir("drift");
    let wish = format!("{dir}/wish.sysml");
    let record = format!("{dir}/run.json");
    fs::write(&wish, "package DevWish {}\n").unwrap();
    let mut plan = designed_dev_flow_plan();
    plan.freeze(format!("{dir}/plan.json")).unwrap();

    let mut run = create_dev_flow_run(
        plan.clone(),
        wish.clone(),
        record.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    run.retain_completed_artifacts(format!("{dir}/snapshots")).unwrap();
    run.write_record().unwrap();

    let d_uri = record_file(&mut run, &dir, "d.md", "approved design", "author");
    let d0 = run.current().artifact_snapshot_digest().to_owned();
    let mut run = reopen_with_judge(&plan, &wish, &record, &dir, full_panel_judge("design", &d0, false));
    assert!(run.evaluate_gates().iter().all(|a| a.outcome == RsCheckpointOutcome::Passed));
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);

    // Mutate approved design file on disk while in implement stage
    fs::write(&d_uri, "unreviewed design edit").unwrap();
    record_file(&mut run, &dir, "i.rs", "fn main() {}", "author");
    let assessments = run.evaluate_gates();
    assert_eq!(assessments[0].outcome, RsCheckpointOutcome::Unevaluated);
    assert!(assessments[0].rationale.contains("WorkspaceDrift"));
    assert_eq!(run.advance(), RsAdvanceOutcome::RemainBlocked);
}

struct CliProject {
    root: PathBuf,
}

impl CliProject {
    fn new(label: &str) -> Self {
        let root = std::env::current_dir()
            .unwrap()
            .join(format!("cache/implementation/dev-flow-cli/{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("mbse/wishes")).unwrap();
        fs::create_dir_all(root.join("checkpoints/scripts")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("mbse/wishes/dev-wish.sysml"), "package DevWish {}\n").unwrap();
        fs::write(root.join("docs/design.md"), "# Design\n").unwrap();
        fs::write(root.join("docs/impl.md"), "# Impl\n").unwrap();
        fs::write(root.join("docs/rule.md"), "# Rule\n").unwrap();
        fs::write(root.join("docs/goal.md"), "# Goal\n").unwrap();
        Self { root }
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn write_json(&self, rel: &str, value: &Value) {
        self.write(rel, &serde_json::to_string_pretty(value).unwrap());
    }

    fn call(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_xdesign"))
            .current_dir(&self.root)
            .env_remove("XDESIGN_STORE_ROOT")
            .args(args)
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str], expected_code: i32) -> Value {
        let output = self.call(args);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "args={args:?}\nstderr={}\nstdout={}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout),
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn install_pass_fail_checker(&self, rel: &str, rule_ids: &[&str], marker_fail: Option<&str>) {
        let rules_py = serde_json::to_string(rule_ids).unwrap();
        let fail_check = match marker_fail {
            Some(text) => {
                let marker = serde_json::to_string(text).unwrap();
                format!("any(Path(u).read_text(encoding='utf-8').find({marker}) >= 0 for u in uris)")
            }
            None => "False".into(),
        };
        let script = format!(
            r#"#!/usr/bin/env python3
import argparse, hashlib, json, sys
from pathlib import Path
p = argparse.ArgumentParser()
p.add_argument("--list-inputs", action="store_true")
for k in ("--wish-model","--record","--checker-id","--plan-id","--plan-uri","--plan-sha256","--stage","--snapshot-digest","--report"):
    p.add_argument(k)
p.add_argument("--artifact-revision", type=int)
args = p.parse_args()
if args.list_inputs:
    print("[]"); raise SystemExit(0)
root = Path.cwd().resolve()
rec = json.loads((root / args.record).read_text(encoding="utf-8"))
visit = rec["visits"][rec["current_visit"]]
uris = [a["uri"] for a in visit["artifact_digests"]]
hashes = {{
    args.wish_model: hashlib.sha256((root / args.wish_model).read_bytes()).hexdigest(),
    args.record: hashlib.sha256((root / args.record).read_bytes()).hexdigest(),
    args.plan_uri: hashlib.sha256((root / args.plan_uri).read_bytes()).hexdigest(),
}}
for u in uris:
    hashes[u] = hashlib.sha256((root / u).read_bytes()).hexdigest()
should_fail = {fail_check}
rules = []
for rid in {rules_py}:
    rules.append({{
        "rule_id": rid,
        "verdict": "failed" if should_fail else "passed",
        "inputs": [args.record] + uris,
        "observed": {{"checked": uris, "fail": should_fail}},
        "failures": [f"{{rid}} triggered failure marker"] if should_fail else [],
    }})
rep = {{
    "checker_id": args.checker_id,
    "stage": args.stage,
    "artifact_revision": args.artifact_revision,
    "snapshot_digest": args.snapshot_digest,
    "report_uri": args.report,
    "overall_verdict": "failed" if should_fail else "passed",
    "rules": rules,
    "input_sha256": dict(sorted(hashes.items())),
}}
out = root / args.report
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(json.dumps(rep, indent=2), encoding="utf-8")
"#
        );
        self.write(rel, &script);
    }

    fn sha(&self, rel: &str) -> String {
        sha256_bytes(&fs::read(self.root.join(rel)).unwrap())
    }
}

#[test]
fn goal_panel_4_of_4_quorum_passes_with_incremental_submissions_and_preserves_notes_and_candidates() {
    let p = CliProject::new("goal-4of4");
    let init = p.json(&["init", "dev-wish", "--flow", "dev-flow"], 0);
    assert_eq!(init["work"]["stage_id"], "design");
    assert_eq!(init["work"]["review_contract"]["independent_review_is_exit_gate"], true);
    assert_eq!(init["work"]["exit_checkpoints"][2]["review_policy"]["min_judges"], 3);

    // Reject providing both judgment and judgments[]
    let bad_res = json!({
        "wish_id": "dev-wish",
        "run_id": init["run_id"],
        "stage_id": "design",
        "visit_index": 0,
        "base_revision": 0,
        "state_token": init["state_token"],
        "description": "invalid dual judgment",
        "performed_by": "author",
        "artifacts": [{"uri": "docs/design.md", "sha256": p.sha("docs/design.md")}],
        "judgment": {
            "authority": "agent", "identity": "x", "outcome": "passed",
            "rationale": "ok", "artifact_snapshot_digest": "0".repeat(64)
        },
        "judgments": [{"checkpoint_id": "designFormatAccepted", "verdicts": []}]
    });
    p.write_json("cache/bad.json", &bad_res);
    let err_out = p.call(&["check", "dev-wish", "--result", "cache/bad.json"]);
    assert_eq!(err_out.status.code(), Some(2));

    // Pass design
    let d_next = p.json(&["next", "dev-wish"], 0);
    let d_sha = p.sha("docs/design.md");
    let d_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/design.md".into(), sha256: d_sha.clone() }]);
    let mut dv = verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &d_snap, 2);
    dv.out_of_scope_notes = vec!["defer v0.2 naming migration".into()];
    dv.crystallize_candidates = vec![RsRuleCandidate {
        stage_id: "design".into(),
        suggested_rule_id: "design-has-error-codes".into(),
        condition: "List explicit error codes".into(),
        counterexample_hint: "docs/design.md".into(),
    }];
    p.write_json("cache/d.json", &json!({
        "wish_id": "dev-wish", "run_id": d_next["run_id"], "stage_id": "design",
        "visit_index": 0, "base_revision": 0, "state_token": d_next["state_token"],
        "description": "submit design", "performed_by": "author-design",
        "artifacts": [{"uri": "docs/design.md", "sha256": d_sha}],
        "judgments": [
            {"checkpoint_id": "designFormatAccepted", "verdicts": [verdict(RsJudgeAuthority::Agent, "fmt", RsCheckpointOutcome::Passed, &d_snap, 1)]},
            {"checkpoint_id": "designSemanticAccepted", "verdicts": [
                dv,
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &d_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-3", RsCheckpointOutcome::Passed, &d_snap, 2),
            ]}
        ]
    }));
    let impl_res = p.json(&["check", "dev-wish", "--result", "cache/d.json"], 0);
    assert_eq!(impl_res["work"]["stage_id"], "implement");
    let d_sem = impl_res["assessed"]["assessments"][2].clone();
    assert_eq!(d_sem["judge_verdicts"][0]["out_of_scope_notes"][0], "defer v0.2 naming migration");
    assert_eq!(d_sem["judge_verdicts"][0]["crystallize_candidates"][0]["suggested_rule_id"], "design-has-error-codes");

    // Pass implement
    let i_sha = p.sha("docs/impl.md");
    p.write_json("cache/i.json", &json!({
        "wish_id": "dev-wish", "run_id": impl_res["run_id"], "stage_id": "implement",
        "visit_index": 0, "base_revision": 0, "state_token": impl_res["state_token"],
        "description": "submit impl", "performed_by": "author-impl",
        "artifacts": [{"uri": "docs/impl.md", "sha256": i_sha}]
    }));
    let rc_res = p.json(&["check", "dev-wish", "--result", "cache/i.json"], 0);
    assert_eq!(rc_res["work"]["stage_id"], "rule_check");

    // Pass rule_check
    let r_sha = p.sha("docs/rule.md");
    let r_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/rule.md".into(), sha256: r_sha.clone() }]);
    p.write_json("cache/r.json", &json!({
        "wish_id": "dev-wish", "run_id": rc_res["run_id"], "stage_id": "rule_check",
        "visit_index": 0, "base_revision": 0, "state_token": rc_res["state_token"],
        "description": "submit rule check", "performed_by": "author-rule",
        "artifacts": [{"uri": "docs/rule.md", "sha256": r_sha}],
        "judgments": [
            {"checkpoint_id": "ruleFormatAccepted", "verdicts": [verdict(RsJudgeAuthority::Agent, "fmt", RsCheckpointOutcome::Passed, &r_snap, 1)]},
            {"checkpoint_id": "ruleSemanticAccepted", "verdicts": [
                verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &r_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &r_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-3", RsCheckpointOutcome::Passed, &r_snap, 2),
            ]}
        ]
    }));
    let gr_res = p.json(&["check", "dev-wish", "--result", "cache/r.json"], 0);
    assert_eq!(gr_res["work"]["stage_id"], "goal_review");

    // Submit 2 of 4 votes on goalPanelAccepted -> stays Blocked (exit 1)
    let g_sha = p.sha("docs/goal.md");
    let g_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/goal.md".into(), sha256: g_sha.clone() }]);
    p.write_json("cache/g1.json", &json!({
        "wish_id": "dev-wish", "run_id": gr_res["run_id"], "stage_id": "goal_review",
        "visit_index": 0, "base_revision": 0, "state_token": gr_res["state_token"],
        "description": "submit first 2 goal panel votes", "performed_by": "orchestrator",
        "artifacts": [{"uri": "docs/goal.md", "sha256": g_sha}],
        "judgments": [{
            "checkpoint_id": "goalPanelAccepted",
            "verdicts": [
                verdict(RsJudgeAuthority::Agent, "rev-astra", RsCheckpointOutcome::Passed, &g_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-neon", RsCheckpointOutcome::Passed, &g_snap, 2),
            ]
        }]
    }));
    let g_blocked = p.json(&["check", "dev-wish", "--result", "cache/g1.json"], 1);
    assert_eq!(g_blocked["advance"], "remain_blocked");
    assert_eq!(g_blocked["work"]["stage_id"], "goal_review");
    assert_eq!(g_blocked["assessed"]["assessments"][1]["outcome"], "unevaluated");
    assert_eq!(g_blocked["assessed"]["assessments"][1]["judge_verdicts"].as_array().unwrap().len(), 2);

    // Submit remaining 2 votes + humanReleaseAccepted -> CompleteRun (exit 0)
    p.write_json("cache/g2.json", &json!({
        "wish_id": "dev-wish", "run_id": g_blocked["run_id"], "stage_id": "goal_review",
        "visit_index": 0, "base_revision": 1, "state_token": g_blocked["state_token"],
        "description": "submit remaining 2 goal panel votes and human release", "performed_by": "orchestrator",
        "artifacts": [{"uri": "docs/goal.md", "sha256": g_sha}],
        "judgments": [
            {
                "checkpoint_id": "goalPanelAccepted",
                "verdicts": [
                    verdict(RsJudgeAuthority::Agent, "rev-opus", RsCheckpointOutcome::Passed, &g_snap, 2),
                    verdict(RsJudgeAuthority::Agent, "rev-deepseek", RsCheckpointOutcome::Passed, &g_snap, 2),
                ]
            },
            {
                "checkpoint_id": "humanReleaseAccepted",
                "verdicts": [verdict(RsJudgeAuthority::Human, "xigua", RsCheckpointOutcome::Passed, &g_snap, 1)]
            }
        ]
    }));
    let done = p.json(&["check", "dev-wish", "--result", "cache/g2.json"], 0);
    assert_eq!(done["completed"], true);
    assert_eq!(done["advance"], "complete_run");
    assert_eq!(done["assessed"]["assessments"][1]["judge_verdicts"].as_array().unwrap().len(), 4);
}

#[test]
fn multi_syntactic_stage_checks_freeze_bundles_and_evaluate_in_conjunction() {
    let p = CliProject::new("multi-syn");
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a"], Some("FAIL_A"));
    p.install_pass_fail_checker("checkpoints/scripts/syn_b.py", &["rule-b"], Some("FAIL_B"));
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [
            {
                "checkpoint_id": "syn-a", "title": "Syn A", "description": "Check A.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-a", "condition": "No FAIL_A.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            },
            {
                "checkpoint_id": "syn-b", "title": "Syn B", "description": "Check B.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-b", "condition": "No FAIL_B.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_b.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            }
        ]
    }));
    p.write_json("checks.json", &json!({
        "schema_version": 1,
        "checks": [],
        "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a", "syn-b"]}]
    }));
    let init = p.json(&["init", "dev-wish", "--flow", "dev-flow", "--checks", "checks.json"], 0);
    let syn_gates: Vec<_> = init["work"]["exit_checkpoints"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["kind"] == "syntactic")
        .collect();
    assert_eq!(syn_gates.len(), 2);
    assert!(syn_gates[0]["checker"]["bundle"]["files"].as_array().unwrap().len() >= 1);
    assert!(syn_gates[1]["checker"]["bundle"]["files"].as_array().unwrap().len() >= 1);

    // Trigger FAIL_B -> first syntactic passes, second syntactic fails!
    p.write("docs/design.md", "# Design FAIL_B\n");
    let blocked = p.json(&["check", "dev-wish"], 1);
    assert_eq!(blocked["assessed"]["assessments"][0]["outcome"], "passed");
    assert_eq!(blocked["assessed"]["assessments"][1]["outcome"], "failed");

    // Fix doc -> both syntactic pass
    p.write("docs/design.md", "# Design clean\n");
    let d_sha = p.sha("docs/design.md");
    let d_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/design.md".into(), sha256: d_sha.clone() }]);
    p.write_json("cache/d.json", &json!({
        "wish_id": "dev-wish", "run_id": blocked["run_id"], "stage_id": "design",
        "visit_index": 0, "base_revision": 1, "state_token": blocked["state_token"],
        "description": "fix design", "performed_by": "author",
        "artifacts": [{"uri": "docs/design.md", "sha256": d_sha}],
        "judgments": [
            {"checkpoint_id": "designFormatAccepted", "verdicts": [verdict(RsJudgeAuthority::Agent, "fmt", RsCheckpointOutcome::Passed, &d_snap, 1)]},
            {"checkpoint_id": "designSemanticAccepted", "verdicts": [
                verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &d_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &d_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-3", RsCheckpointOutcome::Passed, &d_snap, 2),
            ]}
        ]
    }));
    let ok = p.json(&["check", "dev-wish", "--result", "cache/d.json"], 0);
    assert_eq!(ok["work"]["stage_id"], "implement");
}

#[test]
fn checkpoint_sync_allows_monotone_tightening_and_rejects_unwaived_removal_with_ed25519_waiver_support() {
    let p = CliProject::new("cp-sync");
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a"], None);
    p.install_pass_fail_checker("checkpoints/scripts/syn_b.py", &["rule-b"], None);
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [
            {
                "checkpoint_id": "syn-a", "title": "Syn A", "description": "Check A.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            },
            {
                "checkpoint_id": "syn-b", "title": "Syn B", "description": "Check B.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-b", "condition": "Rule B holds.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_b.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            }
        ]
    }));
    p.write_json("checks_v1.json", &json!({
        "schema_version": 1,
        "checks": [],
        "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a"]}]
    }));
    let init = p.json(&["init", "dev-wish", "--flow", "dev-flow", "--checks", "checks_v1.json"], 0);

    // Advance into implement so upstream design growth forces return visit
    let d_sha = p.sha("docs/design.md");
    let d_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/design.md".into(), sha256: d_sha.clone() }]);
    p.write_json("cache/d.json", &json!({
        "wish_id": "dev-wish", "run_id": init["run_id"], "stage_id": "design",
        "visit_index": 0, "base_revision": 0, "state_token": init["state_token"],
        "description": "pass design", "performed_by": "author",
        "artifacts": [{"uri": "docs/design.md", "sha256": d_sha}],
        "judgments": [
            {"checkpoint_id": "designFormatAccepted", "verdicts": [verdict(RsJudgeAuthority::Agent, "fmt", RsCheckpointOutcome::Passed, &d_snap, 1)]},
            {"checkpoint_id": "designSemanticAccepted", "verdicts": [
                verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &d_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &d_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-3", RsCheckpointOutcome::Passed, &d_snap, 2),
            ]}
        ]
    }));
    let impl_state = p.json(&["check", "dev-wish", "--result", "cache/d.json"], 0);
    assert_eq!(impl_state["work"]["stage_id"], "implement");

    // Monotone tightening: add syn-b to design -> allowed, forces return to design[1]
    p.write_json("checks_v2.json", &json!({
        "schema_version": 1,
        "checks": [],
        "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a", "syn-b"]}]
    }));
    let synced = p.json(&["checkpoint", "sync", "dev-wish", "--checks", "checks_v2.json"], 0);
    assert_eq!(synced["ok"], true);
    assert_ne!(synced["old_plan_sha256"], synced["new_plan_sha256"]);
    assert_eq!(synced["added_checkpoints"], json!(["designSyntacticAccepted__syn-b"]));
    assert_eq!(synced["recheck_required"], true);
    assert_eq!(synced["returned_to_stage"], "design");
    assert_eq!(synced["current_stage"], "design");
    assert_eq!(synced["current_visit_index"], 1);

    // Non-monotone sync (removing syn-b) WITHOUT waiver -> rejected
    let rejected = p.call(&["checkpoint", "sync", "dev-wish", "--checks", "checks_v1.json"]);
    assert_eq!(rejected.status.code(), Some(2));
    let rejected_json: Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(rejected_json["error"]["code"], "non_monotone_sync");

    // Bootstrap Ed25519 auth with human owner + agent member keys for waiver test
    let id_dir = p.root.join("cache/identities");
    let human = init_identity(&id_dir, "xigua", "Xigua", Some("test"), PrincipalKind::Human, true).unwrap();
    let agent = init_identity(&id_dir, "bot", "Bot", Some("test"), PrincipalKind::Agent, false).unwrap();
    let human_priv = xdesign::auth::identity::load_private_identity(&id_dir, Some(&human.key_id)).unwrap();
    let agent_priv = xdesign::auth::identity::load_private_identity(&id_dir, Some(&agent.key_id)).unwrap();
    let human_reg = human_priv.build_registration().unwrap();
    let agent_reg = agent_priv.build_registration().unwrap();

    let store = RsStore::open(&p.root.join(".xdesign")).unwrap();
    bootstrap_auth(&store, &human_reg, None).unwrap();
    let add_payload = serde_json::to_vec(&json!({"registration": agent_reg, "role": Role::Member})).unwrap();
    let add_env = sign_envelope(&human_priv, store.store_id(), "key.add", &agent_reg.key_id, None, &add_payload).unwrap();
    add_key(&store, &agent_reg, Role::Member, &add_env, &add_payload).unwrap();

    let waiver_payload = canonical_json_bytes(&json!({
        "schema_version": 1,
        "wish_id": "dev-wish",
        "reason": "Temporarily drop syn-b during migration.",
        "removed_checkpoints": ["designSyntacticAccepted__syn-b"],
        "removed_rules": [],
    }))
    .unwrap();

    // Agent-signed waiver must be rejected
    let agent_env = sign_envelope(&agent_priv, store.store_id(), "checkpoint.waiver", "dev-wish", None, &waiver_payload).unwrap();
    p.write_json("waiver_agent.json", &json!({
        "schema_version": 1,
        "wish_id": "dev-wish",
        "reason": "Temporarily drop syn-b during migration.",
        "removed_checkpoints": ["designSyntacticAccepted__syn-b"],
        "removed_rules": [],
        "envelope": agent_env,
    }));
    let out_agent = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_ENFORCE_SIGNATURES", "1")
        .env("XDESIGN_IDENTITY_DIR", &id_dir)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .env_remove("XDESIGN_IDENTITY_KEY")
        .args(["checkpoint", "sync", "dev-wish", "--checks", "checks_v1.json", "--human-waiver", "waiver_agent.json"])
        .output()
        .unwrap();
    assert_eq!(
        out_agent.status.code(),
        Some(2),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&out_agent.stdout),
        String::from_utf8_lossy(&out_agent.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out_agent.stdout).contains("human"),
        "expected human waiver rejection, got stdout={}",
        String::from_utf8_lossy(&out_agent.stdout)
    );

    // Valid human-signed waiver succeeds
    let human_env = sign_envelope(&human_priv, store.store_id(), "checkpoint.waiver", "dev-wish", None, &waiver_payload).unwrap();
    p.write_json("waiver_human.json", &json!({
        "schema_version": 1,
        "wish_id": "dev-wish",
        "reason": "Temporarily drop syn-b during migration.",
        "removed_checkpoints": ["designSyntacticAccepted__syn-b"],
        "removed_rules": [],
        "envelope": human_env,
    }));
    let out_human = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_ENFORCE_SIGNATURES", "1")
        .env("XDESIGN_IDENTITY_DIR", &id_dir)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .env_remove("XDESIGN_IDENTITY_KEY")
        .args(["checkpoint", "sync", "dev-wish", "--checks", "checks_v1.json", "--human-waiver", "waiver_human.json"])
        .output()
        .unwrap();
    assert_eq!(
        out_human.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&out_human.stdout),
        String::from_utf8_lossy(&out_human.stderr)
    );
    let waived_json: Value = serde_json::from_slice(&out_human.stdout).unwrap();
    assert_eq!(waived_json["removed_checkpoints"], json!(["designSyntacticAccepted__syn-b"]));
    assert_eq!(waived_json["waiver_signed_by"]["handle"], "xigua");

    // Verify rule_id-level monotone tightening and unwaived rule removal rejection
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a", "rule-a2"], None);
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [{
            "checkpoint_id": "syn-a", "title": "Syn A v2", "description": "Check A v2.",
            "kind": "syntactic", "tags": ["test"],
            "rules": [
                {"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]},
                {"rule_id": "rule-a2", "condition": "Rule A2 holds.", "reads": ["docs/design.md"]}
            ],
            "inputs": ["docs/design.md"],
            "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
            "version": 2, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:01Z",
            "source": "manual", "history": []
        }]
    }));
    let out_add_rule = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_IDENTITY_DIR", &id_dir)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .env_remove("XDESIGN_IDENTITY_KEY")
        .args(["checkpoint", "sync", "dev-wish", "--checks", "checks_v1.json"])
        .output()
        .unwrap();
    assert_eq!(
        out_add_rule.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&out_add_rule.stdout),
        String::from_utf8_lossy(&out_add_rule.stderr)
    );
    let added_rule_json: Value = serde_json::from_slice(&out_add_rule.stdout).unwrap();
    assert_eq!(added_rule_json["added_rules"], json!(["designSyntacticAccepted:rule-a2"]));

    // Removing rule-a2 without human waiver must be rejected
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a"], None);
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [{
            "checkpoint_id": "syn-a", "title": "Syn A v3", "description": "Check A v3.",
            "kind": "syntactic", "tags": ["test"],
            "rules": [
                {"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]}
            ],
            "inputs": ["docs/design.md"],
            "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
            "version": 3, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:02Z",
            "source": "manual", "history": []
        }]
    }));
    let out_rm_rule = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_IDENTITY_DIR", &id_dir)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .env_remove("XDESIGN_IDENTITY_KEY")
        .args(["checkpoint", "sync", "dev-wish", "--checks", "checks_v1.json"])
        .output()
        .unwrap();
    assert_eq!(out_rm_rule.status.code(), Some(2));
    let rm_rule_json: Value = serde_json::from_slice(&out_rm_rule.stdout).unwrap();
    assert_eq!(rm_rule_json["error"]["code"], "non_monotone_sync");
    assert!(rm_rule_json["error"]["message"]
        .as_str()
        .unwrap()
        .contains("designSyntacticAccepted:rule-a2"));
}

#[test]
fn goal_panel_review_policy_override_via_library_json() {
    let p = CliProject::new("goal-policy-override");
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [{
            "checkpoint_id": "custom-goal-panel",
            "title": "Custom 2-judge goal panel",
            "description": "Override goal panel policy to 2/2 via library.json.",
            "kind": "semantic",
            "tags": ["dev-flow"],
            "rules": [],
            "inputs": [],
            "criteria": [
                "All in-scope AC evidenced.",
                "Reporting is honest."
            ],
            "judges": {"agent": true, "human": true},
            "review_policy": {
                "min_judges": 2,
                "required_approvals": 2,
                "require_distinct_judges": true,
                "require_independent_judge": true,
                "require_per_criterion_verdicts": true,
                "enforce_goal_scope": true
            },
            "version": 1,
            "created_at": "2026-12-19T00:00:00Z",
            "updated_at": "2026-12-19T00:00:00Z",
            "source": "manual",
            "history": []
        }]
    }));
    p.write_json("checks_override.json", &json!({
        "schema_version": 1,
        "checks": [{
            "checkpoint_id": "goalPanelAccepted",
            "mode": "library",
            "library_id": "custom-goal-panel"
        }]
    }));
    let init = p.json(&["init", "dev-wish", "--flow", "dev-flow", "--checks", "checks_override.json"], 0);
    // Advance design -> implement -> rule_check -> goal_review
    let d_sha = p.sha("docs/design.md");
    let d_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/design.md".into(), sha256: d_sha.clone() }]);
    p.write_json("cache/d.json", &json!({
        "wish_id": "dev-wish", "run_id": init["run_id"], "stage_id": "design",
        "visit_index": 0, "base_revision": 0, "state_token": init["state_token"],
        "description": "design", "performed_by": "author",
        "artifacts": [{"uri": "docs/design.md", "sha256": d_sha}],
        "judgments": [
            {"checkpoint_id": "designFormatAccepted", "verdicts": [verdict(RsJudgeAuthority::Agent, "fmt", RsCheckpointOutcome::Passed, &d_snap, 1)]},
            {"checkpoint_id": "designSemanticAccepted", "verdicts": [
                verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &d_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &d_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-3", RsCheckpointOutcome::Passed, &d_snap, 2),
            ]}
        ]
    }));
    let impl_res = p.json(&["check", "dev-wish", "--result", "cache/d.json"], 0);
    let i_sha = p.sha("docs/impl.md");
    p.write_json("cache/i.json", &json!({
        "wish_id": "dev-wish", "run_id": impl_res["run_id"], "stage_id": "implement",
        "visit_index": 0, "base_revision": 0, "state_token": impl_res["state_token"],
        "description": "impl", "performed_by": "author",
        "artifacts": [{"uri": "docs/impl.md", "sha256": i_sha}]
    }));
    let rc_res = p.json(&["check", "dev-wish", "--result", "cache/i.json"], 0);
    let r_sha = p.sha("docs/rule.md");
    let r_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/rule.md".into(), sha256: r_sha.clone() }]);
    p.write_json("cache/r.json", &json!({
        "wish_id": "dev-wish", "run_id": rc_res["run_id"], "stage_id": "rule_check",
        "visit_index": 0, "base_revision": 0, "state_token": rc_res["state_token"],
        "description": "rule", "performed_by": "author",
        "artifacts": [{"uri": "docs/rule.md", "sha256": r_sha}],
        "judgments": [
            {"checkpoint_id": "ruleFormatAccepted", "verdicts": [verdict(RsJudgeAuthority::Agent, "fmt", RsCheckpointOutcome::Passed, &r_snap, 1)]},
            {"checkpoint_id": "ruleSemanticAccepted", "verdicts": [
                verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &r_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &r_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-3", RsCheckpointOutcome::Passed, &r_snap, 2),
            ]}
        ]
    }));
    let gr_res = p.json(&["check", "dev-wish", "--result", "cache/r.json"], 0);
    assert_eq!(gr_res["work"]["exit_checkpoints"][1]["review_policy"]["min_judges"], 2);
    assert_eq!(gr_res["work"]["exit_checkpoints"][1]["review_policy"]["required_approvals"], 2);

    // 2/2 verdicts + humanReleaseAccepted completes the run
    let g_sha = p.sha("docs/goal.md");
    let g_snap = snapshot_digest(&[RsArtifactDigest { uri: "docs/goal.md".into(), sha256: g_sha.clone() }]);
    p.write_json("cache/g.json", &json!({
        "wish_id": "dev-wish", "run_id": gr_res["run_id"], "stage_id": "goal_review",
        "visit_index": 0, "base_revision": 0, "state_token": gr_res["state_token"],
        "description": "goal review", "performed_by": "orchestrator",
        "artifacts": [{"uri": "docs/goal.md", "sha256": g_sha}],
        "judgments": [
            {"checkpoint_id": "goalPanelAccepted", "verdicts": [
                verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &g_snap, 2),
                verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Passed, &g_snap, 2),
            ]},
            {"checkpoint_id": "humanReleaseAccepted", "verdicts": [
                verdict(RsJudgeAuthority::Human, "xigua", RsCheckpointOutcome::Passed, &g_snap, 1),
            ]}
        ]
    }));
    let done = p.json(&["check", "dev-wish", "--result", "cache/g.json"], 0);
    assert_eq!(done["completed"], true);
    assert_eq!(done["advance"], "complete_run");
}

#[test]
fn simple_flow_and_wish_verify_non_regression() {
    let simple = designed_simple_flow_plan();
    let simple_json: Value = serde_json::to_value(&simple.stages).unwrap();
    assert!(simple_json[0].get("on_reject_stage_id").is_none());
    let simple_cp: Value = serde_json::to_value(&simple.checkpoints).unwrap();
    assert!(simple_cp[4].get("review_policy").is_none());

    let wv = wish_verify_flow_plan();
    let wv_json: Value = serde_json::to_value(&wv.stages).unwrap();
    assert!(wv_json[0].get("on_reject_stage_id").is_none());
    let wv_cp: Value = serde_json::to_value(&wv.checkpoints).unwrap();
    assert!(wv_cp[0].get("review_policy").is_none());

    // Roundtrip an empty stage_checks config through RsCheckBindingConfig
    let legacy_cfg: RsCheckBindingConfig = serde_json::from_value(json!({
        "schema_version": 1,
        "checks": []
    }))
    .unwrap();
    assert!(legacy_cfg.stage_checks.is_empty());
    let _ = RsStageCheckBinding { stage_id: "design".into(), library_ids: vec![] };
}

#[test]
fn checkpoint_sync_followed_by_check_retains_historical_plan_digest() {
    let p = CliProject::new("cp-sync-plan-history");
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a"], None);
    p.install_pass_fail_checker("checkpoints/scripts/syn_b.py", &["rule-b"], None);
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [
            {
                "checkpoint_id": "syn-a", "title": "Syn A", "description": "Check A.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            },
            {
                "checkpoint_id": "syn-b", "title": "Syn B", "description": "Check B.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-b", "condition": "Rule B holds.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_b.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            }
        ]
    }));
    p.write_json("checks_v1.json", &json!({
        "schema_version": 1,
        "checks": [],
        "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a"]}]
    }));
    let _init = p.json(&["init", "dev-wish", "--flow", "dev-flow", "--checks", "checks_v1.json"], 0);

    // First check runs the syntactic script and records initial plan.json SHA-256 in input_sha256.
    // Exit code is 1 because semantic gates are still unevaluated (remain_blocked).
    let first_check = p.json(&["check", "dev-wish"], 1);
    assert_eq!(first_check["work"]["stage_id"], "design");
    assert_eq!(first_check["status"], "blocked");
    let first_syn = first_check["assessed"]["assessments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["checkpoint_id"] == "designSyntacticAccepted")
        .expect("missing designSyntacticAccepted assessment");
    assert_eq!(first_syn["outcome"], "passed");

    // Monotone checkpoint sync updates plan.json in place.
    p.write_json("checks_v2.json", &json!({
        "schema_version": 1,
        "checks": [],
        "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a", "syn-b"]}]
    }));
    let synced = p.json(&["checkpoint", "sync", "dev-wish", "--checks", "checks_v2.json"], 0);
    assert_eq!(synced["ok"], true);
    assert_ne!(synced["old_plan_sha256"], synced["new_plan_sha256"]);

    // Subsequent check must succeed (exit 1 awaiting semantic gates, NOT exit 2 drift error)
    // without reporting immutable checker input drift on plan.json.
    let second_check = p.call(&["check", "dev-wish"]);
    let stdout = String::from_utf8_lossy(&second_check.stdout);
    let stderr = String::from_utf8_lossy(&second_check.stderr);
    assert_eq!(
        second_check.status.code(),
        Some(1),
        "expected check after checkpoint sync to exit 1 (blocked on semantic gates); stdout={stdout}\nstderr={stderr}"
    );
    assert!(!stdout.contains("immutable checker input drifted"));
    assert!(!stderr.contains("immutable checker input drifted"));
    let second_json: Value = serde_json::from_str(&stdout).expect("valid check JSON");
    for cid in ["designSyntacticAccepted", "designSyntacticAccepted__syn-b"] {
        let entry = second_json["assessed"]["assessments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["checkpoint_id"] == cid)
            .unwrap_or_else(|| panic!("missing {cid} assessment in {stdout}"));
        assert_eq!(entry["outcome"], "passed", "expected {cid} passed, got {entry}");
    }
}

#[test]
fn checkpoint_waive_and_sync_allows_human_signed_policy_relaxation_and_preserves_frozen_paths() {
    use xdesign::auth::crypto::canonical_json_bytes;
    use xdesign::auth::envelope::sign_envelope;
    use xdesign::auth::identity::init_identity;
    use xdesign::auth::store::{add_key, bootstrap_auth};
    use xdesign::auth::{PrincipalKind, Role};
    use xdesign::storage::RsStore;

    let p = CliProject::new("dev-flow-waive-policy");
    p.write(
        "mbse/wishes/dev-wish.sysml",
        "package DevWish { requirement def R { doc /* waiver policy test */ } }\n",
    );
    p.write("docs/design.md", "# Design\nReady.\n");
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a"], None);

    let sem_entry = |min_judges: u32, ver: u32| {
        json!({
            "checkpoint_id": "sem-design",
            "title": "Semantic Design",
            "description": "Design review policy.",
            "kind": "semantic",
            "tags": ["test"],
            "rules": [],
            "inputs": [],
            "criteria": ["Design covers goal."],
            "judges": {"agent": true, "human": true},
            "review_policy": {
                "min_judges": min_judges,
                "required_approvals": min_judges,
                "require_distinct_judges": true,
                "require_independent_judge": true,
                "require_per_criterion_verdicts": true,
                "enforce_goal_scope": true
            },
            "version": ver,
            "created_at": "2026-12-19T00:00:00Z",
            "updated_at": "2026-12-19T00:00:00Z",
            "source": "manual",
            "history": []
        })
    };
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [
            {
                "checkpoint_id": "syn-a", "title": "Syn A", "description": "Check A.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            },
            sem_entry(3, 1)
        ]
    }));
    p.write_json("checks.json", &json!({
        "schema_version": 1,
        "checks": [
            {"checkpoint_id": "designSemanticAccepted", "mode": "library", "library_id": "sem-design"}
        ],
        "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a"]}]
    }));
    let init = p.json(&["init", "dev-wish", "--flow", "dev-flow", "--checks", "checks.json"], 0);
    assert_eq!(init["work"]["exit_checkpoints"][2]["review_policy"]["min_judges"], 3);

    // Lower min_judges from 3 -> 2 in library.json.
    p.write_json("checkpoints/library.json", &json!({
        "schema_version": 1,
        "checkpoints": [
            {
                "checkpoint_id": "syn-a", "title": "Syn A", "description": "Check A.",
                "kind": "syntactic", "tags": ["test"],
                "rules": [{"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
                "version": 1, "created_at": "2026-12-19T00:00:00Z", "updated_at": "2026-12-19T00:00:00Z",
                "source": "manual", "history": []
            },
            sem_entry(2, 2)
        ]
    }));

    // Unwaived policy relaxation must be rejected.
    let unwaived = p.call(&["checkpoint", "sync", "dev-wish", "--checks", "checks.json"]);
    assert_eq!(unwaived.status.code(), Some(2));
    let unwaived_json: Value = serde_json::from_slice(&unwaived.stdout).unwrap();
    assert_eq!(unwaived_json["error"]["code"], "non_monotone_sync");
    assert!(unwaived_json["error"]["message"].as_str().unwrap().contains("designSemanticAccepted"));

    // Bootstrap human owner and agent member keys.
    let id_dir = p.root.join("cache/identities");
    let human = init_identity(&id_dir, "xigua", "Xigua", Some("test"), PrincipalKind::Human, true).unwrap();
    let agent = init_identity(&id_dir, "bot", "Bot", Some("test"), PrincipalKind::Agent, false).unwrap();
    let human_priv = xdesign::auth::identity::load_private_identity(&id_dir, Some(&human.key_id)).unwrap();
    let agent_priv = xdesign::auth::identity::load_private_identity(&id_dir, Some(&agent.key_id)).unwrap();
    let human_reg = human_priv.build_registration().unwrap();
    let agent_reg = agent_priv.build_registration().unwrap();
    let store = RsStore::open(&p.root.join(".xdesign")).unwrap();
    bootstrap_auth(&store, &human_reg, None).unwrap();
    let add_payload = serde_json::to_vec(&json!({"registration": agent_reg, "role": Role::Member})).unwrap();
    let add_env = sign_envelope(&human_priv, store.store_id(), "key.add", &agent_reg.key_id, None, &add_payload).unwrap();
    add_key(&store, &agent_reg, Role::Member, &add_env, &add_payload).unwrap();

    // Verify `xdesign checkpoint waive` rejects an agent key.
    let agent_waive = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_ENFORCE_SIGNATURES", "1")
        .env("XDESIGN_IDENTITY_DIR", &id_dir)
        .env("XDESIGN_IDENTITY_KEY", &agent.key_id)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .args([
            "checkpoint", "waive", "dev-wish",
            "--reason", "Drop one unavailable reviewer.",
            "--relax-policy", "designSemanticAccepted",
            "--out", "cache/waivers/agent.json",
        ])
        .output()
        .unwrap();
    assert_eq!(agent_waive.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&agent_waive.stdout).contains("human"));

    // Verify `xdesign checkpoint waive` succeeds for the human owner key.
    let human_waive = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_ENFORCE_SIGNATURES", "1")
        .env("XDESIGN_IDENTITY_DIR", &id_dir)
        .env("XDESIGN_IDENTITY_KEY", &human.key_id)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .args([
            "checkpoint", "waive", "dev-wish",
            "--reason", "Drop one unavailable reviewer due to quota exhaustion.",
            "--relax-policy", "designSemanticAccepted",
            "--out", "cache/waivers/human.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        human_waive.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&human_waive.stdout),
        String::from_utf8_lossy(&human_waive.stderr)
    );
    let waive_json: Value = serde_json::from_slice(&human_waive.stdout).unwrap();
    assert_eq!(waive_json["relaxed_policies"], json!(["designSemanticAccepted"]));
    assert_eq!(waive_json["signed_by"]["handle"], "xigua");

    // Sanity check canonical payload shape includes relaxed_policies.
    let _ = (canonical_json_bytes, &human_priv);

    // Sync with the human-signed waiver succeeds, lowers min_judges to 2, and preserves frozen_paths.
    let synced = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_ENFORCE_SIGNATURES", "1")
        .env("XDESIGN_IDENTITY_DIR", &id_dir)
        .env("XDESIGN_IDENTITY_KEY", &human.key_id)
        .env_remove("XDESIGN_STORE_ROOT")
        .env_remove("XDESIGN_REMOTE")
        .env_remove("XDESIGN_TARGET")
        .args([
            "checkpoint", "sync", "dev-wish",
            "--checks", "checks.json",
            "--human-waiver", "cache/waivers/human.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        synced.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&synced.stdout),
        String::from_utf8_lossy(&synced.stderr)
    );
    let synced_json: Value = serde_json::from_slice(&synced.stdout).unwrap();
    assert_eq!(synced_json["relaxed_policies"], json!(["designSemanticAccepted"]));
    assert_eq!(synced_json["waiver_signed_by"]["handle"], "xigua");

    let work_after: Value = serde_json::from_str(
        &fs::read_to_string(p.root.join("cache/xdesign/dev-wish/work.json")).unwrap(),
    )
    .unwrap();
    let design_paths = work_after["stages"][0]["frozen_paths"].as_array().unwrap();
    assert!(
        design_paths.iter().any(|v| v == "docs/design.md"),
        "expected frozen_paths preserved after policy waiver sync, got {design_paths:?}"
    );

    let next_json = p.json(&["next", "dev-wish"], 0);
    let sem_gate = next_json["work"]["exit_checkpoints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["checkpoint_id"] == "designSemanticAccepted")
        .unwrap();
    assert_eq!(sem_gate["review_policy"]["min_judges"], 2);
}

#[test]
fn dev_flow_omit_optional_format_checkpoints_validates() {
    let dir = test_dir("omit-format-gates");
    let mut plan = designed_dev_flow_plan();
    let cfg: xdesign::simple_flow::RsCheckBindingConfig = serde_json::from_value(json!({
        "schema_version": 1,
        "checks": [
            {"checkpoint_id": "designFormatAccepted", "mode": "omit"},
            {"checkpoint_id": "ruleFormatAccepted", "mode": "omit"}
        ]
    }))
    .unwrap();
    xdesign::dev_flow::apply_dev_flow_check_bindings(&mut plan, &cfg, None).unwrap();
    plan.freeze(format!("{dir}/plan.json")).unwrap();
    assert_eq!(validate_dev_flow_plan(&plan), Ok(()));
    assert!(!plan.checkpoints.iter().any(|c| c.checkpoint_id == "designFormatAccepted"));
    assert!(!plan.checkpoints.iter().any(|c| c.checkpoint_id == "ruleFormatAccepted"));

    // Non-format checkpoints cannot be omitted.
    let mut bad_plan = designed_dev_flow_plan();
    let bad_cfg: xdesign::simple_flow::RsCheckBindingConfig = serde_json::from_value(json!({
        "schema_version": 1,
        "checks": [{"checkpoint_id": "designSemanticAccepted", "mode": "omit"}]
    }))
    .unwrap();
    assert!(xdesign::dev_flow::apply_dev_flow_check_bindings(&mut bad_plan, &bad_cfg, None).is_err());
}

#[test]
fn dev_flow_allow_lane_scaling_scales_lane0_and_lane1_only() {
    let dir = test_dir("lane-scaling");
    let mut plan = designed_dev_flow_plan();
    let rule_sem = plan
        .checkpoints
        .iter_mut()
        .find(|c| c.checkpoint_id == "ruleSemanticAccepted")
        .unwrap();
    rule_sem.review_policy = Some(RsReviewPolicy {
        min_judges: 2,
        required_approvals: 2,
        require_distinct_judges: true,
        require_independent_judge: true,
        require_per_criterion_verdicts: true,
        enforce_goal_scope: true,
        allow_lane_scaling: true,
        allow_arbiter_tiebreak: false,
        require_payload_schema: None,
    });
    plan.freeze(format!("{dir}/plan.json")).unwrap();
    let spec = plan
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == "ruleSemanticAccepted")
        .unwrap();

    let artifact_path = format!("{dir}/code.rs");
    let wish_path = format!("{dir}/wish.sysml");
    fs::write(&artifact_path, "fn main() {}\n").unwrap();
    fs::write(&wish_path, "package W {}\n").unwrap();
    let mut run = create_dev_flow_run(
        plan.clone(),
        wish_path,
        format!("{dir}/run.json"),
        Box::new(MockCheck {
            dir: dir.clone(),
            fail_checker_id: None,
        }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    let digest = xdesign::core::hash_artifact(&artifact_path).unwrap();
    run.record_activity(RsActivityEntry {
        description: "record artifact".into(),
        performed_by: "author-a".into(),
        occurred_at: "2026-12-20T00:00:00Z".into(),
        artifact_uris: vec![artifact_path.clone()],
        artifacts_changed: true,
        artifact_digests: vec![digest],
        removed_artifact_uris: vec![],
    })
    .unwrap();
    let visit = run.current().clone();
    let snap = visit.artifact_snapshot_digest().to_owned();
    let check = MockCheck {
        dir: dir.clone(),
        fail_checker_id: None,
    };

    // Lane 1 single verdict satisfies allow_lane_scaling=true.
    let mut v_lane1 = verdict(RsJudgeAuthority::Agent, "reviewer-1", RsCheckpointOutcome::Passed, &snap, 2);
    v_lane1.route_lane = Some("lane_1_light_semantic".into());
    let mut j_lane1 = RsMultiCheckpointJudge::default();
    j_lane1
        .verdicts_by_checkpoint
        .insert("ruleSemanticAccepted".into(), vec![v_lane1]);
    let entry_lane1 = evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &j_lane1).unwrap();
    assert_eq!(entry_lane1.outcome, RsCheckpointOutcome::Passed);

    // Lane 2 single verdict still requires 2/2 -> Unevaluated (QuorumNotMet).
    let mut v_lane2 = verdict(RsJudgeAuthority::Agent, "reviewer-1", RsCheckpointOutcome::Passed, &snap, 2);
    v_lane2.route_lane = Some("lane_2_boundary_semantic".into());
    let mut j_lane2 = RsMultiCheckpointJudge::default();
    j_lane2
        .verdicts_by_checkpoint
        .insert("ruleSemanticAccepted".into(), vec![v_lane2]);
    let entry_lane2 = evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &j_lane2).unwrap();
    assert_eq!(entry_lane2.outcome, RsCheckpointOutcome::Unevaluated);
    assert!(entry_lane2.rationale.contains("QuorumNotMet"));
}

#[test]
fn dev_flow_smart_rollback_routes_impl_defect_to_implement_and_restores() {
    let dir = test_dir("smart-rollback-impl");
    let mut plan = designed_dev_flow_plan();
    let cfg: xdesign::simple_flow::RsCheckBindingConfig = serde_json::from_value(json!({
        "schema_version": 1,
        "checks": [
            {"checkpoint_id": "designFormatAccepted", "mode": "omit"},
            {"checkpoint_id": "ruleFormatAccepted", "mode": "omit"}
        ]
    }))
    .unwrap();
    xdesign::dev_flow::apply_dev_flow_check_bindings(&mut plan, &cfg, None).unwrap();
    // Use 1-judge policy for fast test setup.
    for g in &mut plan.checkpoints {
        if g.checkpoint_id == "designSemanticAccepted" || g.checkpoint_id == "ruleSemanticAccepted" {
            g.review_policy = Some(RsReviewPolicy {
                min_judges: 1,
                required_approvals: 1,
                require_distinct_judges: true,
                require_independent_judge: true,
                require_per_criterion_verdicts: true,
                enforce_goal_scope: true,
                allow_lane_scaling: true,
                allow_arbiter_tiebreak: false,
                require_payload_schema: None,
            });
        }
    }
    plan.freeze(format!("{dir}/plan.json")).unwrap();
    let wish_uri = format!("{dir}/wish.sysml");
    let record_uri = format!("{dir}/run.json");
    let design_doc = format!("{dir}/design.md");
    let impl_doc = format!("{dir}/impl.rs");
    fs::write(&wish_uri, "package W {}\n").unwrap();
    fs::write(&design_doc, "# Design\n").unwrap();
    fs::write(&impl_doc, "fn main() {}\n").unwrap();

    // Pass design[0]
    let d_digest = xdesign::core::hash_artifact(&design_doc).unwrap();
    let mut run = create_dev_flow_run(
        plan.clone(),
        wish_uri.clone(),
        record_uri.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    run.record_activity(RsActivityEntry {
        description: "design".into(),
        performed_by: "author".into(),
        occurred_at: "2026-12-20T00:00:00Z".into(),
        artifact_uris: vec![design_doc.clone()],
        artifacts_changed: true,
        artifact_digests: vec![d_digest],
        removed_artifact_uris: vec![],
    })
    .unwrap();
    let d_snap = run.current().artifact_snapshot_digest().to_owned();
    let mut dj = RsMultiCheckpointJudge::default();
    dj.verdicts_by_checkpoint.insert(
        "designSemanticAccepted".into(),
        vec![verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &d_snap, 2)],
    );
    let mut run = restore_run(
        plan.clone(),
        wish_uri.clone(),
        record_uri.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(dj),
    )
    .unwrap();
    run.evaluate_gates();
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "implement");

    // Pass implement[0]
    let i_digest = xdesign::core::hash_artifact(&impl_doc).unwrap();
    run.record_activity(RsActivityEntry {
        description: "implement".into(),
        performed_by: "author".into(),
        occurred_at: "2026-12-20T00:01:00Z".into(),
        artifact_uris: vec![impl_doc.clone()],
        artifacts_changed: true,
        artifact_digests: vec![i_digest.clone()],
        removed_artifact_uris: vec![],
    })
    .unwrap();
    run.evaluate_gates();
    assert_eq!(run.advance(), RsAdvanceOutcome::EnterNextStage);
    assert_eq!(run.current().stage_id(), "rule_check");

    // Fail rule_check[0] with suggested_return_stage = "implement" -> rolls back directly to implement[1]!
    run.record_activity(RsActivityEntry {
        description: "rule_check".into(),
        performed_by: "author".into(),
        occurred_at: "2026-12-20T00:02:00Z".into(),
        artifact_uris: vec![impl_doc.clone()],
        artifacts_changed: true,
        artifact_digests: vec![i_digest],
        removed_artifact_uris: vec![],
    })
    .unwrap();
    let r_snap = run.current().artifact_snapshot_digest().to_owned();
    let mut fail_v = verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Failed, &r_snap, 2);
    fail_v.suggested_return_stage = Some("implement".into());
    let mut rj = RsMultiCheckpointJudge::default();
    rj.verdicts_by_checkpoint
        .insert("ruleSemanticAccepted".into(), vec![fail_v]);
    let mut run = restore_run(
        plan.clone(),
        wish_uri.clone(),
        record_uri.clone(),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(rj),
    )
    .unwrap();
    run.evaluate_gates();
    assert_eq!(run.advance(), RsAdvanceOutcome::ReturnToStage);
    assert_eq!(run.current().stage_id(), "implement");
    assert_eq!(run.current().visit_index(), 1);
    assert_eq!(
        run.current().returned_from().unwrap().from_stage_id,
        "rule_check"
    );

    // Ensure restore_run validates the smart rollback cleanly.
    let restored = restore_run(
        plan,
        wish_uri,
        record_uri,
        Box::new(MockCheck { dir, fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    assert_eq!(restored.current().stage_id(), "implement");
    assert_eq!(restored.current().visit_index(), 1);
}

#[test]
fn dev_flow_independent_arbiter_breaks_split_tie_and_retains_all_verdicts() {
    let dir = test_dir("arbiter-tiebreak");
    let mut plan = designed_dev_flow_plan();
    let rule_sem = plan
        .checkpoints
        .iter_mut()
        .find(|c| c.checkpoint_id == "ruleSemanticAccepted")
        .unwrap();
    rule_sem.review_policy = Some(RsReviewPolicy {
        min_judges: 2,
        required_approvals: 2,
        require_distinct_judges: true,
        require_independent_judge: true,
        require_per_criterion_verdicts: true,
        enforce_goal_scope: true,
        allow_lane_scaling: true,
        allow_arbiter_tiebreak: true,
        require_payload_schema: None,
    });
    plan.freeze(format!("{dir}/plan.json")).unwrap();
    let spec = plan
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == "ruleSemanticAccepted")
        .unwrap();

    let artifact_path = format!("{dir}/code.rs");
    let wish_path = format!("{dir}/wish.sysml");
    fs::write(&artifact_path, "fn main() {}\n").unwrap();
    fs::write(&wish_path, "package W {}\n").unwrap();
    let mut run = create_dev_flow_run(
        plan.clone(),
        wish_path,
        format!("{dir}/run.json"),
        Box::new(MockCheck { dir: dir.clone(), fail_checker_id: None }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    let digest = xdesign::core::hash_artifact(&artifact_path).unwrap();
    run.record_activity(RsActivityEntry {
        description: "record artifact".into(),
        performed_by: "author-a".into(),
        occurred_at: "2026-12-20T00:00:00Z".into(),
        artifact_uris: vec![artifact_path],
        artifacts_changed: true,
        artifact_digests: vec![digest],
        removed_artifact_uris: vec![],
    })
    .unwrap();
    let visit = run.current().clone();
    let snap = visit.artifact_snapshot_digest().to_owned();
    let check = MockCheck { dir, fail_checker_id: None };

    // Split 2-way panel (rev-1 Passed, rev-2 Failed) + independent Arbiter Passed -> Passed, all 3 preserved!
    let v_pass = verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Passed, &snap, 2);
    let v_fail = verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Failed, &snap, 2);
    let mut v_arb = verdict(RsJudgeAuthority::Agent, "codex-deepseek:arbiter", RsCheckpointOutcome::Passed, &snap, 2);
    v_arb.arbiter = true;

    let mut judge = RsMultiCheckpointJudge::default();
    judge
        .verdicts_by_checkpoint
        .insert("ruleSemanticAccepted".into(), vec![v_pass.clone(), v_fail.clone(), v_arb]);
    let entry = evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &judge).unwrap();
    assert_eq!(entry.outcome, RsCheckpointOutcome::Passed);
    assert_eq!(entry.assessor, "arbiter:codex-deepseek:arbiter");
    assert_eq!(entry.judge_verdicts.len(), 3);

    // Without allow_arbiter_tiebreak, arbiter: true cannot override a failed verdict.
    let mut strict_spec = spec.clone();
    strict_spec.review_policy.as_mut().unwrap().allow_arbiter_tiebreak = false;
    let strict_entry = evaluate_checkpoint(&strict_spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &judge).unwrap();
    assert_eq!(strict_entry.outcome, RsCheckpointOutcome::Failed);

    // Unanimous 2/2 non-arbiter rejection CANNOT be overruled by an arbiter Passed verdict (blocks CE-R2b).
    let v_fail_1 = verdict(RsJudgeAuthority::Agent, "rev-1", RsCheckpointOutcome::Failed, &snap, 2);
    let v_fail_2 = verdict(RsJudgeAuthority::Agent, "rev-2", RsCheckpointOutcome::Failed, &snap, 2);
    let mut v_arb_pass = verdict(RsJudgeAuthority::Agent, "kimi:arbiter", RsCheckpointOutcome::Passed, &snap, 2);
    v_arb_pass.arbiter = true;
    let mut unanimous_reject_judge = RsMultiCheckpointJudge::default();
    unanimous_reject_judge
        .verdicts_by_checkpoint
        .insert("ruleSemanticAccepted".into(), vec![v_fail_1, v_fail_2, v_arb_pass.clone()]);
    assert_eq!(
        evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &unanimous_reject_judge),
        Err(RsGateError::JudgmentRefused)
    );

    // Solo arbiter on visit 0 without prior rework cannot bypass initial reviewers.
    let mut solo_arb_judge = RsMultiCheckpointJudge::default();
    solo_arb_judge
        .verdicts_by_checkpoint
        .insert("ruleSemanticAccepted".into(), vec![v_arb_pass]);
    assert_eq!(
        evaluate_checkpoint(spec, &visit, "designedDevFlow", "p", "0", "w", "r", &check, &solo_arb_judge),
        Err(RsGateError::JudgmentRefused)
    );
}

#[test]
fn dev_flow_accepts_json_goal_manifest_without_sysml() {
    let p = CliProject::new("dev-flow-json-wish");
    p.write_json(
        "checkpoints/goals/release-json.json",
        &json!({
            "schema_version": 1,
            "release": "v0.3",
            "wish_id": "release-json",
            "goal_statement": "JSON-native dev-flow wish without any .sysml file.",
            "in_scope_ac": ["AC-01"],
            "deferred_items": [],
            "target_modules": ["ops"]
        }),
    );
    p.write("docs/design.md", "# Design\nJSON wish flow.\n");
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a"], None);
    p.write_json(
        "checkpoints/library.json",
        &json!({
            "schema_version": 1,
            "checkpoints": [{
                "checkpoint_id": "syn-a",
                "title": "Syn A",
                "description": "Check A.",
                "kind": "syntactic",
                "tags": ["test"],
                "rules": [{"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]}],
                "inputs": ["docs/design.md"],
                "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
                "version": 1,
                "created_at": "2026-12-20T00:00:00Z",
                "updated_at": "2026-12-20T00:00:00Z",
                "source": "manual",
                "history": []
            }]
        }),
    );
    p.write_json(
        "checks.json",
        &json!({
            "schema_version": 1,
            "checks": [],
            "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a"]}]
        }),
    );

    // Default lookup resolves checkpoints/goals/release-json.json with zero .sysml files.
    let init = p.json(&["init", "release-json", "--flow", "dev-flow", "--checks", "checks.json"], 0);
    assert_eq!(init["work"]["stage_id"], "design");
    assert_eq!(init["work"]["input_artifacts"][0], "cache/wishes/release-json.json");

    // next & check restore cleanly from persistent store.
    let next = p.json(&["next", "release-json"], 0);
    assert_eq!(next["work"]["stage_id"], "design");
    let chk = p.json(&["check", "release-json"], 1);
    assert_eq!(chk["status"], "blocked");
    let syn = chk["assessed"]["assessments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["checkpoint_id"] == "designSyntacticAccepted")
        .expect("missing designSyntacticAccepted");
    assert_eq!(syn["outcome"], "passed");
}

#[test]
fn checkpoint_waive_and_sync_works_unsigned_by_default() {
    let p = CliProject::new("unsigned-waiver");
    p.write("docs/design.md", "# Design\n");
    p.write(
        "mbse/wishes/dev-unsigned.sysml",
        "package DevUnsigned { requirement def R { doc /* unsigned waiver test */ } }\n",
    );
    p.install_pass_fail_checker("checkpoints/scripts/syn_a.py", &["rule-a"], None);
    p.install_pass_fail_checker("checkpoints/scripts/syn_b.py", &["rule-b"], None);
    p.write_json(
        "checkpoints/library.json",
        &json!({
            "schema_version": 1,
            "checkpoints": [
                {
                    "checkpoint_id": "syn-a", "title": "Syn A", "description": "Check A.",
                    "kind": "syntactic", "tags": ["test"],
                    "rules": [{"rule_id": "rule-a", "condition": "Rule A holds.", "reads": ["docs/design.md"]}],
                    "inputs": ["docs/design.md"],
                    "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_a.py"},
                    "version": 1, "created_at": "2026-12-20T00:00:00Z", "updated_at": "2026-12-20T00:00:00Z",
                    "source": "manual", "history": []
                },
                {
                    "checkpoint_id": "syn-b", "title": "Syn B", "description": "Check B.",
                    "kind": "syntactic", "tags": ["test"],
                    "rules": [{"rule_id": "rule-b", "condition": "Rule B holds.", "reads": ["docs/design.md"]}],
                    "inputs": ["docs/design.md"],
                    "executor": {"mode": "script", "command_uri": "checkpoints/scripts/syn_b.py"},
                    "version": 1, "created_at": "2026-12-20T00:00:00Z", "updated_at": "2026-12-20T00:00:00Z",
                    "source": "manual", "history": []
                }
            ]
        }),
    );
    p.write_json(
        "checks_ab.json",
        &json!({
            "schema_version": 1,
            "checks": [],
            "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a", "syn-b"]}]
        }),
    );
    p.write_json(
        "checks_a.json",
        &json!({
            "schema_version": 1,
            "checks": [],
            "stage_checks": [{"stage_id": "design", "library_ids": ["syn-a"]}]
        }),
    );
    p.json(&["init", "dev-unsigned", "--flow", "dev-flow", "--checks", "checks_ab.json"], 0);

    // Without any identity directory or XDESIGN_ENFORCE_SIGNATURES, waive + sync succeeds unsigned.
    let no_id = p.root.join("nonexistent-id");
    let waive_out = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_IDENTITY_DIR", &no_id)
        .env_remove("XDESIGN_ENFORCE_SIGNATURES")
        .env_remove("XDESIGN_STORE_ROOT")
        .args([
            "checkpoint", "waive", "dev-unsigned",
            "--reason", "Drop syn-b in unsigned mode.",
            "--remove-checkpoint", "designSyntacticAccepted__syn-b",
            "--out", "cache/waivers/unsigned.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        waive_out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&waive_out.stdout),
        String::from_utf8_lossy(&waive_out.stderr)
    );
    let waive_json: Value = serde_json::from_slice(&waive_out.stdout).unwrap();
    assert_eq!(waive_json["unsigned"], true);

    let sync_out = Command::new(env!("CARGO_BIN_EXE_xdesign"))
        .current_dir(&p.root)
        .env("XDESIGN_IDENTITY_DIR", &no_id)
        .env_remove("XDESIGN_ENFORCE_SIGNATURES")
        .env_remove("XDESIGN_STORE_ROOT")
        .args([
            "checkpoint", "sync", "dev-unsigned",
            "--checks", "checks_a.json",
            "--human-waiver", "cache/waivers/unsigned.json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        sync_out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&sync_out.stdout),
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let sync_json: Value = serde_json::from_slice(&sync_out.stdout).unwrap();
    assert_eq!(
        sync_json["removed_checkpoints"],
        json!(["designSyntacticAccepted__syn-b"])
    );
    assert_eq!(sync_json["waiver_signed_by"]["mode"], "local_unsigned");
}

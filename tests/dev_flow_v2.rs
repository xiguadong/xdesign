use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use uuid::Uuid;
use xdesign::core::*;
use xdesign::dev_flow::*;

struct CliProject {
    root: PathBuf,
    store_root: String,
}

impl CliProject {
    fn new(label: &str) -> Self {
        let root = std::env::current_dir()
            .unwrap()
            .join(format!("cache/implementation/dev-flow-v2-tests/{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store_root = root.join("store").to_string_lossy().into_owned();
        Self { root, store_root }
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
            .expect("spawn xdesign binary")
    }

    fn call_store(&self, args: &[&str]) -> Output {
        let mut full: Vec<&str> = args.to_vec();
        full.push("--store-root");
        full.push(&self.store_root);
        self.call(&full)
    }

    fn install_pass_syntactic_checker(&self, rel: &str) {
        let script = r#"#!/usr/bin/env python3
import argparse, hashlib, json
from pathlib import Path

def sha256_bytes(b: bytes) -> str:
    return hashlib.sha256(b).hexdigest()

p = argparse.ArgumentParser()
p.add_argument("--list-inputs", action="store_true")
p.add_argument("--wish-model")
p.add_argument("--record")
p.add_argument("--checker-id")
p.add_argument("--plan-id")
p.add_argument("--plan-uri")
p.add_argument("--plan-sha256")
p.add_argument("--stage")
p.add_argument("--artifact-revision", type=int)
p.add_argument("--snapshot-digest")
p.add_argument("--report")
args = p.parse_args()
if args.list_inputs:
    print("[]")
    raise SystemExit(0)

root = Path.cwd().resolve()
rec_bytes = (root / args.record).read_bytes()
rec = json.loads(rec_bytes.decode("utf-8"))
visit = rec["visits"][rec["current_visit"]]
fail_flag = root / "FAIL_SYNTACTIC"
holds = not fail_flag.exists()

input_sha = {
    args.wish_model: sha256_bytes((root / args.wish_model).read_bytes()),
    args.record: sha256_bytes(rec_bytes),
    args.plan_uri: sha256_bytes((root / args.plan_uri).read_bytes()),
}
uris = []
for item in visit.get("artifact_digests", []):
    uri = item["uri"]
    input_sha[uri] = item["sha256"]
    uris.append(uri)

report = {
    "checker_id": args.checker_id,
    "stage": args.stage,
    "artifact_revision": args.artifact_revision,
    "snapshot_digest": args.snapshot_digest,
    "report_uri": args.report,
    "overall_verdict": "passed" if holds else "failed",
    "rules": [
        {
            "rule_id": "visit-exists",
            "verdict": "passed" if holds else "failed",
            "inputs": [args.record],
            "observed": {"stage": args.stage},
            "failures": [] if holds else ["forced syntactic failure"],
        },
        {
            "rule_id": "artifacts-of-current-visit-exist",
            "verdict": "passed" if (holds and bool(uris)) else "failed",
            "inputs": [args.record] + uris,
            "observed": {"uris": uris},
            "failures": [] if (holds and bool(uris)) else ["missing artifacts or forced failure"],
        },
    ],
    "input_sha256": dict(sorted(input_sha.items())),
}
out = (root / args.report).resolve()
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
raise SystemExit(0)
"#;
        self.write(rel, script);
    }

    fn install_stage_action(&self, rel: &str, out_file_rel: &str, content: &str) {
        let script = format!(
            r#"#!/usr/bin/env python3
import argparse, json
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument("--request", required=True)
p.add_argument("--output", required=True)
args = p.parse_args()
req = json.loads(Path(args.request).read_text(encoding="utf-8"))
target = Path({out_file_rel:?})
if not req.get("dry_run"):
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text({content:?}, encoding="utf-8")
resp = {{
    "status": "ok",
    "summary": f"action {{req['action_id']}} completed for {{req['stage_id']}}",
    "produced_artifacts": [{out_file_rel:?}] if not req.get("dry_run") else [],
    "details": {{"stage_id": req["stage_id"], "prompts_count": len(req.get("prompts", [])), "dry_run": req.get("dry_run", False)}}
}}
Path(args.output).write_text(json.dumps(resp, indent=2) + "\n", encoding="utf-8")
"#
        );
        self.write(rel, &script);
    }

    fn install_semantic_executor(
        &self,
        rel: &str,
        judges: &[&str],
        payload_schema: Option<&str>,
        mode: &str,
    ) {
        let judges_json = serde_json::to_string(judges).unwrap();
        let schema_py = match payload_schema {
            Some(s) => format!("{s:?}"),
            None => "None".to_string(),
        };
        let script = format!(
            r#"#!/usr/bin/env python3
import argparse, json
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument("--request", required=True)
p.add_argument("--output", required=True)
args = p.parse_args()
req = json.loads(Path(args.request).read_text(encoding="utf-8"))
snap = req["artifact_snapshot_digest"]
criteria = req.get("criteria", [])
judges = {judges_json}
schema_name = {schema_py}
mode = {mode:?}

marker = Path("SEMANTIC_INVOKED")
marker.write_text(req["checkpoint_id"] + "\n", encoding="utf-8")

if mode == "exit1_block":
    resp = {{"summary": "pre-submit gate blocked missing falsify evidence", "verdicts": []}}
    Path(args.output).write_text(json.dumps(resp), encoding="utf-8")
    raise SystemExit(1)

if mode == "forge_human":
    verdicts = [{{
        "authority": "human",
        "identity": "forged-human",
        "outcome": "passed",
        "rationale": "attempted privilege escalation",
        "artifact_snapshot_digest": snap,
        "criterion_verdicts": [{{"criterion_index": i, "outcome": "passed", "rationale": "ok"}} for i in range(len(criteria))]
    }}]
    Path(args.output).write_text(json.dumps({{"verdicts": verdicts}}), encoding="utf-8")
    raise SystemExit(0)

if mode == "return_arch":
    verdicts = [{{
        "authority": "agent",
        "identity": judges[0],
        "outcome": "failed",
        "rationale": "L1 architecture boundary needs revision",
        "artifact_snapshot_digest": snap,
        "suggested_return_stage": "arch_design",
        "criterion_verdicts": [{{"criterion_index": i, "outcome": "failed", "rationale": "boundary gap"}} for i in range(len(criteria))]
    }}]
    Path(args.output).write_text(json.dumps({{"verdicts": verdicts}}), encoding="utf-8")
    raise SystemExit(0)

verdicts = []
for idx, j in enumerate(judges):
    v = {{
        "authority": "agent",
        "identity": j,
        "outcome": "passed",
        "rationale": f"{{j}} verified {{req['checkpoint_id']}}",
        "artifact_snapshot_digest": snap,
        "criterion_verdicts": [{{"criterion_index": i, "outcome": "passed", "rationale": f"ok-{{i}}"}} for i in range(len(criteria))],
    }}
    if schema_name:
        v["payload_schema"] = schema_name
        v["payload"] = {{
            "direction": "confirm" if idx == 0 else "falsify",
            "checkpoint_id": req["checkpoint_id"],
            "prompts_seen": len(req.get("prompts", [])),
            "upstream_stages": sorted(req.get("upstream_snapshots", {{}}).keys()),
        }}
    verdicts.append(v)

Path(args.output).write_text(json.dumps({{"verdicts": verdicts}}, indent=2), encoding="utf-8")
raise SystemExit(0)
"#
        );
        self.write(rel, &script);
    }
}

fn parse_stdout(out: &Output) -> Value {
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&text).unwrap_or_else(|e| {
        panic!(
            "invalid JSON stdout ({e}):\nstdout={text}\nstderr={}",
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

#[test]
fn verdict_payload_schema_validation_enforces_required_schema_and_size_cap() {
    let dir = format!("cache/implementation/dev-flow-v2-tests/payload-schema-{}", Uuid::new_v4());
    fs::create_dir_all(&dir).unwrap();
    let mut plan = designed_dev_flow_v2_plan();
    let detail_sem = plan
        .checkpoints
        .iter_mut()
        .find(|c| c.checkpoint_id == "detailSemanticAccepted")
        .unwrap();
    detail_sem.review_policy = Some(RsReviewPolicy {
        min_judges: 1,
        required_approvals: 1,
        require_distinct_judges: true,
        require_independent_judge: true,
        require_per_criterion_verdicts: true,
        enforce_goal_scope: true,
        allow_lane_scaling: false,
        allow_arbiter_tiebreak: false,
        require_payload_schema: Some("hole.fpp_design_review.v1".into()),
    });
    plan.freeze(format!("{dir}/plan.json")).unwrap();
    assert_eq!(validate_dev_flow_v2_plan(&plan), Ok(()));

    let spec = plan
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == "detailSemanticAccepted")
        .unwrap();
    let art = format!("{dir}/spec.fpp");
    fs::write(&art, "module Demo {}\n").unwrap();
    let wish = format!("{dir}/wish.json");
    fs::write(&wish, "{\"wish_id\":\"payload-test\"}\n").unwrap();
    let mut run = create_dev_flow_run(
        plan.clone(),
        wish,
        format!("{dir}/run.json"),
        Box::new(xdesign::simple_flow::RsProcessCheck {
            report_directory: format!("{dir}/reports"),
        }),
        Box::new(RsMultiCheckpointJudge::default()),
    )
    .unwrap();
    let dig = hash_artifact(&art).unwrap();
    run.record_activity(RsActivityEntry {
        description: "record artifact".into(),
        performed_by: "author-1".into(),
        occurred_at: "2026-12-23T00:00:00Z".into(),
        artifact_uris: vec![art],
        artifacts_changed: true,
        artifact_digests: vec![dig],
        removed_artifact_uris: vec![],
    })
    .unwrap();
    let visit = run.current().clone();
    let snap = visit.artifact_snapshot_digest().to_owned();
    let dummy_check = xdesign::simple_flow::RsProcessCheck {
        report_directory: format!("{dir}/reports"),
    };

    let make_verdict = |schema: Option<&str>, payload: Option<Value>| RsJudgeVerdict {
        authority: RsJudgeAuthority::Agent,
        identity: "reviewer-1".into(),
        outcome: RsCheckpointOutcome::Passed,
        rationale: "checked".into(),
        artifact_snapshot_digest: snap.clone(),
        criterion_verdicts: (0..spec.criteria.len())
            .map(|i| RsCriterionVerdict {
                criterion_index: i as u32,
                outcome: RsCheckpointOutcome::Passed,
                rationale: "ok".into(),
                evidence_refs: vec![],
            })
            .collect(),
        out_of_scope_notes: vec![],
        crystallize_candidates: vec![],
        dispatch_ref: None,
        route_lane: None,
        suggested_return_stage: None,
        arbiter: false,
        payload_schema: schema.map(str::to_owned),
        payload,
    };

    // Missing payload_schema is refused.
    let mut j1 = RsMultiCheckpointJudge::default();
    j1.verdicts_by_checkpoint
        .insert("detailSemanticAccepted".into(), vec![make_verdict(None, None)]);
    assert_eq!(
        evaluate_checkpoint(spec, &visit, DEV_FLOW_V2_PLAN_ID, "p", "0", "w", "r", &dummy_check, &j1),
        Err(RsGateError::JudgmentRefused)
    );

    // Wrong payload_schema is refused.
    let mut j2 = RsMultiCheckpointJudge::default();
    j2.verdicts_by_checkpoint.insert(
        "detailSemanticAccepted".into(),
        vec![make_verdict(Some("wrong.schema.v1"), Some(json!({"ok": true})))],
    );
    assert_eq!(
        evaluate_checkpoint(spec, &visit, DEV_FLOW_V2_PLAN_ID, "p", "0", "w", "r", &dummy_check, &j2),
        Err(RsGateError::JudgmentRefused)
    );

    // Oversized payload (> 64 KiB) is refused.
    let huge = "x".repeat(MAX_VERDICT_PAYLOAD_BYTES + 128);
    let mut j3 = RsMultiCheckpointJudge::default();
    j3.verdicts_by_checkpoint.insert(
        "detailSemanticAccepted".into(),
        vec![make_verdict(
            Some("hole.fpp_design_review.v1"),
            Some(json!({"blob": huge})),
        )],
    );
    assert_eq!(
        evaluate_checkpoint(spec, &visit, DEV_FLOW_V2_PLAN_ID, "p", "0", "w", "r", &dummy_check, &j3),
        Err(RsGateError::JudgmentRefused)
    );

    // Matching schema + object payload passes cleanly.
    let mut j4 = RsMultiCheckpointJudge::default();
    j4.verdicts_by_checkpoint.insert(
        "detailSemanticAccepted".into(),
        vec![make_verdict(
            Some("hole.fpp_design_review.v1"),
            Some(json!({"direction": "confirm", "symbols": ["OpPort"]})),
        )],
    );
    let passed = evaluate_checkpoint(
        spec,
        &visit,
        DEV_FLOW_V2_PLAN_ID,
        "p",
        "0",
        "w",
        "r",
        &dummy_check,
        &j4,
    )
    .unwrap();
    assert_eq!(passed.outcome, RsCheckpointOutcome::Passed);
    assert_eq!(
        passed.judge_verdicts[0].payload_schema.as_deref(),
        Some("hole.fpp_design_review.v1")
    );
}

#[test]
fn dev_flow_v2_full_6_stage_e2e_act_semantic_executor_verify_inspect_signoff() {
    let p = CliProject::new("e2e-6-stage");
    let wish_id = format!("v2e2e{}", &Uuid::new_v4().simple().to_string()[..8]);
    p.write_json("wishes/wish.json", &json!({"wish_id": wish_id, "goal": "synthetic v2 test"}));

    p.install_pass_syntactic_checker("scripts/syn_checker.py");
    p.install_stage_action("scripts/act_req.py", "artifacts/req.json", "{\"req\":\"REQ-1\"}\n");
    p.install_stage_action("scripts/act_trace.py", "artifacts/arch.sysml", "package Arch {}\n");
    p.install_stage_action("scripts/act_gen.py", "artifacts/detail.fpp", "module Detail {}\n");
    p.install_stage_action("scripts/act_emit.py", "artifacts/impl.cpp", "int main() { return 0; }\n");

    p.install_semantic_executor("scripts/sem_2.py", &["reviewer-a", "reviewer-b"], None, "pass");
    p.install_semantic_executor(
        "scripts/sem_2_fpp.py",
        &["confirm-codex", "falsify-gemini"],
        Some("hole.fpp_design_review.v1"),
        "pass",
    );
    p.install_semantic_executor(
        "scripts/sem_3.py",
        &["panel-codex", "panel-gemini", "panel-kimi"],
        None,
        "pass",
    );
    p.write("prompts/detail_prompt.md", "# Detail review prompt\nConfirm and Falsify.\n");

    p.write_json(
        "checks.json",
        &json!({
            "schema_version": 1,
            "checks": [
                {"checkpoint_id": "reqSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "archSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "detailSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "implSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "ruleSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "goalEvidenceAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "reqSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_2.py"},
                {"checkpoint_id": "archSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_2.py"},
                {"checkpoint_id": "detailSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_2_fpp.py"},
                {"checkpoint_id": "ruleSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_2.py"},
                {"checkpoint_id": "goalPanelAccepted", "mode": "command", "command_uri": "scripts/sem_3.py"}
            ],
            "actions": [
                {"action_id": "req", "stages": ["requirements"], "description": "Check EARS and terms", "command_uri": "scripts/act_req.py", "mutates_artifacts": true, "auto_record_artifacts": true},
                {"action_id": "trace", "stages": ["arch_design"], "description": "Trace L1 architecture", "command_uri": "scripts/act_trace.py", "mutates_artifacts": true, "auto_record_artifacts": true},
                {"action_id": "gen-design", "stages": ["detail_design"], "description": "Generate L2 design", "command_uri": "scripts/act_gen.py", "mutates_artifacts": true, "auto_record_artifacts": true},
                {"action_id": "emit", "stages": ["implement", "rule_check", "goal_review"], "description": "Emit and build", "command_uri": "scripts/act_emit.py", "mutates_artifacts": true, "auto_record_artifacts": true}
            ],
            "prompts": [
                {"stage_id": "detail_design", "role": "bidirectional_review", "uri": "prompts/detail_prompt.md"}
            ]
        }),
    );

    // 1. init dev-flow-v2
    let out = p.call_store(&[
        "init", &wish_id, "--flow", "dev-flow-v2", "--wish", "wishes/wish.json", "--checks", "checks.json",
    ]);
    assert!(out.status.success(), "init failed: {}", String::from_utf8_lossy(&out.stderr));
    let init_json = parse_stdout(&out);
    assert_eq!(init_json["work"]["stage_id"], "requirements");
    assert_eq!(init_json["work"]["available_actions"][0]["action_id"], "req");

    // Wrong-stage action must be rejected.
    let bad_act = p.call_store(&["act", &wish_id, "gen-design"]);
    assert_eq!(bad_act.status.code(), Some(2));

    // Dry-run action must NOT mutate artifacts or store.
    let dry_act = p.call_store(&["act", &wish_id, "req", "--dry-run"]);
    assert!(
        dry_act.status.success(),
        "dry_act failed (rc={:?}):\nstdout={}\nstderr={}",
        dry_act.status.code(),
        String::from_utf8_lossy(&dry_act.stdout),
        String::from_utf8_lossy(&dry_act.stderr)
    );
    let dry_json = parse_stdout(&dry_act);
    assert_eq!(dry_json["recorded_to_store"], false);
    assert!(!p.root.join("artifacts/req.json").exists());

    // Stage 1: requirements -> act req -> check -> advances to arch_design
    let out = p.call_store(&["act", &wish_id, "req"]);
    assert!(out.status.success(), "act req failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(parse_stdout(&out)["recorded_to_store"], true);
    let out = p.call_store(&["check", &wish_id]);
    assert!(out.status.success(), "check req failed: {}", String::from_utf8_lossy(&out.stderr));
    let c1 = parse_stdout(&out);
    assert_eq!(c1["advance"], "enter_next_stage");
    assert_eq!(c1["work"]["stage_id"], "arch_design");

    // Stage 2: arch_design -> act trace -> check -> advances to detail_design
    assert!(p.call_store(&["act", &wish_id, "trace"]).status.success());
    let out = p.call_store(&["check", &wish_id]);
    assert!(out.status.success(), "check arch failed: {}", String::from_utf8_lossy(&out.stderr));
    let c2 = parse_stdout(&out);
    assert_eq!(c2["work"]["stage_id"], "detail_design");
    assert_eq!(c2["work"]["frozen_prompts"].as_array().unwrap().len(), 1);

    // Stage 3: detail_design -> act gen-design -> check --syntactic-only first -> stays blocked
    assert!(p.call_store(&["act", &wish_id, "gen-design"]).status.success());
    let syn_only = p.call_store(&["check", &wish_id, "--syntactic-only"]);
    assert_eq!(syn_only.status.code(), Some(1));
    let ver_mid = p.call_store(&["verify", &wish_id]);
    assert_eq!(ver_mid.status.code(), Some(1));
    assert_eq!(parse_stdout(&ver_mid)["verdict"], "NOT_EVALUATED");

    // Full check on detail_design invokes semantic executor and persists native verdict.payload!
    let out = p.call_store(&["check", &wish_id]);
    assert!(out.status.success(), "check detail failed: {}", String::from_utf8_lossy(&out.stderr));
    let c3 = parse_stdout(&out);
    assert_eq!(c3["work"]["stage_id"], "implement");
    let detail_sem = c3["assessed"]["assessments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["checkpoint_id"] == "detailSemanticAccepted")
        .unwrap();
    assert_eq!(detail_sem["judge_verdicts"][0]["payload_schema"], "hole.fpp_design_review.v1");
    assert_eq!(detail_sem["judge_verdicts"][0]["payload"]["direction"], "confirm");
    assert_eq!(detail_sem["judge_verdicts"][1]["payload"]["direction"], "falsify");
    assert_eq!(detail_sem["judge_verdicts"][0]["payload"]["prompts_seen"], 1);
    assert_eq!(
        detail_sem["judge_verdicts"][0]["payload"]["upstream_stages"],
        json!(["arch_design", "requirements"])
    );

    // Stage 4: implement -> act emit -> check -> advances to rule_check
    assert!(p.call_store(&["act", &wish_id, "emit"]).status.success());
    let out = p.call_store(&["check", &wish_id]);
    assert!(out.status.success(), "check impl failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(parse_stdout(&out)["work"]["stage_id"], "rule_check");

    // Stage 5: rule_check -> act emit -> check -> advances to goal_review
    assert!(p.call_store(&["act", &wish_id, "emit"]).status.success());
    let out = p.call_store(&["check", &wish_id]);
    assert!(out.status.success(), "check rule failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(parse_stdout(&out)["work"]["stage_id"], "goal_review");

    // Stage 6: goal_review -> act emit -> check runs evidence + 3/3 goal panel, stops for human!
    assert!(p.call_store(&["act", &wish_id, "emit"]).status.success());
    let out = p.call_store(&["check", &wish_id]);
    assert_eq!(out.status.code(), Some(1), "must remain blocked awaiting humanReleaseAccepted");

    // verify reports AWAITING_HUMAN_SIGNOFF (exit 0)
    let ver = p.call_store(&["verify", &wish_id]);
    assert!(ver.status.success(), "verify failed: {}", String::from_utf8_lossy(&ver.stderr));
    let ver_json = parse_stdout(&ver);
    assert_eq!(ver_json["verdict"], "AWAITING_HUMAN_SIGNOFF");
    assert_eq!(ver_json["pending_human_checkpoints"], json!(["humanReleaseAccepted"]));

    // inspect --json works cleanly as standalone observer export
    let insp = p.call_store(&["inspect", &wish_id, "--json"]);
    assert!(insp.status.success(), "inspect --json failed: {}", String::from_utf8_lossy(&insp.stderr));
    assert_eq!(parse_stdout(&insp)["verify"]["verdict"], "AWAITING_HUMAN_SIGNOFF");

    // Human --reject with --return-stage implement rolls back cleanly and MUST NOT stay AWAITING_HUMAN_SIGNOFF!
    let rej = p.call_store(&[
        "signoff", &wish_id, "--reject", "--return-stage", "implement",
        "--rationale", "need tighter latency margin",
        "--identity", "human-owner",
    ]);
    assert!(rej.status.success(), "signoff reject failed: {}", String::from_utf8_lossy(&rej.stderr));
    let rej_json = parse_stdout(&rej);
    assert_eq!(rej_json["advance"], "return_to_stage");
    assert_eq!(rej_json["work"]["stage_id"], "implement");
    let ver_after_rej = p.call_store(&["verify", &wish_id]);
    assert_eq!(ver_after_rej.status.code(), Some(1));
    assert_ne!(parse_stdout(&ver_after_rej)["verdict"], "AWAITING_HUMAN_SIGNOFF");

    // Re-walk implement -> rule_check -> goal_review and finally --accept!
    assert!(p.call_store(&["act", &wish_id, "emit"]).status.success());
    assert!(p.call_store(&["check", &wish_id]).status.success());
    assert!(p.call_store(&["act", &wish_id, "emit"]).status.success());
    assert!(p.call_store(&["check", &wish_id]).status.success());
    assert!(p.call_store(&["act", &wish_id, "emit"]).status.success());
    assert_eq!(p.call_store(&["check", &wish_id]).status.code(), Some(1));

    let sign = p.call_store(&[
        "signoff", &wish_id, "--accept", "--rationale", "v2 slice verified",
        "--identity", "human-owner",
    ]);
    assert!(sign.status.success(), "signoff failed: {}", String::from_utf8_lossy(&sign.stderr));
    let sign_json = parse_stdout(&sign);
    assert_eq!(sign_json["completed"], true);
    assert_eq!(sign_json["signoff_decision"], "accept");

    // verify now reports COMPLETED_SIGNED
    let ver_done = p.call_store(&["verify", &wish_id]);
    assert!(ver_done.status.success());
    assert_eq!(parse_stdout(&ver_done)["verdict"], "COMPLETED_SIGNED");
}

#[test]
fn semantic_executor_security_and_human_target_blocked_and_upstream_drift() {
    let p = CliProject::new("neg-security");
    let wish_id = format!("v2neg{}", &Uuid::new_v4().simple().to_string()[..8]);
    p.write_json("wishes/wish.json", &json!({"wish_id": wish_id}));

    p.install_pass_syntactic_checker("scripts/syn_checker.py");
    p.install_stage_action("scripts/act_req.py", "artifacts/req.json", "{\"req\":\"REQ-1\"}\n");
    p.install_stage_action("scripts/act_trace.py", "artifacts/arch.sysml", "package Arch {}\n");
    p.install_stage_action("scripts/act_gen.py", "artifacts/detail.fpp", "module Detail {}\n");

    p.install_semantic_executor("scripts/sem_ok.py", &["rev-1", "rev-2"], None, "pass");
    p.install_semantic_executor("scripts/sem_return_arch.py", &["rev-1"], None, "return_arch");

    // 1. Human-only checkpoint must refuse semantic_executor binding at init!
    p.write_json(
        "bad_checks.json",
        &json!({
            "schema_version": 1,
            "checks": [
                {"checkpoint_id": "humanReleaseAccepted", "mode": "command", "command_uri": "scripts/sem_ok.py"}
            ]
        }),
    );
    let bad_init = p.call_store(&[
        "init", &wish_id, "--flow", "dev-flow-v2", "--wish", "wishes/wish.json", "--checks", "bad_checks.json",
    ]);
    assert_eq!(bad_init.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_init.stderr).contains("human-only"));

    // 2. Init with return_arch on detailSemanticAccepted
    p.write_json(
        "checks.json",
        &json!({
            "schema_version": 1,
            "checks": [
                {"checkpoint_id": "reqSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "archSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "detailSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "reqSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_ok.py"},
                {"checkpoint_id": "archSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_ok.py"},
                {"checkpoint_id": "detailSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_return_arch.py"}
            ],
            "actions": [
                {"action_id": "req", "stages": ["requirements"], "description": "req", "command_uri": "scripts/act_req.py", "auto_record_artifacts": true},
                {"action_id": "trace", "stages": ["arch_design"], "description": "trace", "command_uri": "scripts/act_trace.py", "auto_record_artifacts": true},
                {"action_id": "gen-design", "stages": ["detail_design"], "description": "gen", "command_uri": "scripts/act_gen.py", "auto_record_artifacts": true}
            ]
        }),
    );
    let ok_init = p.call_store(&[
        "init", &wish_id, "--flow", "dev-flow-v2", "--wish", "wishes/wish.json", "--checks", "checks.json",
    ]);
    assert!(ok_init.status.success(), "init failed: {}", String::from_utf8_lossy(&ok_init.stderr));

    // Advance requirements -> arch_design -> detail_design
    assert!(p.call_store(&["act", &wish_id, "req"]).status.success());
    assert!(p.call_store(&["check", &wish_id]).status.success());
    assert!(p.call_store(&["act", &wish_id, "trace"]).status.success());
    assert!(p.call_store(&["check", &wish_id]).status.success());

    // Tamper frozen requirements artifact during detail_design -> upstream 3-layer drift blocks verify!
    let req_path = p.root.join("artifacts/req.json");
    let orig_req = fs::read_to_string(&req_path).unwrap();
    fs::write(&req_path, "{\"req\":\"TAMPERED\"}\n").unwrap();
    let drift_ver = p.call_store(&["verify", &wish_id]);
    assert_eq!(drift_ver.status.code(), Some(1));
    let drift_json = parse_stdout(&drift_ver);
    assert_eq!(drift_json["verdict"], "BLOCKED");
    assert!(!drift_json["upstream_drift"].as_array().unwrap().is_empty());
    fs::write(&req_path, orig_req).unwrap();

    // detail_design semantic executor fails with suggested_return_stage="arch_design" -> rolls back to arch_design!
    assert!(p.call_store(&["act", &wish_id, "gen-design"]).status.success());
    let rb = p.call_store(&["check", &wish_id]);
    assert!(rb.status.success(), "rollback returned non-zero: {}", String::from_utf8_lossy(&rb.stderr));
    let rb_json = parse_stdout(&rb);
    assert_eq!(rb_json["advance"], "return_to_stage");
    assert_eq!(rb_json["work"]["stage_id"], "arch_design");
    assert_eq!(rb_json["work"]["returned_from"]["from_stage_id"], "detail_design");

    // Human target_blocked signoff halts automatic rework loop and verify reports TARGET_BLOCKED!
    let tb = p.call_store(&[
        "signoff", &wish_id, "--target-blocked", "--checkpoint", "archSemanticAccepted",
        "--rationale", "OCM hardware ceiling infeasible", "--identity", "human-owner",
    ]);
    assert_eq!(tb.status.code(), Some(1));
    let tb_json = parse_stdout(&tb);
    assert_eq!(tb_json["advance"], "remain_blocked");
    let tb_ver = p.call_store(&["verify", &wish_id]);
    assert_eq!(tb_ver.status.code(), Some(1));
    assert_eq!(parse_stdout(&tb_ver)["verdict"], "TARGET_BLOCKED");
}

#[test]
fn semantic_executor_skipped_when_syntactic_fails_and_blocks_on_exit1_or_forged_human() {
    let p = CliProject::new("sem-guards");
    let wish_id = format!("v2grd{}", &Uuid::new_v4().simple().to_string()[..8]);
    p.write_json("wishes/wish.json", &json!({"wish_id": wish_id}));

    p.install_pass_syntactic_checker("scripts/syn_checker.py");
    p.install_stage_action("scripts/act_req.py", "artifacts/req.json", "{\"req\":\"REQ-1\"}\n");
    p.install_semantic_executor("scripts/sem_block.py", &["rev-1"], None, "exit1_block");
    p.install_semantic_executor("scripts/sem_forge.py", &["rev-1"], None, "forge_human");

    p.write_json(
        "checks.json",
        &json!({
            "schema_version": 1,
            "checks": [
                {"checkpoint_id": "reqSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "reqSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_block.py"}
            ],
            "actions": [
                {"action_id": "req", "stages": ["requirements"], "description": "req", "command_uri": "scripts/act_req.py", "auto_record_artifacts": true}
            ]
        }),
    );
    assert!(p.call_store(&[
        "init", &wish_id, "--flow", "dev-flow-v2", "--wish", "wishes/wish.json", "--checks", "checks.json",
    ]).status.success());
    assert!(p.call_store(&["act", &wish_id, "req"]).status.success());

    // Force syntactic failure -> semantic executor MUST NOT run!
    let fail_sentinel = p.root.join("FAIL_SYNTACTIC");
    fs::write(&fail_sentinel, "1").unwrap();
    let failed_syn = p.call_store(&["check", &wish_id]);
    let _ = fs::remove_file(&fail_sentinel);
    assert_eq!(failed_syn.status.code(), Some(1));
    assert!(
        !p.root.join("SEMANTIC_INVOKED").exists(),
        "semantic executor must not be invoked when syntactic gate failed"
    );

    // Clear syntactic failure -> semantic executor runs and exits 1 -> explicit BLOCKED!
    let blocked = p.call_store(&["check", &wish_id]);
    assert_eq!(blocked.status.code(), Some(1));
    assert!(p.root.join("SEMANTIC_INVOKED").exists());
    let ver = p.call_store(&["verify", &wish_id]);
    assert_eq!(ver.status.code(), Some(1));
    assert_eq!(parse_stdout(&ver)["verdict"], "BLOCKED");

    // Forged human authority from semantic executor MUST be rejected!
    let wish_forge = format!("v2frg{}", &Uuid::new_v4().simple().to_string()[..8]);
    p.write_json("wishes/wish_forge.json", &json!({"wish_id": wish_forge}));
    p.write_json(
        "checks_forge.json",
        &json!({
            "schema_version": 1,
            "checks": [
                {"checkpoint_id": "reqSyntacticAccepted", "mode": "command", "command_uri": "scripts/syn_checker.py"},
                {"checkpoint_id": "reqSemanticAccepted", "mode": "command", "command_uri": "scripts/sem_forge.py"}
            ],
            "actions": [
                {"action_id": "req", "stages": ["requirements"], "description": "req", "command_uri": "scripts/act_req.py", "auto_record_artifacts": true}
            ]
        }),
    );
    assert!(p.call_store(&[
        "init", &wish_forge, "--flow", "dev-flow-v2", "--wish", "wishes/wish_forge.json", "--checks", "checks_forge.json",
    ]).status.success());
    assert!(p.call_store(&["act", &wish_forge, "req"]).status.success());
    let forged = p.call_store(&["check", &wish_forge]);
    assert_eq!(forged.status.code(), Some(1), "forged human authority must not advance stage");
    let forged_json = parse_stdout(&forged);
    let sem_asm = forged_json["assessed"]["assessments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["checkpoint_id"] == "reqSemanticAccepted")
        .unwrap();
    assert_eq!(sem_asm["outcome"], "failed");
    let rationale_blob = serde_json::to_string(sem_asm).unwrap();
    assert!(
        rationale_blob.contains("forged human authority"),
        "expected forged-human rejection error in assessment, got: {rationale_blob}"
    );
}

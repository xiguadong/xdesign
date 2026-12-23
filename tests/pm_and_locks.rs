use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn make_temp_project(tag: &str) -> PathBuf {
    let dir = std::env::current_dir()
        .unwrap()
        .join("cache/tmp")
        .join(format!("pm_locks_{tag}_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_xd(cwd: &Path, args: &[&str]) -> (i32, Value, String) {
    let bin = env!("CARGO_BIN_EXE_xdesign");
    let output = Command::new(bin)
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run xdesign binary");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let parsed: Value = serde_json::from_str(&stdout).unwrap_or_else(|_| json!({"raw": stdout}));
    (code, parsed, stderr)
}

#[test]
fn pm_unified_store_lifecycle_and_summary() {
    let ws = make_temp_project("pm_lifecycle");
    let store = ws.join("store");
    let store_s = store.to_str().unwrap();

    // 1. Save PM version (rev 1) -> update (rev 2)
    let (c, v1, e) = run_xd(
        &ws,
        &[
            "pm", "version", "save", "v0.4",
            "--title", "Hole v0.4 Core Slice",
            "--status", "active",
            "--goal", "Unify PM + SysML + 6-stage flow",
            "--wish-id", "slice-rope",
            "--req-baseline", "req-v04-r1",
            "--root", store_s,
        ],
    );
    assert_eq!(c, 0, "stderr={e} out={v1}");
    assert_eq!(v1["ok"], true);
    assert_eq!(v1["revision"], 1);
    assert_eq!(v1["kind"], "pm-version");

    let (c, v2, _) = run_xd(
        &ws,
        &[
            "pm", "version", "save", "v0.4",
            "--title", "Hole v0.4 Core Slice (Updated)",
            "--status", "active",
            "--wish-id", "slice-rope",
            "--req-baseline", "req-v04-r1",
            "--root", store_s,
        ],
    );
    assert_eq!(c, 0);
    assert_eq!(v2["revision"], 2);

    // 2. Save SysML requirement baseline bound to version
    let sha = "a".repeat(64);
    let (c, rb, e) = run_xd(
        &ws,
        &[
            "pm", "req-baseline", "save", "req-v04-r1",
            "--version", "v0.4",
            "--model-sha", &sha,
            "--model-uri", "model/reqs.sysml",
            "--wish-id", "slice-rope",
            "--req", "REQ-01",
            "--req", "REQ-02",
            "--root", store_s,
        ],
    );
    assert_eq!(c, 0, "stderr={e} out={rb}");
    assert_eq!(rb["data"]["req_ids"], json!(["REQ-01", "REQ-02"]));

    // 3. Save feature, decision, and explore graduation
    let (c, f1, _) = run_xd(
        &ws,
        &[
            "pm", "feature", "save", "f-rope",
            "--version", "v0.4",
            "--title", "RoPE single-op compile",
            "--priority", "P0",
            "--status", "in_progress",
            "--wish-id", "slice-rope",
            "--req", "REQ-01",
            "--doc", "docs/design/ops/index.md",
            "--root", store_s,
        ],
    );
    assert_eq!(c, 0);
    assert_eq!(f1["data"]["priority"], "P0");

    let (c, d1, _) = run_xd(
        &ws,
        &[
            "pm", "decision", "save", "dec-18",
            "--version", "v0.4",
            "--title", "Unify PM into xdesign",
            "--conclusion", "Drop checkpoints/ and store PM directly in xdesign store",
            "--doc", "docs/guides/xdesign-pm-and-doc-hooks.md",
            "--root", store_s,
        ],
    );
    assert_eq!(c, 0);
    assert_eq!(d1["data"]["status"], "accepted");

    let (c, ex1, _) = run_xd(
        &ws,
        &[
            "pm", "explore", "save", "exp-cli",
            "--version", "v0.4",
            "--source", "docs/explore/cross-xdesign-unified-cli-proposal.md",
            "--title", "Unified CLI proposal",
            "--status", "graduated",
            "--target-doc", "docs/guides/xdesign-pm-and-doc-hooks.md",
            "--root", store_s,
        ],
    );
    assert_eq!(c, 0);
    assert_eq!(ex1["data"]["status"], "graduated");

    // 4. Unified pm summary joins all 5 entity kinds
    let (c, sum, e) = run_xd(&ws, &["pm", "summary", "--version", "v0.4", "--root", store_s]);
    assert_eq!(c, 0, "stderr={e} out={sum}");
    assert_eq!(sum["ok"], true);
    assert_eq!(sum["store_available"], true);
    assert_eq!(sum["versions"].as_array().unwrap().len(), 1);
    assert_eq!(sum["features"].as_array().unwrap().len(), 1);
    assert_eq!(sum["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(sum["explores"].as_array().unwrap().len(), 1);
    assert_eq!(sum["req_baselines"].as_array().unwrap().len(), 1);

    // 5. Soft-delete, include-deleted, revive, and batch-save
    let (c, del, e) = run_xd(
        &ws,
        &["pm", "feature", "delete", "f-rope", "--reason", "moved", "--root", store_s],
    );
    assert_eq!(c, 0, "stderr={e} out={del}");
    assert_eq!(del["deleted"], true);

    let (c, sum_after_del, _) = run_xd(&ws, &["pm", "summary", "--version", "v0.4", "--root", store_s]);
    assert_eq!(c, 0);
    assert_eq!(sum_after_del["features"].as_array().unwrap().len(), 0);

    let (c, sum_inc_del, _) = run_xd(
        &ws,
        &["pm", "summary", "--version", "v0.4", "--include-deleted", "--root", store_s],
    );
    assert_eq!(c, 0);
    assert_eq!(sum_inc_del["features"].as_array().unwrap().len(), 1);
    assert_eq!(sum_inc_del["features"][0]["deleted"], true);

    // Batch-save revives f-rope + adds an open decision without --conclusion
    let batch_file = ws.join("batch.json");
    fs::write(
        &batch_file,
        serde_json::to_string_pretty(&json!([
            {
                "entity": "feature",
                "id": "f-rope",
                "data": {"feature_id": "f-rope", "version_id": "v0.4", "title": "RoPE revived", "status": "in_progress"}
            },
            {
                "entity": "decision",
                "id": "dec-19",
                "data": {"decision_id": "dec-19", "version_id": "v0.4", "title": "Open choice", "status": "open", "conclusion": ""}
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    let (c, bres, e) = run_xd(
        &ws,
        &["pm", "batch-save", "--file", batch_file.to_str().unwrap(), "--root", store_s],
    );
    assert_eq!(c, 0, "stderr={e} out={bres}");
    assert_eq!(bres["saved"], 2);

    let (c, sum_revived, _) = run_xd(&ws, &["pm", "summary", "--version", "v0.4", "--root", store_s]);
    assert_eq!(c, 0);
    assert_eq!(sum_revived["features"].as_array().unwrap().len(), 1);
    assert_eq!(sum_revived["features"][0]["data"]["title"], "RoPE revived");
    assert_eq!(sum_revived["decisions"].as_array().unwrap().len(), 2);

    // 6. Store doctor verifies byte integrity across all PM blobs/revisions
    let (c, doc, _) = run_xd(&ws, &["store", "doctor", "--verify-bytes", "--root", store_s]);
    assert_eq!(c, 0);
    assert_eq!(doc["ok"], true);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn locks_command_tracks_frozen_upstream_layers_on_dev_flow_v2() {
    let ws = make_temp_project("locks_v2");
    let store = ws.join("store");
    let store_s = store.to_str().unwrap();

    fs::create_dir_all(ws.join("model")).unwrap();
    fs::create_dir_all(ws.join("docs/architecture")).unwrap();
    fs::write(ws.join("wish.json"), r#"{"wish_id":"slice-lock","title":"Lock demo"}"#).unwrap();
    fs::write(ws.join("model/reqs.sysml"), "package Reqs {}\n").unwrap();
    fs::write(ws.join("model/arch.sysml"), "package Arch {}\n").unwrap();
    fs::write(ws.join("docs/architecture/slice.md"), "# 架构\n").unwrap();

    let syn_py = ws.join("syn_pass.py");
    fs::write(
        &syn_py,
        r#"import argparse, hashlib, json
from pathlib import Path
def h(b): return hashlib.sha256(b).hexdigest()
p = argparse.ArgumentParser()
p.add_argument("--list-inputs", action="store_true")
for f in ("--wish-model","--record","--checker-id","--plan-id","--plan-uri","--plan-sha256","--stage","--snapshot-digest","--report"):
    p.add_argument(f)
p.add_argument("--artifact-revision", type=int)
a = p.parse_args()
if a.list_inputs:
    print("[]"); raise SystemExit(0)
root = Path.cwd().resolve()
rb = (root / a.record).read_bytes()
rec = json.loads(rb)
v = rec["visits"][rec["current_visit"]]
in_sha = {a.wish_model: h((root / a.wish_model).read_bytes()), a.record: h(rb), a.plan_uri: h((root / a.plan_uri).read_bytes())}
uris = []
for it in v.get("artifact_digests", []):
    in_sha[it["uri"]] = it["sha256"]; uris.append(it["uri"])
rep = {
  "checker_id": a.checker_id, "stage": a.stage, "artifact_revision": a.artifact_revision,
  "snapshot_digest": a.snapshot_digest, "report_uri": a.report, "overall_verdict": "passed",
  "rules": [
    {"rule_id": "visit-exists", "verdict": "passed", "inputs": [a.record], "observed": {"stage": a.stage}, "failures": []},
    {"rule_id": "artifacts-of-current-visit-exist", "verdict": "passed", "inputs": [a.record] + uris, "observed": {"uris": uris}, "failures": []}
  ],
  "input_sha256": dict(sorted(in_sha.items())),
}
out = (root / a.report).resolve(); out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(json.dumps(rep))
"#,
    )
    .unwrap();

    // Minimal checks file with a passing semantic executor for requirements & arch_design
    let exec_py = ws.join("pass_sem.py");
    fs::write(
        &exec_py,
        r#"import json, sys
req_p = sys.argv[sys.argv.index("--request") + 1]
out_p = sys.argv[sys.argv.index("--output") + 1]
req = json.loads(open(req_p).read())
snap = req["artifact_snapshot_digest"]
criteria = req.get("criteria", [])
cvs = [{"criterion_index": i, "outcome": "passed", "rationale": "ok"} for i in range(len(criteria))]
resp = {
  "summary": "ok",
  "verdicts": [
    {"authority": "agent", "identity": "confirm-1", "outcome": "passed", "rationale": "ok", "artifact_snapshot_digest": snap, "criterion_verdicts": cvs},
    {"authority": "agent", "identity": "falsify-1", "outcome": "passed", "rationale": "ok", "artifact_snapshot_digest": snap, "criterion_verdicts": cvs},
  ]
}
open(out_p, "w").write(json.dumps(resp))
"#,
    )
    .unwrap();
    let act_py = ws.join("record_act.py");
    fs::write(
        &act_py,
        r#"import json, sys
req_p = sys.argv[sys.argv.index("--request") + 1]
out_p = sys.argv[sys.argv.index("--output") + 1]
req = json.loads(open(req_p).read())
stage = req["stage_id"]
arts = ["model/reqs.sysml"] if stage == "requirements" else ["model/arch.sysml", "docs/architecture/slice.md"]
open(out_p, "w").write(json.dumps({"status": "ok", "summary": "recorded", "produced_artifacts": arts}))
"#,
    )
    .unwrap();

    let checks_p = ws.join("checks.json");
    fs::write(
        &checks_p,
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "checks": [
                {"checkpoint_id": "reqSyntacticAccepted", "mode": "command", "command_uri": "syn_pass.py"},
                {"checkpoint_id": "archSyntacticAccepted", "mode": "command", "command_uri": "syn_pass.py"},
                {"checkpoint_id": "detailSyntacticAccepted", "mode": "command", "command_uri": "syn_pass.py"},
                {"checkpoint_id": "reqSemanticAccepted", "mode": "command", "command_uri": "pass_sem.py"},
                {"checkpoint_id": "archSemanticAccepted", "mode": "command", "command_uri": "pass_sem.py"},
                {"checkpoint_id": "detailSemanticAccepted", "mode": "command", "command_uri": "pass_sem.py"}
            ],
            "actions": [
                {"action_id": "req", "stages": ["requirements"], "description": "req", "command_uri": "record_act.py", "auto_record_artifacts": true},
                {"action_id": "trace", "stages": ["arch_design"], "description": "arch", "command_uri": "record_act.py", "auto_record_artifacts": true}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. Init in requirements -> locks should be empty
    let (c, _, e) = run_xd(
        &ws,
        &[
            "init", "slice-lock", "--flow", "dev-flow-v2",
            "--wish", "wish.json", "--checks", "checks.json",
            "--store-root", store_s,
        ],
    );
    assert_eq!(c, 0, "init failed: {e}");
    let (c, lk0, _) = run_xd(&ws, &["locks", "--wish", "slice-lock", "--store-root", store_s, "--json"]);
    assert_eq!(c, 0);
    assert_eq!(lk0["active_runs"].as_array().unwrap().len(), 0);

    // 2. Act + check requirements -> advances to arch_design -> R should be frozen!
    let (c, out_act, e) = run_xd(&ws, &["act", "slice-lock", "req", "--store-root", store_s]);
    assert_eq!(c, 0, "act req failed: {e} out={out_act}");
    let (c, out_chk, e) = run_xd(&ws, &["check", "slice-lock", "--store-root", store_s]);
    assert_eq!(c, 0, "check req failed: {e} out={out_chk}");

    let (c, lk1, _) = run_xd(&ws, &["locks", "--wish", "slice-lock", "--store-root", store_s, "--json"]);
    assert_eq!(c, 0);
    assert_eq!(lk1["active_runs"][0]["current_stage"], "arch_design");
    assert_eq!(lk1["active_runs"][0]["frozen_layers"].as_array().unwrap().len(), 1);
    assert_eq!(lk1["active_runs"][0]["frozen_layers"][0]["layer"], "R");
    assert!(lk1["active_runs"][0]["frozen_layers"][0]["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "model/reqs.sysml"));

    // 3. Act + check arch_design -> advances to detail_design -> BOTH R and L1 frozen!
    let (c, _, e) = run_xd(&ws, &["act", "slice-lock", "trace", "--store-root", store_s]);
    assert_eq!(c, 0, "act trace failed: {e}");
    let (c, _, e) = run_xd(&ws, &["check", "slice-lock", "--store-root", store_s]);
    assert_eq!(c, 0, "check arch failed: {e}");

    let (c, lk2, _) = run_xd(&ws, &["locks", "--wish", "slice-lock", "--store-root", store_s, "--json"]);
    assert_eq!(c, 0);
    assert_eq!(lk2["active_runs"][0]["current_stage"], "detail_design");
    let layers = lk2["active_runs"][0]["frozen_layers"].as_array().unwrap();
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0]["layer"], "R");
    assert_eq!(layers[1]["layer"], "L1");
    assert!(layers[1]["artifacts"].as_array().unwrap().iter().any(|v| v == "model/arch.sysml"));

    let _ = fs::remove_dir_all(&ws);
}

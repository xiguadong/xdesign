use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

struct TempProject {
    dir: PathBuf,
}

impl TempProject {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("cache")
            .join("tmp")
            .join(format!("orca_review_{tag}_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp project dir");
        Self { dir }
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let p = self.dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&p, content).expect("write file");
        p
    }

    fn run_xdesign(&self, args: &[&str], env_extra: &[(&str, &str)]) -> (Value, i32) {
        let bin = env!("CARGO_BIN_EXE_xdesign");
        let mut cmd = Command::new(bin);
        cmd.current_dir(&self.dir).args(args);
        for (k, v) in env_extra {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("run xdesign");
        let code = out.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let parsed: Value = serde_json::from_str(&stdout).unwrap_or_else(|_| {
            json!({ "raw_stdout": stdout.to_string(), "raw_stderr": stderr.to_string() })
        });
        (parsed, code)
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn sha256_file(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let bytes = fs::read(path).expect("read file for sha256");
    let mut h = Sha256::new();
    h.update(&bytes);
    format!("{:x}", h.finalize())
}

#[test]
fn project_config_drives_6stage_dev_flow_orca_review_arbiter_and_unlock() {
    let proj = TempProject::new("e2e");
    let wish_p = proj.write(
        "wish.json",
        &json!({
            "schema_version": 1,
            "wish_id": "orca-demo",
            "goal_statement": "Add ggml ops using EuTaskBlock cleanly without undocumented ISA detours."
        })
        .to_string(),
    );
    let gate_p = proj.write(
        "gate.py",
        r#"#!/usr/bin/env python3
import argparse, hashlib, json, pathlib
ap = argparse.ArgumentParser()
ap.add_argument('--list-inputs', action='store_true')
for k in ('--wish-model','--record','--checker-id','--plan-id','--plan-uri','--plan-sha256','--stage','--snapshot-digest','--report'):
    ap.add_argument(k)
ap.add_argument('--artifact-revision', type=int)
a, _ = ap.parse_known_args()
if a.list_inputs:
    print('[]')
    raise SystemExit(0)
r = pathlib.Path.cwd().resolve()
rec = json.loads((r / a.record).read_text())
v = rec['visits'][rec['current_visit']]
in_sha = {k: hashlib.sha256((r / k).read_bytes()).hexdigest() for k in (a.wish_model, a.record, a.plan_uri) if k}
uris = []
for d in v.get('artifact_digests', []):
    in_sha[d['uri']] = d['sha256']
    uris.append(d['uri'])
rep = {
    'checker_id': a.checker_id,
    'stage': a.stage,
    'artifact_revision': a.artifact_revision,
    'snapshot_digest': a.snapshot_digest,
    'report_uri': a.report,
    'overall_verdict': 'passed',
    'rules': [
        {'rule_id': 'visit-exists', 'verdict': 'passed', 'inputs': [a.record], 'observed': {'stage': a.stage}, 'failures': []},
        {'rule_id': 'artifacts-of-current-visit-exist', 'verdict': 'passed', 'inputs': [a.record] + uris, 'observed': {'count': len(uris)}, 'failures': []},
    ],
    'input_sha256': dict(sorted(in_sha.items())),
}
op = (r / a.report).resolve()
op.parent.mkdir(parents=True, exist_ok=True)
op.write_text(json.dumps(rep) + '\n')
"#,
    );
    fs::set_permissions(&gate_p, fs::Permissions::from_mode(0o755)).unwrap();

    proj.write(
        "checks.json",
        &json!({
            "schema_version": 1,
            "checks": [
                {"checkpoint_id": "reqSyntacticAccepted", "mode": "command", "command_uri": "gate.py"},
                {"checkpoint_id": "archSyntacticAccepted", "mode": "command", "command_uri": "gate.py"},
                {"checkpoint_id": "detailSyntacticAccepted", "mode": "command", "command_uri": "gate.py"},
                {"checkpoint_id": "implSyntacticAccepted", "mode": "command", "command_uri": "gate.py"},
                {"checkpoint_id": "ruleSyntacticAccepted", "mode": "command", "command_uri": "gate.py"},
                {"checkpoint_id": "goalEvidenceAccepted", "mode": "command", "command_uri": "gate.py"}
            ]
        })
        .to_string(),
    );

    // Fake `orca` CLI recording every launch & stop/release and writing deterministic receipts.
    let orca_log = proj.dir.join("orca.log");
    let fake_orca = proj.write(
        "fake_orca.py",
        r#"#!/usr/bin/env python3
import json, os, pathlib, re, sys
args = sys.argv[1:]
log = pathlib.Path(os.environ['FAKE_ORCA_LOG'])
with log.open('a', encoding='utf-8') as fh:
    fh.write(json.dumps(args) + '\n')

if args[:2] == ['orchestration', 'worker-start']:
    spec_file = pathlib.Path(args[args.index('--spec-file') + 1])
    agent = args[args.index('--agent') + 1]
    txt = spec_file.read_text(encoding='utf-8')
    digest = re.search(r'Artifact Snapshot Digest \(MUST copy verbatim\)\*\*: `([0-9a-f]{64})`', txt).group(1)
    receipt_path = pathlib.Path(re.search(r'Receipt Output Path \(MUST write pure JSON here\)\*\*: `([^`]+)`', txt).group(1))
    stage = re.search(r'Stage\*\*: `([^`]+)`', txt).group(1)
    ident = re.search(r'Reviewer Identity\*\*: `([^`]+)`', txt).group(1)
    mode = os.environ.get('FAKE_ORCA_MODE', 'pass')

    outcome = 'passed'
    suggested_return = None
    gaps = []
    rationale = f'{agent} verified {stage}'
    if mode == 'split_arbiter_pass' and stage == 'arch_design' and agent == 'codex':
        outcome = 'failed'
        rationale = 'disputed minor point'
    elif mode == 'detail_isa_gap' and stage == 'detail_design':
        outcome = 'failed'
        suggested_return = 'requirements'
        gaps = [{'module': 'HoleISA', 'missing_capability': 'EuTaskBlock public builder', 'suggested_req': 'R-ISA-02'}]
        rationale = 'Missing public HoleISA capability; return to requirements to split R-ISA-02.'

    c_outcome = outcome
    rec = {
        'identity': ident,
        'authority': 'agent',
        'artifact_snapshot_digest': digest,
        'outcome': outcome,
        'rationale': rationale,
        'criterion_verdicts': [
            {'criterion_index': 0, 'outcome': c_outcome, 'rationale': rationale, 'evidence_refs': ['wish.json#L1']},
            {'criterion_index': 1, 'outcome': c_outcome, 'rationale': rationale, 'evidence_refs': ['wish.json#L1']},
        ],
        'out_of_scope_notes': [],
        'upstream_requirement_gaps': gaps,
        'suggested_return_stage': suggested_return,
        'target_blocked': False,
    }
    receipt_path.parent.mkdir(parents=True, exist_ok=True)
    receipt_path.write_text(json.dumps(rec), encoding='utf-8')
    print(json.dumps({'ok': True, 'result': {'dispatchId': f'disp_{stage}_{agent}'}}))
    raise SystemExit(0)

if args[:2] == ['orchestration', 'worker-show']:
    print(json.dumps({'ok': True, 'result': {'state': 'succeeded', 'stage': 'settled'}}))
    raise SystemExit(0)

if args[:2] in (['orchestration', 'worker-stop'], ['orchestration', 'worker-release']):
    print(json.dumps({'ok': True, 'result': {}}))
    raise SystemExit(0)

print(json.dumps({'ok': True}))
"#,
    );
    fs::set_permissions(&fake_orca, fs::Permissions::from_mode(0o755)).unwrap();

    proj.write(
        "xdesign.json",
        &json!({
            "schema_version": 1,
            "project": "HoleTest",
            "default_flow": "dev-flow",
            "checks_file": "checks.json",
            "review": {
                "driver": "orca",
                "worktree": "current",
                "timeout_seconds": 30,
                "max_rework_rounds": 2,
                "forbidden_models": ["claude-opus-5-5-high", "deepseek-v4-pro"],
                "global_instructions": [
                    "Compare proposals verbatim against the original wish.",
                    "Never detour around missing downstream module capabilities; return to requirements."
                ],
                "arbiter": {
                    "agent": "kimi",
                    "model": "k3.2-flash",
                    "effort": "max",
                    "role": "independent-arbiter"
                },
                "stages": {
                    "requirements": {
                        "instructions": ["Check EARS grammar and cross-module scope."],
                        "reviewers": [
                            {"agent": "codex", "model": "gpt-6.3-astra", "effort": "high", "role": "grammar"},
                            {"agent": "antigravity", "model": "gemini-4-neon-xhigh", "role": "wish-align"}
                        ]
                    },
                    "arch_design": {
                        "instructions": ["Bidirectional architecture audit: anti-over-engineering and anti-over-conservatism."],
                        "reviewers": [
                            {"agent": "codex", "model": "gpt-6.3-astra", "effort": "high", "role": "falsify"},
                            {"agent": "antigravity", "model": "gemini-4-neon-xhigh", "role": "confirm"}
                        ]
                    },
                    "detail_design": {
                        "instructions": ["Check anti-wish-dilution and zero undocumented internal calls."],
                        "reviewers": [
                            {"agent": "codex", "model": "gpt-6.3-astra", "effort": "high", "role": "falsify"},
                            {"agent": "antigravity", "model": "gemini-4-neon-xhigh", "role": "confirm"}
                        ]
                    }
                }
            }
        })
        .to_string(),
    );

    let fake_orca_s = fake_orca.to_string_lossy().to_string();
    let orca_log_s = orca_log.to_string_lossy().to_string();
    let wish_sha = sha256_file(&wish_p);

    // 1. Init WITHOUT `--flow` flag (defaults cleanly to 6-stage dev-flow & picks up checks_file from xdesign.json)
    let (init_res, code) = proj.run_xdesign(
        &["init", "orca-demo", "--wish", "wish.json", "--store-root", "store"],
        &[],
    );
    assert_eq!(code, 0, "init failed: {init_res}");
    assert_eq!(init_res["work"]["stage_id"], "requirements");

    // 2. Dry-run review plan shows configured models + project/stage instructions
    let (dry_res, code) = proj.run_xdesign(
        &["review", "orca-demo", "--dry-run", "--store-root", "store"],
        &[("XDESIGN_ORCA_CMD", &fake_orca_s)],
    );
    assert_eq!(code, 0, "review dry-run failed: {dry_res}");
    assert_eq!(dry_res["reviewers"].as_array().unwrap().len(), 2);
    assert_eq!(dry_res["arbiter"]["model"], "k3.2-flash");
    let instrs = dry_res["instructions"].as_array().unwrap();
    assert!(instrs.iter().any(|v| v.as_str().unwrap_or("").contains("EARS grammar")));

    // Helper: submit artifact-only result (NO judgments) so xdesign natively invokes Orca review!
    let check_stage = |stage: &str, cur: &Value, mode: &str| -> (Value, i32) {
        let w = &cur["work"];
        let res_file = format!("{stage}_{mode}_res.json");
        proj.write(
            &res_file,
            &json!({
                "wish_id": "orca-demo",
                "run_id": cur["run_id"],
                "stage_id": stage,
                "visit_index": w["visit_index"],
                "base_revision": w["artifact_revision"],
                "state_token": cur["state_token"],
                "description": format!("submit {stage} artifacts"),
                "performed_by": format!("author-{stage}"),
                "artifacts": [{"uri": "wish.json", "sha256": wish_sha}],
                "judgments": []
            })
            .to_string(),
        );
        proj.run_xdesign(
            &["check", "orca-demo", "--result", &res_file, "--store-root", "store"],
            &[
                ("XDESIGN_ORCA_CMD", &fake_orca_s),
                ("FAKE_ORCA_LOG", &orca_log_s),
                ("FAKE_ORCA_MODE", mode),
            ],
        )
    };

    // 3. Stage 1 (`requirements`) passes via 2-way Orca review (codex + antigravity)
    let (cur, code) = check_stage("requirements", &init_res, "pass");
    assert_eq!(code, 0, "requirements check failed: {cur}");
    assert_eq!(cur["work"]["stage_id"], "arch_design");

    // 4. Stage 2 (`arch_design`) gets split verdict (codex fail / antigravity pass) -> Arbiter (kimi k3.2-flash) resolves & passes!
    let (cur, code) = check_stage("arch_design", &cur, "split_arbiter_pass");
    assert_eq!(code, 0, "arch_design split arbiter failed: {cur}");
    assert_eq!(cur["work"]["stage_id"], "detail_design");

    // Verify R and L1 are now frozen in xdesign locks
    let (locks_before, code) = proj.run_xdesign(
        &["locks", "--wish", "orca-demo", "--store-root", "store", "--json"],
        &[],
    );
    assert_eq!(code, 0, "locks failed: {locks_before}");
    let frozen: Vec<&str> = locks_before["active_runs"][0]["frozen_layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["layer"].as_str().unwrap())
        .collect();
    assert_eq!(frozen, vec!["R", "L1"]);

    // 5. Stage 3 (`detail_design`) detects HoleISA capability gap -> returns to `requirements` & unlocks R/L1!
    let (ret, code) = check_stage("detail_design", &cur, "detail_isa_gap");
    assert_eq!(code, 0, "detail_design return failed: {ret}");
    assert_eq!(ret["advance"], "return_to_stage");
    assert_eq!(ret["work"]["stage_id"], "requirements");
    assert_eq!(ret["work"]["visit_index"], 1);
    assert_eq!(ret["work"]["returned_from"]["from_stage_id"], "detail_design");

    let (locks_after, code) = proj.run_xdesign(
        &["locks", "--wish", "orca-demo", "--store-root", "store", "--json"],
        &[],
    );
    assert_eq!(code, 0);
    assert!(locks_after["active_runs"].as_array().unwrap().is_empty());

    // Verify every single spawned Orca worker was stopped/released!
    let log_lines: Vec<Value> = fs::read_to_string(&orca_log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let starts = log_lines
        .iter()
        .filter(|v| v[0] == "orchestration" && v[1] == "worker-start")
        .count();
    let stops = log_lines
        .iter()
        .filter(|v| v[0] == "orchestration" && v[1] == "worker-stop")
        .count();
    // 2 (req) + 2 (arch) + 1 (arbiter) + 2 (detail) = 7 spawns, 7 stops!
    assert_eq!(starts, 7);
    assert_eq!(stops, 7);
}

#[test]
fn forbidden_model_in_project_config_is_rejected() {
    let proj = TempProject::new("forbidden");
    proj.write("wish.json", r#"{"schema_version":1,"wish_id":"bad-model","goal_statement":"test"}"#);
    proj.write(
        "xdesign.json",
        &json!({
            "schema_version": 1,
            "review": {
                "driver": "orca",
                "forbidden_models": ["claude-opus-5-5-high", "deepseek-v4-pro"],
                "stages": {
                    "requirements": {
                        "reviewers": [
                            {"agent": "codex", "model": "deepseek-v4-pro"}
                        ]
                    }
                }
            }
        })
        .to_string(),
    );
    let (_, init_code) = proj.run_xdesign(
        &["init", "bad-model", "--wish", "wish.json", "--store-root", "store"],
        &[],
    );
    assert_eq!(init_code, 0);
    let (res, code) = proj.run_xdesign(
        &["review", "bad-model", "--dry-run", "--store-root", "store"],
        &[],
    );
    assert_ne!(code, 0);
    assert!(
        res["raw_stderr"]
            .as_str()
            .unwrap_or("")
            .contains("forbidden model"),
        "expected forbidden model rejection, got: {res}"
    );
}


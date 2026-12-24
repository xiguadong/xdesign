//! Project-configured Orca heterogeneous review runner for `xdesign`.
//!
//! Reads a declarative project configuration (`xdesign.json` by default, or
//! `--config` / `XDESIGN_CONFIG`) containing both Orca model rosters and
//! project/stage review instructions, dispatches independent heterogeneous
//! reviewers through the `orca` CLI, enforces RAII cleanup on every exit path,
//! validates receipts (snapshot digest, per-criterion verdicts, upstream
//! capability gaps, and strictly-upstream rollback targets), and invokes an
//! independent Arbiter on split verdicts or repeated rework convergence.

use super::store::{self, Stored};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use xdesign::core::{
    RsCheckKind, RsCheckpointOutcome, RsCheckpointSpec, RsCriterionVerdict, RsFlowRun,
    RsJudgeAuthority, RsJudgeVerdict, RsStageStatus,
};

pub const DEFAULT_CONFIG_PATH: &str = "xdesign.json";
const DEFAULT_TIMEOUT_SECS: u64 = 300;
const DEFAULT_MAX_REWORK_ROUNDS: usize = 2;

fn default_schema_version() -> u32 {
    1
}
fn default_worktree() -> String {
    "current".into()
}
fn default_timeout_seconds() -> u64 {
    DEFAULT_TIMEOUT_SECS
}
fn default_max_rework_rounds() -> usize {
    DEFAULT_MAX_REWORK_ROUNDS
}
fn default_launcher() -> String {
    "orca_worker".into()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProjectConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub default_flow: Option<String>,
    #[serde(default)]
    pub checks_file: Option<String>,
    #[serde(default)]
    pub review: Option<ReviewConfig>,
    #[serde(default)]
    pub checks: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReviewConfig {
    #[serde(default)]
    pub driver: String,
    #[serde(default = "default_worktree")]
    pub worktree: String,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
    #[serde(default = "default_max_rework_rounds")]
    pub max_rework_rounds: usize,
    #[serde(default)]
    pub forbidden_models: Vec<String>,
    #[serde(default)]
    pub global_instructions: Vec<String>,
    #[serde(default)]
    pub arbiter: Option<ReviewerConfig>,
    #[serde(default)]
    pub stages: BTreeMap<String, StageReviewConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StageReviewConfig {
    #[serde(default)]
    pub instructions: Vec<String>,
    #[serde(default)]
    pub prompt_files: Vec<String>,
    #[serde(default)]
    pub reviewers: Vec<ReviewerConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReviewerConfig {
    pub agent: String,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default = "default_launcher")]
    pub launcher: String,
    #[serde(default)]
    pub binary: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub pass_model_flag: Option<bool>,
}

impl ReviewerConfig {
    pub fn identity(&self, arbiter: bool) -> String {
        let mut parts = vec![self.agent.clone(), self.model.clone()];
        if let Some(eff) = self.effort.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(eff.trim().to_owned());
        }
        if let Some(role) = self.role.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(role.trim().to_owned());
        }
        let base = parts.join(":");
        if arbiter {
            format!("arbiter:{base}")
        } else {
            base
        }
    }
}

#[derive(Deserialize)]
struct RawCriterionVerdict {
    criterion_index: u32,
    outcome: String,
    rationale: String,
    #[serde(default)]
    evidence_refs: Vec<String>,
}

#[derive(Deserialize)]
struct RawUpstreamGap {
    #[serde(default)]
    module: String,
    #[serde(default)]
    missing_capability: String,
    #[serde(default)]
    suggested_req: String,
}

#[derive(Deserialize)]
struct RawReviewReceipt {
    #[serde(default)]
    identity: Option<String>,
    #[serde(default)]
    authority: Option<String>,
    artifact_snapshot_digest: String,
    outcome: String,
    rationale: String,
    #[serde(default)]
    criterion_verdicts: Vec<RawCriterionVerdict>,
    #[serde(default)]
    out_of_scope_notes: Vec<String>,
    #[serde(default)]
    upstream_requirement_gaps: Vec<RawUpstreamGap>,
    #[serde(default)]
    suggested_return_stage: Option<String>,
    #[serde(default)]
    target_blocked: bool,
    #[serde(default)]
    target_blocked_reason: Option<String>,
}

/// Resolve and load `xdesign.json` if present (or if explicitly requested).
pub fn load_project_config(
    explicit_path: Option<&str>,
) -> Result<Option<(PathBuf, ProjectConfig)>, String> {
    let env_path = env::var("XDESIGN_CONFIG")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let chosen = explicit_path
        .map(PathBuf::from)
        .or_else(|| env_path.map(PathBuf::from));
    let (path, required) = match chosen {
        Some(p) => (p, true),
        None => (PathBuf::from(DEFAULT_CONFIG_PATH), false),
    };
    if !path.is_file() {
        if required {
            return Err(format!("project config not found: {}", path.display()));
        }
        return Ok(None);
    }
    let bytes = fs::read(&path)
        .map_err(|e| format!("cannot read project config {}: {e}", path.display()))?;
    let cfg: ProjectConfig = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid project config {}: {e}", path.display()))?;
    if cfg.schema_version != 1 {
        return Err(format!(
            "unsupported project config schema_version {} in {}",
            cfg.schema_version,
            path.display()
        ));
    }
    Ok(Some((path, cfg)))
}

fn orca_binary() -> String {
    env::var("XDESIGN_ORCA_CMD")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "orca".into())
}

fn stage_rank(stage_id: &str) -> Option<usize> {
    match stage_id {
        "requirements" => Some(0),
        "arch_design" => Some(1),
        "detail_design" | "design" => Some(2),
        "implement" => Some(3),
        "rule_check" => Some(4),
        "goal_review" => Some(5),
        _ => None,
    }
}

fn valid_upstream_return_stage(current_stage: &str, candidate: &str) -> bool {
    match (stage_rank(current_stage), stage_rank(candidate)) {
        (Some(cur), Some(cand)) => cand < cur,
        _ => false,
    }
}

fn check_not_forbidden(reviewer: &ReviewerConfig, forbidden: &[String]) -> Result<(), String> {
    let model_lc = reviewer.model.to_lowercase();
    for bad in forbidden {
        let bad_lc = bad.trim().to_lowercase();
        if !bad_lc.is_empty() && (model_lc == bad_lc || model_lc.contains(&bad_lc)) {
            return Err(format!(
                "reviewer '{}' uses forbidden model '{}' per project config",
                reviewer.identity(false),
                reviewer.model
            ));
        }
    }
    Ok(())
}

fn prior_rejected_visits(run: &RsFlowRun, stage_id: &str) -> usize {
    run.visits()
        .iter()
        .filter(|v| v.stage_id() == stage_id && v.status() == RsStageStatus::Rejected)
        .count()
}

fn shell_quote(s: &str) -> String {
    let escaped = s.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

fn build_launch_args(
    reviewer: &ReviewerConfig,
    review_cfg: &ReviewConfig,
    spec_file: &Path,
    receipt_file: &Path,
    title: &str,
) -> Result<(String, Vec<String>), String> {
    let orca = orca_binary();
    if reviewer.launcher == "orca_terminal_exec" {
        let bin = reviewer
            .binary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("codex-deepseek");
        let effort = reviewer.effort.as_deref().unwrap_or("max");
        let mut parts = vec![shell_quote(bin)];
        if let Some(prof) = reviewer.profile.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push("-p".into());
            parts.push(shell_quote(prof));
        }
        parts.extend([
            "exec".into(),
            "-s".into(),
            "read-only".into(),
            "-m".into(),
            shell_quote(&reviewer.model),
            "-c".into(),
            shell_quote(&format!("model_reasoning_effort=\"{effort}\"")),
            "-o".into(),
            shell_quote(&receipt_file.to_string_lossy()),
            "-".into(),
        ]);
        let shell_cmd = format!(
            "{} < {}",
            parts.join(" "),
            shell_quote(&spec_file.to_string_lossy())
        );
        let mut args = vec![
            "terminal".into(),
            "create".into(),
            "--worktree".into(),
            review_cfg.worktree.clone(),
            "--title".into(),
            title.into(),
            "--command".into(),
            shell_cmd,
            "--json".into(),
        ];
        if let Some(env_name) = review_cfg
            .environment
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            args.push("--environment".into());
            args.push(env_name.into());
        }
        return Ok((orca, args));
    }

    if reviewer.launcher != "orca_worker" {
        return Err(format!(
            "unsupported reviewer launcher '{}' for '{}'",
            reviewer.launcher,
            reviewer.identity(false)
        ));
    }

    let supports_model_flag = reviewer.pass_model_flag.unwrap_or_else(|| {
        matches!(
            reviewer.agent.as_str(),
            "codex" | "antigravity" | "claude" | "cursor" | "grok" | "muse" | "opencode"
        )
    });

    let mut args = vec![
        "orchestration".into(),
        "worker-start".into(),
        "--spec-file".into(),
        spec_file.to_string_lossy().to_string(),
        "--worktree".into(),
        review_cfg.worktree.clone(),
        "--agent".into(),
        reviewer.agent.clone(),
        "--task-title".into(),
        title.into(),
        "--json".into(),
    ];
    if supports_model_flag && !reviewer.model.trim().is_empty() {
        args.push("--model".into());
        args.push(reviewer.model.clone());
        if let Some(eff) = reviewer.effort.as_deref().filter(|s| !s.trim().is_empty()) {
            args.push("--effort".into());
            args.push(eff.into());
        }
    }
    if let Some(env_name) = review_cfg
        .environment
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        args.push("--environment".into());
        args.push(env_name.into());
    }
    Ok((orca, args))
}

fn unwrap_orca_result(raw: &Value) -> &Value {
    raw.get("result").unwrap_or(raw)
}

fn extract_json_object(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Ok(v);
        }
    }
    // Extract from fenced ```json ... ``` blocks or last balanced `{...}` object.
    if let Some(start) = trimmed.find("```json") {
        let after = &trimmed[start + 7..];
        if let Some(end) = after.find("```") {
            let candidate = after[..end].trim();
            if let Ok(v) = serde_json::from_str::<Value>(candidate) {
                if v.is_object() {
                    return Ok(v);
                }
            }
        }
    }
    let bytes = trimmed.as_bytes();
    let mut best: Option<Value> = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut depth = 0usize;
            let mut in_str = false;
            let mut esc = false;
            let mut j = i;
            while j < bytes.len() {
                let c = bytes[j];
                if in_str {
                    if esc {
                        esc = false;
                    } else if c == b'\\' {
                        esc = true;
                    } else if c == b'"' {
                        in_str = false;
                    }
                } else if c == b'"' {
                    in_str = true;
                } else if c == b'{' {
                    depth += 1;
                } else if c == b'}' {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        if let Ok(v) = serde_json::from_str::<Value>(&trimmed[i..=j]) {
                            if v.is_object() && v.get("outcome").is_some() {
                                best = Some(v);
                            }
                        }
                        break;
                    }
                }
                j += 1;
            }
        }
        i += 1;
    }
    best.ok_or_else(|| "receipt does not contain a valid JSON object".into())
}

struct SpawnedHandle {
    orca_bin: String,
    kind: String, // "worker" | "terminal"
    handle: String,
    identity: String,
    receipt_file: PathBuf,
    cleaned: bool,
}

impl SpawnedHandle {
    fn cleanup(&mut self) {
        if self.cleaned || self.handle.is_empty() {
            return;
        }
        self.cleaned = true;
        if self.kind == "worker" {
            let _ = Command::new(&self.orca_bin)
                .args([
                    "orchestration",
                    "worker-stop",
                    "--dispatch",
                    &self.handle,
                    "--json",
                ])
                .output();
            let _ = Command::new(&self.orca_bin)
                .args([
                    "orchestration",
                    "worker-release",
                    "--dispatch",
                    &self.handle,
                    "--json",
                ])
                .output();
        } else {
            let _ = Command::new(&self.orca_bin)
                .args([
                    "terminal",
                    "close",
                    "--terminal",
                    &self.handle,
                    "--tab",
                    "--json",
                ])
                .output();
        }
    }
}

impl Drop for SpawnedHandle {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn spawn_reviewer(
    reviewer: &ReviewerConfig,
    review_cfg: &ReviewConfig,
    spec_file: &Path,
    receipt_file: &Path,
    title: &str,
    arbiter: bool,
) -> Result<SpawnedHandle, String> {
    let (orca, args) = build_launch_args(reviewer, review_cfg, spec_file, receipt_file, title)?;
    let out = Command::new(&orca)
        .args(&args)
        .output()
        .map_err(|e| format!("failed to launch `{orca}`: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        return Err(format!(
            "orca launch failed for '{}': {}",
            reviewer.identity(arbiter),
            if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            }
        ));
    }
    let parsed: Value = serde_json::from_slice(&out.stdout).map_err(|e| {
        format!(
            "orca launch returned non-JSON output for '{}': {e}",
            reviewer.identity(arbiter)
        )
    })?;
    let data = unwrap_orca_result(&parsed);
    let kind = if reviewer.launcher == "orca_terminal_exec" {
        "terminal".to_owned()
    } else {
        "worker".to_owned()
    };
    let handle = if kind == "terminal" {
        data.get("handle")
            .and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("handle").and_then(Value::as_str))
            })
            .or_else(|| data.get("terminal").and_then(Value::as_str))
            .or_else(|| data.get("id").and_then(Value::as_str))
            .unwrap_or("")
            .to_owned()
    } else {
        data.get("dispatchId")
            .or_else(|| data.get("dispatch_id"))
            .or_else(|| data.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    if handle.is_empty() {
        return Err(format!(
            "orca launch returned no handle for '{}': {parsed}",
            reviewer.identity(arbiter)
        ));
    }
    Ok(SpawnedHandle {
        orca_bin: orca,
        kind,
        handle,
        identity: reviewer.identity(arbiter),
        receipt_file: receipt_file.to_path_buf(),
        cleaned: false,
    })
}

fn wait_for_receipt(spawned: &SpawnedHandle, deadline: Instant) -> Result<String, String> {
    while Instant::now() < deadline {
        if spawned.receipt_file.is_file() {
            if let Ok(content) = fs::read_to_string(&spawned.receipt_file) {
                let trimmed = content.trim();
                if !trimmed.is_empty() && extract_json_object(trimmed).is_ok() {
                    return Ok(trimmed.to_owned());
                }
            }
        }
        if spawned.kind == "worker" {
            if let Ok(out) = Command::new(&spawned.orca_bin)
                .args([
                    "orchestration",
                    "worker-show",
                    "--dispatch",
                    &spawned.handle,
                    "--json",
                ])
                .output()
            {
                if let Ok(raw) = serde_json::from_slice::<Value>(&out.stdout) {
                    let data = unwrap_orca_result(&raw);
                    let state = data
                        .get("state")
                        .or_else(|| data.get("status"))
                        .or_else(|| data.get("taskStatus"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    let stage = data
                        .get("stage")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    if matches!(
                        state.as_str(),
                        "succeeded" | "failed" | "stopped" | "abandoned"
                    ) || stage == "settled"
                    {
                        if let Ok(content) = fs::read_to_string(&spawned.receipt_file) {
                            if !content.trim().is_empty() {
                                return Ok(content.trim().to_owned());
                            }
                        }
                        if let Ok(read_out) = Command::new(&spawned.orca_bin)
                            .args([
                                "orchestration",
                                "worker-read",
                                "--dispatch",
                                &spawned.handle,
                                "--source",
                                "auto",
                                "--json",
                            ])
                            .output()
                        {
                            if let Ok(read_raw) = serde_json::from_slice::<Value>(&read_out.stdout)
                            {
                                let rd = unwrap_orca_result(&read_raw);
                                for key in ["output", "text", "transcript", "raw_stdout"] {
                                    if let Some(s) = rd.get(key).and_then(Value::as_str) {
                                        if !s.trim().is_empty() {
                                            return Ok(s.trim().to_owned());
                                        }
                                    }
                                }
                            }
                        }
                        return Err(format!(
                            "worker '{}' ({}) settled without a valid JSON receipt",
                            spawned.identity, spawned.handle
                        ));
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
    Err(format!(
        "timed out waiting for review receipt from '{}' ({})",
        spawned.identity, spawned.handle
    ))
}

fn collect_instructions(
    review_cfg: &ReviewConfig,
    stage_cfg: &StageReviewConfig,
    run: &RsFlowRun,
    stage_id: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut lines: Vec<String> = Vec::new();
    let mut loaded_files: Vec<String> = Vec::new();
    for item in &review_cfg.global_instructions {
        if !item.trim().is_empty() {
            lines.push(item.trim().to_owned());
        }
    }
    for item in &stage_cfg.instructions {
        if !item.trim().is_empty() {
            lines.push(item.trim().to_owned());
        }
    }
    for uri in &stage_cfg.prompt_files {
        let raw = fs::read_to_string(uri)
            .map_err(|e| format!("cannot read configured review prompt '{uri}': {e}"))?;
        loaded_files.push(uri.clone());
        lines.push(format!("--- Prompt File: {uri} ---\n{}", raw.trim()));
    }
    for p in run.plan().prompts_for_stage(stage_id) {
        if !loaded_files.contains(&p.uri) {
            if let Ok(raw) = fs::read_to_string(&p.uri) {
                loaded_files.push(p.uri.clone());
                lines.push(format!("--- Frozen Plan Prompt ({}): {} ---\n{}", p.role, p.uri, raw.trim()));
            }
        }
    }
    Ok((lines, loaded_files))
}

#[allow(clippy::too_many_arguments)]
fn build_prompt_text(
    stored: &Stored,
    run: &RsFlowRun,
    gate: &RsCheckpointSpec,
    reviewer: &ReviewerConfig,
    instructions: &[String],
    receipt_file: &Path,
    arbiter_context: Option<&str>,
) -> String {
    let visit = run.current();
    let stage_id = visit.stage_id();
    let snapshot_digest = visit.artifact_snapshot_digest();
    let wish_text = fs::read_to_string(&stored.registry.wish_model_uri)
        .unwrap_or_else(|_| format!("(wish file unreadable: {})", stored.registry.wish_model_uri));
    let mut artifact_lines = String::new();
    for d in visit.artifact_digests() {
        artifact_lines.push_str(&format!("- `{}` (sha256: `{}`)\n", d.uri, d.sha256));
    }
    let mut criteria_lines = String::new();
    for (idx, c) in gate.criteria.iter().enumerate() {
        criteria_lines.push_str(&format!("{idx}. {c}\n"));
    }
    let instructions_block = if instructions.is_empty() {
        "(No extra project instructions configured.)".to_owned()
    } else {
        instructions
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}. {s}", i + 1))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let is_arbiter = arbiter_context.is_some();
    let identity = reviewer.identity(is_arbiter);
    let role_line = reviewer
        .role
        .as_deref()
        .unwrap_or(if is_arbiter { "independent-arbiter" } else { "independent-reviewer" });
    let mut prompt = format!(
        "# xdesign Independent Review Request\n\n\
         - **Wish ID**: `{wish_id}`\n\
         - **Stage**: `{stage_id}` (visit `{visit_idx}`)\n\
         - **Checkpoint**: `{cp_id}`\n\
         - **Reviewer Identity**: `{identity}` (role: `{role_line}`)\n\
         - **Artifact Snapshot Digest (MUST copy verbatim)**: `{snapshot_digest}`\n\
         - **Receipt Output Path (MUST write pure JSON here)**: `{receipt_path}`\n\n\
         ## Verbatim Original Wish (`{wish_uri}`)\n\n\
         ```text\n{wish_text}\n```\n\n\
         ## Stage Artifacts Under Review\n\n\
         {artifact_lines}\n\
         ## Criteria (MUST evaluate every index 0..{crit_len})\n\n\
         {criteria_lines}\n\
         ## Project & Stage Review Instructions\n\n\
         {instructions_block}\n\n",
        wish_id = stored.registry.wish_id,
        visit_idx = visit.visit_index(),
        cp_id = gate.checkpoint_id,
        receipt_path = receipt_file.to_string_lossy(),
        wish_uri = stored.registry.wish_model_uri,
        crit_len = gate.criteria.len(),
    );
    if let Some(ctx) = arbiter_context {
        prompt.push_str(&format!(
            "## Independent Arbiter Context\n\n\
             You are acting as the independent Arbiter (`arbiter: true`). Settle the dispute or rework loop decisively:\n\
             - Return `outcome: \"passed\"` if remaining objections are non-blocking P1/P2 items (move them to `out_of_scope_notes`).\n\
             - Return `outcome: \"failed\"` with the minimal blocking `suggested_return_stage` if a real P0 defect or upstream capability gap exists.\n\
             - Set `target_blocked: true` ONLY if the delivery target is physically/mathematically infeasible and requires human re-scoping.\n\n\
             {ctx}\n\n"
        ));
    }
    prompt.push_str(&format!(
        "## Required Action (Read-Only Review)\n\n\
         Do NOT modify any repository source/design/model files. Inspect the artifacts, evaluate every criterion, \
         and write ONLY a single valid JSON object to `{receipt_path}` (and finish your turn):\n\n\
         ```json\n\
         {{\n\
           \"identity\": \"{identity}\",\n\
           \"authority\": \"agent\",\n\
           \"artifact_snapshot_digest\": \"{snapshot_digest}\",\n\
           \"outcome\": \"passed | failed | unevaluated\",\n\
           \"rationale\": \"concise evidence-backed verdict summary\",\n\
           \"criterion_verdicts\": [\n\
             {{\"criterion_index\": 0, \"outcome\": \"passed | failed | unevaluated\", \"rationale\": \"...\", \"evidence_refs\": [\"path#L1\"]}}\n\
           ],\n\
           \"out_of_scope_notes\": [],\n\
           \"upstream_requirement_gaps\": [],\n\
           \"suggested_return_stage\": null,\n\
           \"target_blocked\": false,\n\
           \"target_blocked_reason\": null\n\
         }}\n\
         ```\n",
        receipt_path = receipt_file.to_string_lossy(),
    ));
    prompt
}

fn parse_outcome(s: &str) -> Result<RsCheckpointOutcome, String> {
    match s.trim().to_lowercase().as_str() {
        "passed" => Ok(RsCheckpointOutcome::Passed),
        "failed" => Ok(RsCheckpointOutcome::Failed),
        "unevaluated" => Ok(RsCheckpointOutcome::Unevaluated),
        other => Err(format!("invalid verdict outcome: {other}")),
    }
}

fn parse_and_validate_receipt(
    raw_text: &str,
    gate: &RsCheckpointSpec,
    stage_id: &str,
    expected_digest: &str,
    fallback_identity: &str,
    dispatch_ref: Option<String>,
    arbiter: bool,
) -> Result<(RsJudgeVerdict, bool), String> {
    let val = extract_json_object(raw_text)?;
    let rec: RawReviewReceipt =
        serde_json::from_value(val).map_err(|e| format!("invalid review receipt schema: {e}"))?;

    if let Some(auth) = rec.authority.as_deref() {
        if !auth.eq_ignore_ascii_case("agent") {
            return Err(format!(
                "SecurityViolation: reviewer '{fallback_identity}' attempted non-agent authority '{auth}'"
            ));
        }
    }
    if rec.artifact_snapshot_digest != expected_digest {
        return Err(format!(
            "stale snapshot digest from '{fallback_identity}': expected {expected_digest}, got {}",
            rec.artifact_snapshot_digest
        ));
    }

    let mut outcome = parse_outcome(&rec.outcome)?;
    let mut crit_verdicts = Vec::with_capacity(rec.criterion_verdicts.len());
    let mut seen_idx = BTreeSet::new();
    for cv in rec.criterion_verdicts {
        let co = parse_outcome(&cv.outcome)?;
        if (cv.criterion_index as usize) >= gate.criteria.len() {
            return Err(format!(
                "criterion_index {} out of range (len={})",
                cv.criterion_index,
                gate.criteria.len()
            ));
        }
        if !seen_idx.insert(cv.criterion_index) {
            return Err(format!("duplicate criterion_index {}", cv.criterion_index));
        }
        crit_verdicts.push(RsCriterionVerdict {
            criterion_index: cv.criterion_index,
            outcome: co,
            rationale: cv.rationale,
            evidence_refs: cv.evidence_refs,
        });
    }
    let require_criteria = gate
        .review_policy
        .as_ref()
        .is_some_and(|p| p.require_per_criterion_verdicts);
    if require_criteria && seen_idx.len() != gate.criteria.len() {
        return Err(format!(
            "incomplete criterion_verdicts from '{fallback_identity}': got {}, expected {}",
            seen_idx.len(),
            gate.criteria.len()
        ));
    }
    if crit_verdicts
        .iter()
        .any(|c| c.outcome == RsCheckpointOutcome::Failed)
    {
        outcome = RsCheckpointOutcome::Failed;
    } else if outcome == RsCheckpointOutcome::Passed
        && crit_verdicts
            .iter()
            .any(|c| c.outcome == RsCheckpointOutcome::Unevaluated)
    {
        outcome = RsCheckpointOutcome::Unevaluated;
    }

    let mut notes = rec.out_of_scope_notes;
    for gap in rec.upstream_requirement_gaps {
        let module = if gap.module.trim().is_empty() {
            "Upstream".to_owned()
        } else {
            gap.module.trim().to_owned()
        };
        let cap = gap.missing_capability.trim();
        let req = gap.suggested_req.trim();
        let mut msg = format!("[upstream-gap:{module}] {cap}");
        if !req.is_empty() {
            msg.push_str(&format!(" (suggested: {req})"));
        }
        notes.push(msg);
    }
    if rec.target_blocked && arbiter {
        let reason = rec
            .target_blocked_reason
            .as_deref()
            .unwrap_or("delivery target infeasible");
        notes.push(format!("[target-blocked] {reason}"));
        outcome = RsCheckpointOutcome::Failed;
    }

    let suggested_return_stage = match rec
        .suggested_return_stage
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "none")
    {
        Some(target) => {
            if !valid_upstream_return_stage(stage_id, target) {
                return Err(format!(
                    "invalid suggested_return_stage '{target}' from stage '{stage_id}' (must be strictly upstream)"
                ));
            }
            Some(target.to_owned())
        }
        None => None,
    };

    let identity = rec
        .identity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_identity)
        .to_owned();

    Ok((
        RsJudgeVerdict {
            authority: RsJudgeAuthority::Agent,
            identity,
            outcome,
            rationale: rec.rationale,
            artifact_snapshot_digest: expected_digest.to_owned(),
            criterion_verdicts: crit_verdicts,
            out_of_scope_notes: notes,
            crystallize_candidates: vec![],
            dispatch_ref,
            route_lane: None,
            suggested_return_stage,
            arbiter,
            payload_schema: None,
            payload: None,
        },
        rec.target_blocked && arbiter,
    ))
}

/// Inspect the resolved Orca review plan for the current stage (`xdesign review <wish> --dry-run`).
pub fn dry_run_plan(
    stored: &Stored,
    run: &RsFlowRun,
    explicit_config: Option<&str>,
) -> Result<Value, String> {
    let Some((cfg_path, cfg)) = load_project_config(explicit_config)? else {
        return Err(format!(
            "no project config found (expected '{DEFAULT_CONFIG_PATH}' or --config)"
        ));
    };
    let review_cfg = cfg
        .review
        .as_ref()
        .ok_or_else(|| format!("project config {} has no 'review' section", cfg_path.display()))?;
    let visit = run.current();
    let stage_id = visit.stage_id();
    let stage_cfg = review_cfg.stages.get(stage_id).ok_or_else(|| {
        format!(
            "project config {} has no review.stages['{stage_id}'] entry",
            cfg_path.display()
        )
    })?;

    for r in &stage_cfg.reviewers {
        check_not_forbidden(r, &review_cfg.forbidden_models)?;
    }
    if let Some(arb) = &review_cfg.arbiter {
        check_not_forbidden(arb, &review_cfg.forbidden_models)?;
    }

    let (instructions, prompt_files) = collect_instructions(review_cfg, stage_cfg, run, stage_id)?;
    let rejected_prior = prior_rejected_visits(run, stage_id);
    let convergence_arbiter =
        review_cfg.arbiter.is_some() && rejected_prior >= review_cfg.max_rework_rounds;

    let mut checkpoints = Vec::new();
    for gate in run.active_checkpoints_for_current() {
        if gate.kind == RsCheckKind::Semantic && gate.agent_may_judge {
            checkpoints.push(json!({
                "checkpoint_id": gate.checkpoint_id,
                "criteria": gate.criteria,
                "review_policy": gate.review_policy,
            }));
        }
    }

    let mut planned_reviewers = Vec::new();
    for (idx, r) in stage_cfg.reviewers.iter().enumerate() {
        let spec_preview = PathBuf::from(format!(
            "cache/xdesign/{}/reviews/{}_v{}/r{}_{}.prompt.md",
            stored.registry.wish_id,
            stage_id,
            visit.visit_index(),
            idx,
            r.agent
        ));
        let receipt_preview = PathBuf::from(format!(
            "cache/xdesign/{}/reviews/{}_v{}/r{}_{}.receipt.json",
            stored.registry.wish_id,
            stage_id,
            visit.visit_index(),
            idx,
            r.agent
        ));
        let title = format!("xdesign-review:{}:{}:{}", stored.registry.wish_id, stage_id, r.agent);
        let (bin, args) =
            build_launch_args(r, review_cfg, &spec_preview, &receipt_preview, &title)?;
        planned_reviewers.push(json!({
            "identity": r.identity(false),
            "agent": r.agent,
            "model": r.model,
            "effort": r.effort,
            "role": r.role,
            "launcher": r.launcher,
            "command": std::iter::once(bin).chain(args).collect::<Vec<_>>(),
        }));
    }

    Ok(json!({
        "ok": true,
        "mode": "dry_run",
        "config_path": cfg_path.to_string_lossy(),
        "wish_id": stored.registry.wish_id,
        "stage_id": stage_id,
        "visit_index": visit.visit_index(),
        "artifact_snapshot_digest": visit.artifact_snapshot_digest(),
        "driver": review_cfg.driver,
        "worktree": review_cfg.worktree,
        "timeout_seconds": review_cfg.timeout_seconds,
        "max_rework_rounds": review_cfg.max_rework_rounds,
        "prior_rejected_visits": rejected_prior,
        "will_trigger_convergence_arbiter": convergence_arbiter,
        "checkpoints": checkpoints,
        "prompt_files": prompt_files,
        "instructions": instructions,
        "reviewers": planned_reviewers,
        "arbiter": review_cfg.arbiter.as_ref().map(|a| json!({
            "identity": a.identity(true),
            "agent": a.agent,
            "model": a.model,
            "effort": a.effort,
            "launcher": a.launcher,
        })),
    }))
}

/// Run configured Orca reviewers for any active agent-judgeable semantic checkpoints
/// not already handled by caller `--result` or a custom frozen `semantic_executor`.
pub fn run_configured_orca_reviews(
    stored: &Stored,
    run: &RsFlowRun,
    handled_checkpoints: &BTreeSet<String>,
    explicit_config: Option<&str>,
) -> Result<BTreeMap<String, Vec<RsJudgeVerdict>>, String> {
    let mut results: BTreeMap<String, Vec<RsJudgeVerdict>> = BTreeMap::new();
    let Some((_cfg_path, cfg)) = load_project_config(explicit_config)? else {
        return Ok(results);
    };
    let Some(review_cfg) = cfg.review.as_ref() else {
        return Ok(results);
    };
    if review_cfg.driver != "orca" {
        return Ok(results);
    }

    let visit = run.current();
    let stage_id = visit.stage_id();
    let Some(stage_cfg) = review_cfg.stages.get(stage_id) else {
        return Ok(results);
    };
    if stage_cfg.reviewers.is_empty() {
        return Ok(results);
    }

    for r in &stage_cfg.reviewers {
        check_not_forbidden(r, &review_cfg.forbidden_models)?;
    }
    if let Some(arb) = &review_cfg.arbiter {
        check_not_forbidden(arb, &review_cfg.forbidden_models)?;
    }

    let (instructions, _loaded_files) = collect_instructions(review_cfg, stage_cfg, run, stage_id)?;
    let snapshot_digest = visit.artifact_snapshot_digest();
    let rejected_prior = prior_rejected_visits(run, stage_id);
    let timeout = Duration::from_secs(review_cfg.timeout_seconds.max(5));

    for gate in run.active_checkpoints_for_current() {
        if gate.kind != RsCheckKind::Semantic || !gate.agent_may_judge {
            continue;
        }
        if handled_checkpoints.contains(&gate.checkpoint_id) {
            continue;
        }

        let nonce = uuid::Uuid::new_v4();
        let review_dir = format!(
            "{}/reviews/{}_{}_{}",
            store::directory(&stored.registry.wish_id),
            stage_id,
            visit.artifact_revision(),
            nonce
        );
        store::state_path(&review_dir)?;
        fs::create_dir_all(&review_dir)
            .map_err(|e| format!("cannot create review dir {review_dir}: {e}"))?;

        let mut verdicts: Vec<RsJudgeVerdict> = Vec::new();
        let use_convergence_arbiter =
            review_cfg.arbiter.is_some() && rejected_prior >= review_cfg.max_rework_rounds;

        if !use_convergence_arbiter {
            // Launch all configured heterogeneous reviewers concurrently; RAII guards guarantee cleanup.
            let mut guards: Vec<SpawnedHandle> = Vec::with_capacity(stage_cfg.reviewers.len());
            for (idx, reviewer) in stage_cfg.reviewers.iter().enumerate() {
                let spec_file = PathBuf::from(format!("{review_dir}/r{idx}_{}.prompt.md", reviewer.agent));
                let receipt_file = PathBuf::from(format!("{review_dir}/r{idx}_{}.receipt.json", reviewer.agent));
                let prompt = build_prompt_text(
                    stored,
                    run,
                    gate,
                    reviewer,
                    &instructions,
                    &receipt_file,
                    None,
                );
                fs::write(&spec_file, prompt.as_bytes())
                    .map_err(|e| format!("cannot write prompt {}: {e}", spec_file.display()))?;
                let title = format!(
                    "xdesign-review:{}:{}:{}",
                    stored.registry.wish_id, stage_id, reviewer.agent
                );
                let spawned =
                    spawn_reviewer(reviewer, review_cfg, &spec_file, &receipt_file, &title, false)?;
                guards.push(spawned);
            }

            let deadline = Instant::now() + timeout;
            for guard in &mut guards {
                let raw = wait_for_receipt(guard, deadline);
                guard.cleanup();
                match raw {
                    Ok(txt) => {
                        let (verdict, _tb) = parse_and_validate_receipt(
                            &txt,
                            gate,
                            stage_id,
                            snapshot_digest,
                            &guard.identity,
                            Some(guard.handle.clone()),
                            false,
                        )?;
                        verdicts.push(verdict);
                    }
                    Err(err) => {
                        // Fail-honest: timeout/error leaves reviewer verdict Unevaluated, never fabricated Pass.
                        verdicts.push(RsJudgeVerdict {
                            authority: RsJudgeAuthority::Agent,
                            identity: guard.identity.clone(),
                            outcome: RsCheckpointOutcome::Unevaluated,
                            rationale: err,
                            artifact_snapshot_digest: snapshot_digest.to_owned(),
                            criterion_verdicts: vec![],
                            out_of_scope_notes: vec![],
                            crystallize_candidates: vec![],
                            dispatch_ref: Some(guard.handle.clone()),
                            route_lane: None,
                            suggested_return_stage: None,
                            arbiter: false,
                            payload_schema: None,
                            payload: None,
                        });
                    }
                }
            }
        }

        let has_pass = verdicts
            .iter()
            .any(|v| v.outcome == RsCheckpointOutcome::Passed);
        let has_fail = verdicts
            .iter()
            .any(|v| v.outcome == RsCheckpointOutcome::Failed);
        let split_disagreement = has_pass && has_fail;

        if let Some(arbiter_cfg) = review_cfg.arbiter.as_ref() {
            if use_convergence_arbiter || split_disagreement {
                let ctx_summary = if use_convergence_arbiter {
                    format!(
                        "Mode: rework_convergence ({rejected_prior} prior rejected visits on stage '{stage_id}')."
                    )
                } else {
                    let lines: Vec<String> = verdicts
                        .iter()
                        .map(|v| {
                            format!(
                                "- `{}` => `{:?}`: {} (return={:?})",
                                v.identity, v.outcome, v.rationale, v.suggested_return_stage
                            )
                        })
                        .collect();
                    format!("Mode: split_tiebreak. Panel verdicts:\n{}", lines.join("\n"))
                };
                let spec_file = PathBuf::from(format!("{review_dir}/arbiter.prompt.md"));
                let receipt_file = PathBuf::from(format!("{review_dir}/arbiter.receipt.json"));
                let prompt = build_prompt_text(
                    stored,
                    run,
                    gate,
                    arbiter_cfg,
                    &instructions,
                    &receipt_file,
                    Some(&ctx_summary),
                );
                fs::write(&spec_file, prompt.as_bytes())
                    .map_err(|e| format!("cannot write arbiter prompt {}: {e}", spec_file.display()))?;
                let title = format!(
                    "xdesign-arbiter:{}:{}:{}",
                    stored.registry.wish_id, stage_id, arbiter_cfg.agent
                );
                let mut guard = spawn_reviewer(
                    arbiter_cfg,
                    review_cfg,
                    &spec_file,
                    &receipt_file,
                    &title,
                    true,
                )?;
                let raw = wait_for_receipt(&guard, Instant::now() + timeout);
                guard.cleanup();
                match raw {
                    Ok(txt) => {
                        let (verdict, _tb) = parse_and_validate_receipt(
                            &txt,
                            gate,
                            stage_id,
                            snapshot_digest,
                            &guard.identity,
                            Some(guard.handle.clone()),
                            true,
                        )?;
                        verdicts.push(verdict);
                    }
                    Err(err) => {
                        verdicts.push(RsJudgeVerdict {
                            authority: RsJudgeAuthority::Agent,
                            identity: guard.identity.clone(),
                            outcome: RsCheckpointOutcome::Unevaluated,
                            rationale: err,
                            artifact_snapshot_digest: snapshot_digest.to_owned(),
                            criterion_verdicts: vec![],
                            out_of_scope_notes: vec![],
                            crystallize_candidates: vec![],
                            dispatch_ref: Some(guard.handle.clone()),
                            route_lane: None,
                            suggested_return_stage: None,
                            arbiter: true,
                            payload_schema: None,
                            payload: None,
                        });
                    }
                }
            }
        }

        if !verdicts.is_empty() {
            results.insert(gate.checkpoint_id.clone(), verdicts);
        }
    }

    Ok(results)
}

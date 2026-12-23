use super::status::{RsCheckKind, RsConformanceKind, RsPlanError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RsStageSpec {
    pub stage_id: String,
    pub next_stage_ids: Vec<String>,
    pub exit_checkpoint_ids: Vec<String>,
    pub completes_flow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_reject_stage_id: Option<String>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Quorum and independence rules for a semantic checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsReviewPolicy {
    pub min_judges: u32,
    pub required_approvals: u32,
    pub require_distinct_judges: bool,
    pub require_independent_judge: bool,
    pub require_per_criterion_verdicts: bool,
    pub enforce_goal_scope: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_lane_scaling: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_arbiter_tiebreak: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_payload_schema: Option<String>,
}

pub fn valid_route_lane(s: &str) -> bool {
    matches!(
        s,
        "lane_0_syntactic_only"
            | "lane_1_light_semantic"
            | "lane_2_boundary_semantic"
            | "lane_3_release_gate"
    )
}

impl RsReviewPolicy {
    pub fn valid(&self) -> bool {
        self.min_judges >= 1
            && self.required_approvals >= 1
            && self.required_approvals <= self.min_judges
            && self
                .require_payload_schema
                .as_deref()
                .is_none_or(|s| !s.trim().is_empty() && s.len() <= 128)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RsCheckerRuleSpec {
    pub rule_id: String,
    pub condition: String,
    pub reads: Vec<String>,
}

/// How a checkpoint's custom binding executes. `Cli` remains decodable for
/// historical frozen plans, but new plans cannot freeze it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsCustomRunner {
    Process,
    Cli,
}

/// The non-default execution binding frozen into a plan. It never redefines
/// the declared rules or the default command URI; it only chooses who
/// executes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsCustomChecker {
    pub runner: RsCustomRunner,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Exact executor files retained by a store-backed registration (D111/U110).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsCheckerBundle {
    pub source: String,
    pub entry_uri: String,
    pub files: Vec<crate::core::RsArtifactDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
}

impl RsCheckerBundle {
    pub(crate) fn valid(&self) -> bool {
        let mut seen = HashSet::new();
        matches!(self.source.as_str(), "builtin-v1" | "project")
            && valid_relative_path(&self.entry_uri)
            && self.entry_uri.ends_with(".py")
            && !self.files.is_empty()
            && self.files.len() <= 256
            && self.files.iter().all(|f| {
                valid_relative_path(&f.uri) && valid_digest(&f.sha256) && seen.insert(&f.uri)
            })
            && self.files.iter().any(|f| f.uri == self.entry_uri)
            && self
                .python
                .as_deref()
                .is_none_or(|p| valid_relative_path(p) && p.starts_with("cache/"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RsCheckerSpec {
    pub checker_id: String,
    pub command_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<RsCheckerBundle>,
    pub establishes: Vec<RsConformanceKind>,
    pub rules: Vec<RsCheckerRuleSpec>,
    /// Absent for the deterministic default binding, so default plan bytes
    /// stay exactly as before custom bindings were introduced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<RsCustomChecker>,
}

/// Frozen executor binding for an automated semantic review checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsSemanticExecutorSpec {
    pub executor_id: String,
    pub command_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<RsCheckerBundle>,
}

/// Declarative in-stage action plugin invoked through `xdesign act`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsStageActionSpec {
    pub action_id: String,
    pub stages: Vec<String>,
    pub description: String,
    pub command_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<RsCheckerBundle>,
    #[serde(default)]
    pub mutates_artifacts: bool,
    #[serde(default)]
    pub auto_record_artifacts: bool,
}

/// Frozen reference to a controlled prompt template bound to a stage and role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsPromptTemplateRef {
    pub stage_id: String,
    pub role: String,
    pub uri: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RsCheckpointSpec {
    pub checkpoint_id: String,
    pub stage_id: String,
    pub kind: RsCheckKind,
    pub criteria: Vec<String>,
    pub checker: Option<RsCheckerSpec>,
    pub agent_may_judge: bool,
    pub human_may_judge: bool,
    /// The project checkpoint-library entry this gate was frozen from, if the
    /// run bound a library checkpoint at initialization. The frozen rules or
    /// criteria are the durable definition; this id only names the origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_policy: Option<RsReviewPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_executor: Option<RsSemanticExecutorSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RsFlowPlan {
    pub plan_id: String,
    pub plan_uri: String,
    pub plan_sha256: String,
    pub initial_stage_id: String,
    pub stages: Vec<RsStageSpec>,
    pub checkpoints: Vec<RsCheckpointSpec>,
    pub actions: Vec<RsStageActionSpec>,
    pub prompts: Vec<RsPromptTemplateRef>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct FrozenPlan {
    plan_id: String,
    initial_stage_id: String,
    stages: Vec<RsStageSpec>,
    checkpoints: Vec<RsCheckpointSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    actions: Vec<RsStageActionSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prompts: Vec<RsPromptTemplateRef>,
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn valid_relative_path(s: &str) -> bool {
    let path = Path::new(s);
    !s.is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// A checker identity a script may report, and the identity frozen into a
/// library-bound plan: `[A-Za-z0-9][A-Za-z0-9_-]{0,127}`.
pub fn valid_checker_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && s.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Checkpoint-library ids are lowercase slugs: `[a-z0-9][a-z0-9_-]{0,63}`.
pub fn valid_library_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && s.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
}

impl RsFlowPlan {
    fn frozen(&self) -> FrozenPlan {
        FrozenPlan {
            plan_id: self.plan_id.clone(),
            initial_stage_id: self.initial_stage_id.clone(),
            stages: self.stages.clone(),
            checkpoints: self.checkpoints.clone(),
            actions: self.actions.clone(),
            prompts: self.prompts.clone(),
        }
    }

    /// Serialize and validate frozen plan bytes without writing to disk.
    pub fn freeze_bytes(&mut self, uri: impl Into<String>) -> Result<Vec<u8>, RsPlanError> {
        let uri = uri.into();
        if self.checkpoints.iter().any(|gate| {
            gate.checker
                .as_ref()
                .and_then(|checker| checker.custom.as_ref())
                .is_some_and(|custom| custom.runner == RsCustomRunner::Cli)
        }) {
            return Err(RsPlanError::InvalidChecker);
        }
        if !valid_relative_path(&uri) {
            return Err(RsPlanError::InvalidPlanFile);
        }
        let bytes =
            serde_json::to_vec_pretty(&self.frozen()).map_err(|_| RsPlanError::InvalidPlanFile)?;
        self.plan_uri = uri;
        self.plan_sha256 = sha256_bytes(&bytes);
        self.validate_bytes(Some(&bytes))?;
        Ok(bytes)
    }

    /// Freeze the plan bytes once and store their hash outside the hashed file.
    pub fn freeze(&mut self, uri: impl Into<String>) -> Result<(), RsPlanError> {
        let bytes = self.freeze_bytes(uri)?;
        if let Some(parent) = Path::new(&self.plan_uri).parent() {
            fs::create_dir_all(parent).map_err(|_| RsPlanError::InvalidPlanFile)?;
        }
        fs::write(&self.plan_uri, &bytes).map_err(|_| RsPlanError::InvalidPlanFile)?;
        self.validate()
    }

    /// Read and verify a frozen plan back from its retained bytes, then
    /// structurally validate it. Flow layers add their own conformance rules.
    pub fn load_frozen(plan_uri: &str, plan_sha256: &str) -> Result<RsFlowPlan, RsPlanError> {
        if !valid_relative_path(plan_uri) || !valid_digest(plan_sha256) {
            return Err(RsPlanError::InvalidPlanFile);
        }
        let bytes = fs::read(plan_uri).map_err(|_| RsPlanError::InvalidPlanFile)?;
        Self::load_retained(plan_uri, plan_sha256, &bytes)
    }

    /// Validate immutable retained bytes without touching the working tree.
    pub(crate) fn load_retained(
        plan_uri: &str,
        plan_sha256: &str,
        bytes: &[u8],
    ) -> Result<RsFlowPlan, RsPlanError> {
        if !valid_relative_path(plan_uri)
            || !valid_digest(plan_sha256)
            || sha256_bytes(bytes) != plan_sha256
        {
            return Err(RsPlanError::InvalidPlanFile);
        }
        let decoded: FrozenPlan =
            serde_json::from_slice(&bytes).map_err(|_| RsPlanError::InvalidPlanFile)?;
        let plan = Self {
            plan_id: decoded.plan_id,
            plan_uri: plan_uri.to_owned(),
            plan_sha256: plan_sha256.to_owned(),
            initial_stage_id: decoded.initial_stage_id,
            stages: decoded.stages,
            checkpoints: decoded.checkpoints,
            actions: decoded.actions,
            prompts: decoded.prompts,
        };
        plan.validate_bytes(Some(bytes))?;
        Ok(plan)
    }

    /// Structural validation only: a flow layer adds its own conformance rules.
    pub fn validate(&self) -> Result<(), RsPlanError> {
        self.validate_bytes(None)
    }

    fn validate_bytes(&self, retained: Option<&[u8]>) -> Result<(), RsPlanError> {
        let mut stage_ids = HashSet::new();
        for stage in &self.stages {
            if !stage_ids.insert(stage.stage_id.as_str()) || stage.stage_id.is_empty() {
                return Err(RsPlanError::DuplicateStageId);
            }
        }
        if self.stages.is_empty() || !stage_ids.contains(self.initial_stage_id.as_str()) {
            return Err(RsPlanError::MissingInitialStage);
        }
        for stage in &self.stages {
            if stage
                .next_stage_ids
                .iter()
                .any(|id| !stage_ids.contains(id.as_str()))
            {
                return Err(RsPlanError::UnknownStageReference);
            }
            if let Some(target) = stage.on_reject_stage_id.as_deref() {
                if !stage_ids.contains(target) {
                    return Err(RsPlanError::UnknownStageReference);
                }
                if target == stage.stage_id {
                    return Err(RsPlanError::InvalidDesignedFlow);
                }
            }
        }
        let mut gate_ids = HashSet::new();
        let mut checker_ids = HashSet::new();
        let mut semantic_executor_ids = HashSet::new();
        for gate in &self.checkpoints {
            if !stage_ids.contains(gate.stage_id.as_str()) {
                return Err(RsPlanError::UnknownStageReference);
            }
            if gate
                .library
                .as_deref()
                .is_some_and(|library| !valid_library_id(library))
            {
                return Err(RsPlanError::InvalidDesignedFlow);
            }
            match (gate.kind, gate.checker.as_ref()) {
                (RsCheckKind::Syntactic, None) => {
                    return Err(RsPlanError::SyntacticSpecWithoutChecker)
                }
                (RsCheckKind::Semantic, Some(_)) => {
                    return Err(RsPlanError::SemanticSpecWithChecker)
                }
                _ => (),
            }
            if let Some(sem_exec) = &gate.semantic_executor {
                if gate.kind != RsCheckKind::Semantic
                    || !gate.agent_may_judge
                    || !valid_checker_id(&sem_exec.executor_id)
                    || !semantic_executor_ids.insert(sem_exec.executor_id.as_str())
                    || !valid_relative_path(&sem_exec.command_uri)
                    || !sem_exec.command_uri.ends_with(".py")
                    || sem_exec
                        .bundle
                        .as_ref()
                        .is_some_and(|bundle| !bundle.valid())
                {
                    return Err(RsPlanError::InvalidChecker);
                }
            }
            if gate.criteria.is_empty() || gate.criteria.iter().any(|s| s.trim().is_empty()) {
                return Err(RsPlanError::MissingCriteria);
            }
            if gate.kind == RsCheckKind::Semantic && !(gate.agent_may_judge || gate.human_may_judge)
            {
                return Err(RsPlanError::NoPermittedJudge);
            }
            if let Some(policy) = gate.review_policy.as_ref() {
                if gate.kind != RsCheckKind::Semantic || !policy.valid() {
                    return Err(RsPlanError::InvalidDesignedFlow);
                }
            }
            if let Some(checker) = &gate.checker {
                if gate.agent_may_judge
                    || gate.human_may_judge
                    || !checker_ids.insert(checker.checker_id.as_str())
                    || checker.checker_id.trim().is_empty()
                    || !valid_relative_path(&checker.command_uri)
                    || checker
                        .bundle
                        .as_ref()
                        .is_some_and(|bundle| !bundle.valid())
                    || checker.establishes.is_empty()
                    || checker.rules.is_empty()
                {
                    return Err(RsPlanError::InvalidChecker);
                }
                let mut rule_ids = HashSet::new();
                if checker.rules.iter().any(|rule| {
                    !rule_ids.insert(rule.rule_id.as_str())
                        || rule.rule_id.trim().is_empty()
                        || rule.condition.trim().is_empty()
                        || rule.reads.is_empty()
                        || rule.reads.iter().any(|x| x.trim().is_empty())
                }) {
                    return Err(RsPlanError::InvalidChecker);
                }
                match checker.custom.as_ref() {
                    None => {}
                    Some(custom) => match custom.runner {
                        RsCustomRunner::Cli => {
                            if custom
                                .cli
                                .as_deref()
                                .is_none_or(|cli| cli.trim().is_empty())
                                || custom
                                    .model
                                    .as_deref()
                                    .is_none_or(|model| model.trim().is_empty())
                            {
                                return Err(RsPlanError::InvalidChecker);
                            }
                        }
                        RsCustomRunner::Process => {
                            if custom.cli.is_some() || custom.model.is_some() {
                                return Err(RsPlanError::InvalidChecker);
                            }
                        }
                    },
                }
            }
            if !gate_ids.insert(gate.checkpoint_id.as_str()) || gate.checkpoint_id.is_empty() {
                return Err(RsPlanError::InvalidDesignedFlow);
            }
        }
        let mut action_ids = HashSet::new();
        for action in &self.actions {
            if !valid_library_id(&action.action_id)
                || !action_ids.insert(action.action_id.as_str())
                || action.stages.is_empty()
                || action.stages.iter().any(|s| !stage_ids.contains(s.as_str()))
                || action.description.trim().is_empty()
                || !valid_relative_path(&action.command_uri)
                || !action.command_uri.ends_with(".py")
                || action.bundle.as_ref().is_some_and(|b| !b.valid())
            {
                return Err(RsPlanError::InvalidChecker);
            }
        }
        let mut prompt_keys = HashSet::new();
        for prompt in &self.prompts {
            if !stage_ids.contains(prompt.stage_id.as_str())
                || prompt.role.trim().is_empty()
                || !prompt_keys.insert((prompt.stage_id.as_str(), prompt.role.as_str()))
                || !valid_relative_path(&prompt.uri)
                || !valid_digest(&prompt.sha256)
            {
                return Err(RsPlanError::InvalidDesignedFlow);
            }
        }
        if self.plan_id.trim().is_empty()
            || !valid_relative_path(&self.plan_uri)
            || !valid_digest(&self.plan_sha256)
        {
            return Err(RsPlanError::InvalidPlanFile);
        }
        let owned;
        let bytes = match retained {
            Some(bytes) => bytes,
            None => {
                owned = fs::read(&self.plan_uri).map_err(|_| RsPlanError::InvalidPlanFile)?;
                &owned
            }
        };
        if sha256_bytes(&bytes) != self.plan_sha256 {
            return Err(RsPlanError::InvalidPlanFile);
        }
        let decoded: FrozenPlan =
            serde_json::from_slice(&bytes).map_err(|_| RsPlanError::InvalidPlanFile)?;
        if decoded != self.frozen() {
            return Err(RsPlanError::InvalidPlanFile);
        }
        Ok(())
    }

    pub fn initial_stage(&self) -> &RsStageSpec {
        self.stage(&self.initial_stage_id).expect("validated plan")
    }
    pub fn stages(&self) -> &[RsStageSpec] {
        &self.stages
    }
    pub fn stage(&self, id: &str) -> Option<&RsStageSpec> {
        self.stages.iter().find(|s| s.stage_id == id)
    }
    pub fn next_stage(&self, id: &str) -> Option<&RsStageSpec> {
        self.stage(id)
            .and_then(|s| s.next_stage_ids.first())
            .and_then(|id| self.stage(id))
    }
    pub fn checkpoints_of(&self, stage_id: &str) -> Vec<&RsCheckpointSpec> {
        self.checkpoints
            .iter()
            .filter(|c| c.stage_id == stage_id)
            .collect()
    }
    pub fn actions_for_stage(&self, stage_id: &str) -> Vec<&RsStageActionSpec> {
        self.actions
            .iter()
            .filter(|a| a.stages.iter().any(|s| s == stage_id))
            .collect()
    }
    pub fn action(&self, action_id: &str) -> Option<&RsStageActionSpec> {
        self.actions.iter().find(|a| a.action_id == action_id)
    }
    pub fn prompts_for_stage(&self, stage_id: &str) -> Vec<&RsPromptTemplateRef> {
        self.prompts
            .iter()
            .filter(|p| p.stage_id == stage_id)
            .collect()
    }
}

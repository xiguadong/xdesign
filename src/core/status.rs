use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsFlowStatus {
    Pending,
    Active,
    Blocked,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsStageStatus {
    Pending,
    Active,
    Blocked,
    /// Explicit failure that triggered automatic rollback to `on_reject_stage_id`.
    Rejected,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsCheckKind {
    Syntactic,
    Semantic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsCheckpointOutcome {
    Unevaluated,
    Failed,
    Passed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsJudgeAuthority {
    Script,
    Agent,
    Human,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsAdvanceOutcome {
    EnterNextStage,
    /// Roll back to an upstream stage with a new visit index.
    ReturnToStage,
    CompleteRun,
    RemainBlocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsConformanceKind {
    ArtifactPresence,
    IdentifierConformance,
    DefinitionCoverage,
    TraceConformance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsPlanError {
    MissingInitialStage,
    DuplicateStageId,
    UnknownStageReference,
    SyntacticSpecWithoutChecker,
    SemanticSpecWithChecker,
    MissingWishModelUri,
    MissingRunRecordUri,
    MissingCriteria,
    NoPermittedJudge,
    InvalidDesignedFlow,
    InvalidChecker,
    InvalidPlanFile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsGateError {
    CheckerMissing,
    CommandFailed,
    /// The checker subprocess exceeded its deadline and was killed.
    CheckerTimeout,
    JudgmentRefused,
    JudgeNotPermitted,
    MissingEvidence,
    /// Judge identity matches an upstream design or implement author.
    AuthorConflict,
    /// Insufficient verdicts or approvals below `required_approvals`.
    QuorumNotMet,
    /// Duplicate judge identity when `require_distinct_judges` is true.
    DuplicateJudge,
    /// Missing explicit verdict for one or more declared criteria.
    IncompleteCriteria,
    /// Out-of-scope deferred item treated as a blocking failure.
    ScopeViolation,
    /// Approved upstream design or key artifact drifted on disk.
    WorkspaceDrift,
}

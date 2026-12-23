use super::{
    plan::{sha256_bytes, valid_digest, valid_relative_path, RsCheckpointSpec, RsFlowPlan},
    status::{RsCheckpointOutcome, RsGateError, RsJudgeAuthority, RsStageStatus},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsArtifactDigest {
    pub uri: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsActivityEntry {
    pub description: String,
    pub performed_by: String,
    pub occurred_at: String,
    pub artifact_uris: Vec<String>,
    pub artifacts_changed: bool,
    pub artifact_digests: Vec<RsArtifactDigest>,
    pub removed_artifact_uris: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsCriterionVerdict {
    pub criterion_index: u32,
    pub outcome: RsCheckpointOutcome,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsRuleCandidate {
    pub stage_id: String,
    pub suggested_rule_id: String,
    pub condition: String,
    pub counterexample_hint: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Upper bound on serialized JSON bytes for `RsJudgeVerdict::payload`.
pub const MAX_VERDICT_PAYLOAD_BYTES: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsJudgeVerdict {
    pub authority: RsJudgeAuthority,
    pub identity: String,
    pub outcome: RsCheckpointOutcome,
    pub rationale: String,
    pub artifact_snapshot_digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criterion_verdicts: Vec<RsCriterionVerdict>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub out_of_scope_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crystallize_candidates: Vec<RsRuleCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_lane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_return_stage: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub arbiter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsReturnContext {
    pub from_stage_id: String,
    pub from_visit_index: u32,
    pub failed_checkpoint_ids: Vec<String>,
    pub reasons: Vec<String>,
    pub occurred_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsAssessmentEntry {
    pub checkpoint_id: String,
    pub evaluated_revision: u32,
    pub evaluated_snapshot_digest: String,
    pub outcome: RsCheckpointOutcome,
    pub judged_by: RsJudgeAuthority,
    pub assessor: String,
    pub rationale: String,
    pub evidence_uris: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub judge_verdicts: Vec<RsJudgeVerdict>,
}

impl RsAssessmentEntry {
    pub fn unevaluated(
        id: String,
        revision: u32,
        digest: String,
        error: RsGateError,
        authority: RsJudgeAuthority,
    ) -> Self {
        Self {
            checkpoint_id: id,
            evaluated_revision: revision,
            evaluated_snapshot_digest: digest,
            outcome: RsCheckpointOutcome::Unevaluated,
            judged_by: authority,
            assessor: "unavailable".into(),
            rationale: format!("{error:?}"),
            evidence_uris: vec![],
            judge_verdicts: vec![],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsStageVisit {
    stage_id: String,
    visit_index: u32,
    pub(crate) status: RsStageStatus,
    pub(crate) artifact_revision: u32,
    pub(crate) artifact_snapshot_digest: String,
    pub(crate) artifact_digests: Vec<RsArtifactDigest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) artifact_snapshots: BTreeMap<String, String>,
    activities: Vec<RsActivityEntry>,
    assessments: Vec<RsAssessmentEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) returned_from: Option<RsReturnContext>,
}

/// Canonical snapshot: sorted URI, NUL, lowercase SHA-256, LF.
pub fn snapshot_digest(artifacts: &[RsArtifactDigest]) -> String {
    let mut entries: Vec<_> = artifacts.iter().collect();
    entries.sort_by(|a, b| a.uri.cmp(&b.uri));
    let mut bytes = Vec::new();
    for artifact in entries {
        bytes.extend_from_slice(artifact.uri.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(artifact.sha256.as_bytes());
        bytes.push(b'\n');
    }
    sha256_bytes(&bytes)
}

pub fn hash_artifact(uri: &str) -> Result<RsArtifactDigest, String> {
    if !valid_relative_path(uri) {
        return Err(format!("invalid artifact URI: {uri}"));
    }
    let bytes = fs::read(uri).map_err(|e| format!("unreadable artifact {uri}: {e}"))?;
    Ok(RsArtifactDigest {
        uri: uri.to_owned(),
        sha256: sha256_bytes(&bytes),
    })
}

impl RsStageVisit {
    pub(crate) fn pending(stage_id: String, visit_index: u32) -> Self {
        Self {
            stage_id,
            visit_index,
            status: RsStageStatus::Pending,
            artifact_revision: 0,
            artifact_snapshot_digest: sha256_bytes(&[]),
            artifact_digests: vec![],
            artifact_snapshots: BTreeMap::new(),
            activities: vec![],
            assessments: vec![],
            returned_from: None,
        }
    }
    pub(crate) fn returned(stage_id: String, visit_index: u32, context: RsReturnContext) -> Self {
        let mut visit = Self::pending(stage_id, visit_index);
        visit.status = RsStageStatus::Active;
        visit.returned_from = Some(context);
        visit
    }
    pub fn returned_from(&self) -> Option<&RsReturnContext> {
        self.returned_from.as_ref()
    }
    pub fn stage_id(&self) -> &str {
        &self.stage_id
    }
    pub fn visit_index(&self) -> u32 {
        self.visit_index
    }
    pub fn status(&self) -> RsStageStatus {
        self.status
    }
    pub fn artifact_revision(&self) -> u32 {
        self.artifact_revision
    }
    pub fn artifact_snapshot_digest(&self) -> &str {
        &self.artifact_snapshot_digest
    }
    pub fn artifact_digests(&self) -> &[RsArtifactDigest] {
        &self.artifact_digests
    }
    /// Completed and rejected visits retain their assessed bytes independently of live sources.
    pub fn retained_artifact_uri<'a>(&'a self, uri: &'a str) -> &'a str {
        if matches!(
            self.status,
            RsStageStatus::Completed | RsStageStatus::Rejected
        ) {
            self.artifact_snapshots
                .get(uri)
                .map(String::as_str)
                .unwrap_or(uri)
        } else {
            uri
        }
    }
    pub fn artifact_snapshots(&self) -> &BTreeMap<String, String> {
        &self.artifact_snapshots
    }
    pub fn activities(&self) -> &[RsActivityEntry] {
        &self.activities
    }
    pub fn assessments(&self) -> &[RsAssessmentEntry] {
        &self.assessments
    }
    pub fn evidence_uris(&self) -> Vec<String> {
        let mut uris: Vec<String> = self
            .artifact_digests
            .iter()
            .map(|a| a.uri.clone())
            .collect();
        for assessment in &self.assessments {
            if assessment.evaluated_revision == self.artifact_revision
                && assessment.evaluated_snapshot_digest == self.artifact_snapshot_digest
            {
                uris.extend(assessment.evidence_uris.iter().cloned());
            }
        }
        uris.sort();
        uris.dedup();
        uris
    }
    pub fn artifact_diagnostics(&self) -> Vec<String> {
        let mut failures = vec![];
        if snapshot_digest(&self.artifact_digests) != self.artifact_snapshot_digest {
            failures.push(format!(
                "{}[{}]: artifact snapshot digest is inconsistent",
                self.stage_id, self.visit_index
            ));
        }
        let mut uris = HashSet::new();
        for artifact in &self.artifact_digests {
            let retained = self.retained_artifact_uri(&artifact.uri);
            let prefix = format!(
                "{}[{}] artifact {} (retained at {})",
                self.stage_id, self.visit_index, artifact.uri, retained
            );
            if !uris.insert(&artifact.uri)
                || !valid_relative_path(&artifact.uri)
                || !valid_digest(&artifact.sha256)
            {
                failures.push(format!("{prefix}: invalid or duplicate digest"));
            } else {
                match hash_artifact(retained) {
                    Ok(actual) if actual.sha256 == artifact.sha256 => (),
                    Ok(actual) => failures.push(format!(
                        "{prefix}: expected {}, found {}",
                        artifact.sha256, actual.sha256
                    )),
                    Err(error) => failures.push(format!("{prefix}: {error}")),
                }
            }
        }
        failures
    }
    pub fn verify_artifacts(&self) -> bool {
        self.artifact_diagnostics().is_empty()
    }
    pub(crate) fn verify_passed_evidence(&self) -> bool {
        self.assessments
            .iter()
            .filter(|assessment| assessment.outcome == RsCheckpointOutcome::Passed)
            .all(|assessment| {
                !assessment.evidence_uris.is_empty()
                    && assessment.evidence_uris.iter().all(|uri| {
                        valid_relative_path(uri)
                            && Path::new(self.retained_artifact_uri(uri)).is_file()
                    })
            })
    }
    pub(crate) fn record_activity(&mut self, activity: RsActivityEntry) -> bool {
        let changed = activity.artifacts_changed;
        if changed {
            let mut map: BTreeMap<String, String> = self
                .artifact_digests
                .iter()
                .map(|a| (a.uri.clone(), a.sha256.clone()))
                .collect();
            for uri in &activity.removed_artifact_uris {
                map.remove(uri);
            }
            for digest in &activity.artifact_digests {
                map.insert(digest.uri.clone(), digest.sha256.clone());
            }
            self.artifact_digests = map
                .into_iter()
                .map(|(uri, sha256)| RsArtifactDigest { uri, sha256 })
                .collect();
            self.artifact_snapshot_digest = snapshot_digest(&self.artifact_digests);
            self.artifact_revision += 1;
        }
        self.activities.push(activity);
        changed
    }
    pub(crate) fn append_assessment(&mut self, assessment: RsAssessmentEntry) {
        debug_assert_eq!(assessment.evaluated_revision, self.artifact_revision);
        debug_assert_eq!(
            assessment.evaluated_snapshot_digest,
            self.artifact_snapshot_digest
        );
        self.assessments.push(assessment);
    }
    pub fn completion_authorized_for(&self, required: &[&RsCheckpointSpec]) -> bool {
        if required.is_empty() {
            return false;
        }
        let latest: HashMap<&str, &RsAssessmentEntry> = self
            .assessments
            .iter()
            .map(|a| (a.checkpoint_id.as_str(), a))
            .collect();
        required.iter().all(|gate| {
            latest.get(gate.checkpoint_id.as_str()).is_some_and(|a| {
                a.outcome == RsCheckpointOutcome::Passed
                    && a.evaluated_revision == self.artifact_revision
                    && a.evaluated_snapshot_digest == self.artifact_snapshot_digest
            })
        })
    }
    pub fn completion_authorized(&self, plan: &RsFlowPlan) -> bool {
        let required = plan.checkpoints_of(&self.stage_id);
        self.completion_authorized_for(&required)
    }
}

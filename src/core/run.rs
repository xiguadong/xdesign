use super::{
    gate::evaluate_checkpoint_with_visits,
    plan::{valid_relative_path, RsCheckpointSpec, RsFlowPlan},
    ports::{RsCheckCommand, RsJudge},
    record::{RsActivityEntry, RsAssessmentEntry, RsReturnContext, RsStageVisit},
    status::{
        RsAdvanceOutcome, RsCheckKind, RsCheckpointOutcome, RsFlowStatus, RsGateError,
        RsJudgeAuthority, RsStageStatus,
    },
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let time_of_day = secs.rem_euclid(86_400);
    let hour = time_of_day / 3_600;
    let minute = (time_of_day % 3_600) / 60;
    let second = time_of_day % 60;
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub struct RsFlowRun {
    pub(crate) run_id: String,
    pub(crate) plan_id: String,
    pub(crate) plan_uri: String,
    pub(crate) plan_sha256: String,
    pub(crate) wish_model_uri: String,
    pub(crate) run_record_uri: String,
    pub(crate) plan: RsFlowPlan,
    pub(crate) status: RsFlowStatus,
    pub(crate) visits: Vec<RsStageVisit>,
    pub(crate) current_visit: usize,
    pub(crate) check: Box<dyn RsCheckCommand>,
    pub(crate) judgment: Box<dyn RsJudge>,
    pub(crate) persistence_error: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) artifact_snapshot_directory: Option<String>,
}

#[derive(Serialize)]
struct RunRecord<'a> {
    run_id: &'a str,
    execution_type: &'static str,
    plan_id: &'a str,
    plan_uri: &'a str,
    plan_sha256: &'a str,
    wish_model_uri: &'a str,
    status: RsFlowStatus,
    current_visit: usize,
    visits: &'a [RsStageVisit],
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_snapshot_directory: &'a Option<String>,
}

impl RsFlowRun {
    /// Opt in before any work. Legacy records keep workspace-bound verification.
    pub fn retain_completed_artifacts(&mut self, directory: String) -> Result<(), String> {
        if !valid_relative_path(&directory)
            || self.visits.iter().any(|v| !v.activities().is_empty())
        {
            return Err("artifact retention must be configured before recording work".into());
        }
        self.artifact_snapshot_directory = Some(directory);
        Ok(())
    }
    pub fn artifact_snapshot_directory(&self) -> Option<&str> {
        self.artifact_snapshot_directory.as_deref()
    }
    fn retain_current_artifacts(&mut self) -> Result<(), String> {
        let Some(directory) = &self.artifact_snapshot_directory else {
            return Ok(());
        };
        // No links in the retention namespace, including existing ancestors.
        let mut prefix = std::path::PathBuf::new();
        for part in Path::new(directory).components() {
            prefix.push(part);
            match fs::symlink_metadata(&prefix) {
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                    return Err(format!(
                        "unsafe artifact retention directory: {}",
                        prefix.display()
                    ))
                }
                Ok(_) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&prefix).map_err(|e| e.to_string())?
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        let mut snapshots = std::collections::BTreeMap::new();
        for artifact in self.current().artifact_digests() {
            let bytes = fs::read(&artifact.uri).map_err(|e| e.to_string())?;
            if super::plan::sha256_bytes(&bytes) != artifact.sha256 {
                return Err(format!(
                    "artifact drifted before retention: {}",
                    artifact.uri
                ));
            }
            let uri = format!("{directory}/{}", artifact.sha256);
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&uri)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    file.write_all(&bytes).map_err(|e| e.to_string())?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(&uri).map_err(|e| e.to_string())?;
                    if !metadata.is_file()
                        || metadata.file_type().is_symlink()
                        || fs::read(&uri).map_err(|e| e.to_string())? != bytes
                    {
                        return Err(format!(
                            "retained artifact conflicts with assessed bytes: {uri}"
                        ));
                    }
                }
                Err(error) => return Err(error.to_string()),
            }
            snapshots.insert(artifact.uri.clone(), uri);
        }
        self.visits[self.current_visit].artifact_snapshots = snapshots;
        Ok(())
    }
    pub fn status(&self) -> RsFlowStatus {
        self.status
    }
    pub fn current(&self) -> &RsStageVisit {
        &self.visits[self.current_visit]
    }
    pub fn visits(&self) -> &[RsStageVisit] {
        &self.visits
    }
    pub fn plan(&self) -> &RsFlowPlan {
        &self.plan
    }
    pub fn run_id(&self) -> &str {
        &self.run_id
    }
    pub fn run_record_uri(&self) -> &str {
        &self.run_record_uri
    }
    pub fn current_visit_index(&self) -> usize {
        self.current_visit
    }
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
    pub fn set_judge(&mut self, judge: Box<dyn RsJudge>) {
        self.judgment = judge;
    }

    /// Writes the re-readable JSON snapshot used as each checker invocation's input.
    pub fn write_record(&self) -> Result<(), String> {
        if !valid_relative_path(&self.run_record_uri) {
            return Err("invalid record URI".into());
        }
        let record = RunRecord {
            run_id: &self.run_id,
            execution_type: "FlowRun",
            plan_id: &self.plan_id,
            plan_uri: &self.plan_uri,
            plan_sha256: &self.plan_sha256,
            wish_model_uri: &self.wish_model_uri,
            status: self.status,
            current_visit: self.current_visit,
            visits: &self.visits,
            artifact_snapshot_directory: &self.artifact_snapshot_directory,
        };
        let bytes = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
        if let Some(parent) = Path::new(&self.run_record_uri).parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let temporary = format!("{}.{}.tmp", self.run_record_uri, uuid::Uuid::new_v4());
        fs::write(&temporary, bytes).map_err(|e| e.to_string())?;
        fs::rename(&temporary, &self.run_record_uri).map_err(|e| e.to_string())
    }

    fn persist(&mut self) -> bool {
        match self.write_record() {
            Ok(()) => {
                self.persistence_error = false;
                self.last_error = None;
                true
            }
            Err(error) => {
                self.persistence_error = true;
                self.last_error = Some(error);
                false
            }
        }
    }

    pub fn record_activity(&mut self, activity: RsActivityEntry) -> Result<(), String> {
        if self.status == RsFlowStatus::Completed {
            return Err("completed run must be reopened first".into());
        }
        if activity.description.trim().is_empty()
            || activity.performed_by.trim().is_empty()
            || activity.occurred_at.trim().is_empty()
        {
            return Err("activity description, actor, and time are required".into());
        }
        if !activity.artifacts_changed
            && (!activity.artifact_digests.is_empty() || !activity.removed_artifact_uris.is_empty())
            || activity.artifacts_changed
                && activity.artifact_digests.is_empty()
                && activity.removed_artifact_uris.is_empty()
        {
            return Err(
                "artifact change declaration disagrees with its digest/removal list".into(),
            );
        }
        let mut updated = HashSet::new();
        for digest in &activity.artifact_digests {
            if !updated.insert(digest.uri.as_str())
                || !valid_relative_path(&digest.uri)
                || super::record::hash_artifact(&digest.uri)
                    .map(|d| d.sha256 != digest.sha256)
                    .unwrap_or(true)
            {
                return Err(format!("invalid or stale digest for {}", digest.uri));
            }
        }
        let prior: HashSet<_> = self
            .current()
            .artifact_digests()
            .iter()
            .map(|d| d.uri.as_str())
            .collect();
        let mut removed = HashSet::new();
        for uri in &activity.removed_artifact_uris {
            if !removed.insert(uri.as_str())
                || !prior.contains(uri.as_str())
                || updated.contains(uri.as_str())
            {
                return Err(format!("invalid artifact removal: {uri}"));
            }
        }
        let mut named = HashSet::new();
        for uri in &activity.artifact_uris {
            if !valid_relative_path(uri) || !named.insert(uri.as_str()) {
                return Err(format!("invalid or duplicate activity artifact URI: {uri}"));
            }
        }
        if activity.artifacts_changed {
            let changed: HashSet<_> = updated.union(&removed).copied().collect();
            if named != changed {
                return Err(
                    "activity artifact URIs must match updated and removed artifacts".into(),
                );
            }
        } else if activity
            .artifact_uris
            .iter()
            .any(|uri| !Path::new(uri).is_file())
        {
            return Err("unchanged activity names a missing artifact".into());
        }
        if activity.artifacts_changed && self.current().artifact_revision() == u32::MAX {
            return Err("artifact revision exhausted".into());
        }
        self.visits[self.current_visit].record_activity(activity);
        if self.status == RsFlowStatus::Blocked {
            self.status = RsFlowStatus::Active;
            self.visits[self.current_visit].status = RsStageStatus::Active;
        }
        if self.persist() {
            Ok(())
        } else {
            Err(self
                .last_error
                .clone()
                .unwrap_or_else(|| "record persistence failed".into()))
        }
    }

    pub fn upstream_design_drift(&self) -> Vec<String> {
        let required_upstream: &[&str] = match (self.plan_id.as_str(), self.current().stage_id()) {
            ("designedDevFlow", "implement" | "rule_check" | "goal_review") => &["design"],
            ("designedDevFlowV2", "arch_design") => &["requirements"],
            ("designedDevFlowV2", "detail_design") => &["requirements", "arch_design"],
            ("designedDevFlowV2", "implement" | "rule_check" | "goal_review") => {
                &["requirements", "arch_design", "detail_design"]
            }
            _ => return vec![],
        };
        let mut drift = Vec::new();
        for &upstream_stage in required_upstream {
            let Some(upstream_visit) = self
                .visits
                .iter()
                .enumerate()
                .filter(|(idx, v)| {
                    *idx != self.current_visit
                        && v.stage_id() == upstream_stage
                        && v.status() == RsStageStatus::Completed
                })
                .max_by_key(|(_, v)| v.visit_index())
                .map(|(_, v)| v)
            else {
                drift.push(format!("no completed upstream {upstream_stage} visit found"));
                continue;
            };
            for artifact in upstream_visit.artifact_digests() {
                match super::record::hash_artifact(&artifact.uri) {
                    Ok(actual) if actual.sha256 == artifact.sha256 => {}
                    Ok(actual) => drift.push(format!(
                        "{} changed since {}[{}] approval (expected {}, found {})",
                        artifact.uri,
                        upstream_stage,
                        upstream_visit.visit_index(),
                        artifact.sha256,
                        actual.sha256
                    )),
                    Err(err) => drift.push(format!(
                        "{} missing or unreadable since {}[{}] approval ({err})",
                        artifact.uri,
                        upstream_stage,
                        upstream_visit.visit_index()
                    )),
                }
            }
        }
        drift
    }

    /// Returns true when a rolled-back design/requirements re-entry visit only
    /// needs syntactic checks because an earlier visit of that same stage
    /// already passed full review in this run AND its artifact snapshot has
    /// not changed since that approved visit. Any edit requires semantic re-review.
    pub(crate) fn is_syntactic_only_design_reentry(
        plan: &RsFlowPlan,
        visits: &[RsStageVisit],
        visit: &RsStageVisit,
    ) -> bool {
        let reentry_stage = match plan.plan_id.as_str() {
            "designedDevFlow" => visit.stage_id() == "design",
            "designedDevFlowV2" => matches!(
                visit.stage_id(),
                "requirements" | "arch_design" | "detail_design"
            ),
            _ => false,
        };
        if !reentry_stage || visit.returned_from().is_none() {
            return false;
        }
        let Some(prev_visit) = visits
            .iter()
            .filter(|v| {
                v.stage_id() == visit.stage_id()
                    && v.visit_index() < visit.visit_index()
                    && v.status() == RsStageStatus::Completed
            })
            .max_by_key(|v| v.visit_index())
        else {
            return false;
        };
        if visit.artifact_digests().is_empty() {
            return true;
        }
        visit.artifact_snapshot_digest() == prev_visit.artifact_snapshot_digest()
    }

    pub(crate) fn checkpoints_for_visit<'a>(
        plan: &'a RsFlowPlan,
        visits: &[RsStageVisit],
        visit: &RsStageVisit,
    ) -> Vec<&'a RsCheckpointSpec> {
        let all = plan.checkpoints_of(visit.stage_id());
        if Self::is_syntactic_only_design_reentry(plan, visits, visit) {
            all.into_iter()
                .filter(|g| {
                    g.kind == RsCheckKind::Syntactic
                        || visit.assessments().iter().any(|a| {
                            a.checkpoint_id == g.checkpoint_id
                                && a.evaluated_revision == visit.artifact_revision()
                                && a.evaluated_snapshot_digest == visit.artifact_snapshot_digest()
                                && a.judge_verdicts.iter().any(|v| {
                                    v.authority == RsJudgeAuthority::Human
                                        && v.outcome == RsCheckpointOutcome::Failed
                                        && v.payload_schema.as_deref()
                                            == Some("xdesign.human_signoff.v1")
                                        && v.payload
                                            .as_ref()
                                            .and_then(|p| p.get("decision"))
                                            .and_then(serde_json::Value::as_str)
                                            == Some("target_blocked")
                                })
                        })
                })
                .collect()
        } else {
            all
        }
    }

    pub fn is_design_reentry_syntactic_only(&self) -> bool {
        Self::is_syntactic_only_design_reentry(&self.plan, &self.visits, self.current())
    }

    pub fn active_checkpoints_for_current(&self) -> Vec<&RsCheckpointSpec> {
        Self::checkpoints_for_visit(&self.plan, &self.visits, self.current())
    }

    pub fn evaluate_gates(&mut self) -> Vec<RsAssessmentEntry> {
        self.evaluate_filtered_gates(None)
    }

    pub fn evaluate_syntactic_gates(&mut self) -> Vec<RsAssessmentEntry> {
        self.evaluate_filtered_gates(Some(RsCheckKind::Syntactic))
    }

    pub fn evaluate_semantic_gates(&mut self) -> Vec<RsAssessmentEntry> {
        self.evaluate_filtered_gates(Some(RsCheckKind::Semantic))
    }

    fn evaluate_filtered_gates(&mut self, kind_filter: Option<RsCheckKind>) -> Vec<RsAssessmentEntry> {
        if self.status == RsFlowStatus::Completed {
            return vec![];
        }
        let mut gates: Vec<_> = self
            .active_checkpoints_for_current()
            .into_iter()
            .filter(|g| kind_filter.is_none_or(|k| g.kind == k))
            .cloned()
            .collect();
        if kind_filter != Some(RsCheckKind::Syntactic) {
            let cur_visit = self.current();
            let all_stage_gates = self.plan.checkpoints_of(cur_visit.stage_id());
            for g in all_stage_gates {
                if g.kind == RsCheckKind::Semantic
                    && g.human_may_judge
                    && !gates.iter().any(|e| e.checkpoint_id == g.checkpoint_id)
                {
                    if let Some(verdicts) =
                        self.judgment
                            .review_checkpoint(&g.checkpoint_id, &g.criteria, &[])
                    {
                        if verdicts
                            .iter()
                            .any(|v| v.authority == RsJudgeAuthority::Human)
                        {
                            gates.push(g.clone());
                        }
                    }
                }
            }
        }
        let drift = self.upstream_design_drift();
        if !drift.is_empty() {
            let visit = self.current().clone();
            let reason = format!("WorkspaceDrift: {}", drift.join("; "));
            let mut out = Vec::new();
            for spec in gates {
                let authority = if spec.kind == RsCheckKind::Syntactic {
                    RsJudgeAuthority::Script
                } else if spec.human_may_judge && !spec.agent_may_judge {
                    RsJudgeAuthority::Human
                } else {
                    self.judgment.authority()
                };
                let entry = RsAssessmentEntry {
                    checkpoint_id: spec.checkpoint_id.clone(),
                    evaluated_revision: visit.artifact_revision(),
                    evaluated_snapshot_digest: visit.artifact_snapshot_digest().to_owned(),
                    outcome: RsCheckpointOutcome::Unevaluated,
                    judged_by: authority,
                    assessor: "unavailable".into(),
                    rationale: reason.clone(),
                    evidence_uris: vec![],
                    judge_verdicts: vec![],
                };
                self.visits[self.current_visit].append_assessment(entry.clone());
                out.push(entry);
            }
            self.status = RsFlowStatus::Blocked;
            self.visits[self.current_visit].status = RsStageStatus::Blocked;
            let _ = self.persist();
            return out;
        }
        let mut out = vec![];
        for spec in gates {
            // Refresh the snapshot after each gate so the semantic judge can cite the
            // record check report appended earlier in this same verify-stage loop.
            let visit = self.current().clone();
            let all_visits = self.visits.clone();
            let authority = if spec.kind == RsCheckKind::Syntactic {
                RsJudgeAuthority::Script
            } else if spec.human_may_judge && !spec.agent_may_judge {
                RsJudgeAuthority::Human
            } else {
                self.judgment.authority()
            };
            let result = if self.plan.validate().is_err() || !self.persist() {
                Err(RsGateError::CommandFailed)
            } else {
                evaluate_checkpoint_with_visits(
                    &spec,
                    &visit,
                    &all_visits,
                    &self.plan_id,
                    &self.plan_uri,
                    &self.plan_sha256,
                    &self.wish_model_uri,
                    &self.run_record_uri,
                    &*self.check,
                    &*self.judgment,
                )
            };
            let entry = result.unwrap_or_else(|error| {
                RsAssessmentEntry::unevaluated(
                    spec.checkpoint_id.clone(),
                    visit.artifact_revision(),
                    visit.artifact_snapshot_digest().to_owned(),
                    error,
                    authority,
                )
            });
            self.visits[self.current_visit].append_assessment(entry.clone());
            if self.persist() {
                out.push(entry);
            } else {
                let error = RsAssessmentEntry::unevaluated(
                    spec.checkpoint_id.clone(),
                    visit.artifact_revision(),
                    visit.artifact_snapshot_digest().to_owned(),
                    RsGateError::CommandFailed,
                    authority,
                );
                self.visits[self.current_visit].append_assessment(error.clone());
                out.push(error);
            }
        }
        let active = self.active_checkpoints_for_current();
        let authorized = self.current().completion_authorized_for(&active);
        self.status = if authorized {
            RsFlowStatus::Active
        } else {
            RsFlowStatus::Blocked
        };
        self.visits[self.current_visit].status = if authorized {
            RsStageStatus::Active
        } else {
            RsStageStatus::Blocked
        };
        if !self.persist() {
            self.status = RsFlowStatus::Blocked;
            self.visits[self.current_visit].status = RsStageStatus::Blocked;
            for entry in &mut out {
                let error = RsAssessmentEntry::unevaluated(
                    entry.checkpoint_id.clone(),
                    entry.evaluated_revision,
                    entry.evaluated_snapshot_digest.clone(),
                    RsGateError::CommandFailed,
                    entry.judged_by,
                );
                self.visits[self.current_visit].append_assessment(error.clone());
                *entry = error;
            }
        }
        out
    }

    fn passed_evidence_retained(&self) -> bool {
        self.visits.iter().enumerate().all(|(index, visit)| {
            (index != self.current_visit && visit.status() != RsStageStatus::Completed)
                || visit.verify_passed_evidence()
        })
    }

    fn visited_artifacts_match(&self) -> bool {
        let mut latest_by_stage: HashMap<&str, usize> = HashMap::new();
        for (idx, visit) in self.visits.iter().enumerate() {
            if matches!(
                visit.status(),
                RsStageStatus::Completed | RsStageStatus::Active | RsStageStatus::Blocked | RsStageStatus::Rejected
            ) {
                latest_by_stage.insert(visit.stage_id(), idx);
            }
        }
        let has_rollback = self
            .visits
            .iter()
            .any(|v| v.status() == RsStageStatus::Rejected || v.returned_from().is_some());
        self.visits.iter().enumerate().all(|(index, visit)| {
            if index == self.current_visit {
                return visit.verify_artifacts();
            }
            if visit.status() != RsStageStatus::Completed {
                return true;
            }
            // In workspace-bound runs (no snapshot retention), a superseded
            // completed visit's live files are expected to have changed once a
            // rollback re-entered that stage.
            if has_rollback
                && visit.artifact_snapshots().is_empty()
                && latest_by_stage.get(visit.stage_id()).copied() != Some(index)
            {
                return true;
            }
            visit.verify_artifacts()
        })
    }

    fn remain_blocked(&mut self) -> RsAdvanceOutcome {
        self.status = RsFlowStatus::Blocked;
        self.visits[self.current_visit].artifact_snapshots.clear();
        self.visits[self.current_visit].status = RsStageStatus::Blocked;
        self.persist();
        RsAdvanceOutcome::RemainBlocked
    }

    pub fn advance(&mut self) -> RsAdvanceOutcome {
        if self.status == RsFlowStatus::Completed {
            let active = self.active_checkpoints_for_current();
            if self.plan.validate().is_err()
                || !self.visited_artifacts_match()
                || !self.current().completion_authorized_for(&active)
                || !self.passed_evidence_retained()
            {
                return self.remain_blocked();
            }
            return RsAdvanceOutcome::CompleteRun;
        }
        if self.persistence_error && !self.persist() {
            return self.remain_blocked();
        }
        if !self.upstream_design_drift().is_empty() {
            return self.remain_blocked();
        }
        let active = self.active_checkpoints_for_current();
        let plan_valid = self.plan.validate().is_ok();
        let artifacts_match = self.visited_artifacts_match();
        let authorized = self.current().completion_authorized_for(&active);
        let evidence_ok = self.passed_evidence_retained();
        if plan_valid && artifacts_match && authorized && evidence_ok {
            let old_visits = self.visits.clone();
            let old_index = self.current_visit;
            let old_status = self.status;
            if let Err(error) = self.retain_current_artifacts() {
                let outcome = self.remain_blocked();
                self.last_error = Some(error);
                return outcome;
            }
            let stage = self.current().stage_id().to_owned();
            if self.plan.stage(&stage).is_some_and(|s| s.completes_flow) {
                self.status = RsFlowStatus::Completed;
                self.visits[self.current_visit].status = RsStageStatus::Completed;
                if self.persist() {
                    return RsAdvanceOutcome::CompleteRun;
                }
                self.visits = old_visits;
                self.current_visit = old_index;
                self.status = old_status;
                return self.remain_blocked();
            }
            let Some(next_stage) = self.plan.next_stage(&stage).map(|s| s.stage_id.clone()) else {
                return self.remain_blocked();
            };
            let target_index = if let Some(index) = self
                .visits
                .iter()
                .position(|v| v.stage_id() == next_stage && v.status() == RsStageStatus::Pending)
            {
                index
            } else {
                let next_visit_index = self
                    .visits
                    .iter()
                    .filter(|v| v.stage_id() == next_stage)
                    .map(|v| v.visit_index())
                    .max()
                    .map_or(0, |m| m + 1);
                self.visits
                    .push(RsStageVisit::pending(next_stage, next_visit_index));
                self.visits.len() - 1
            };
            self.visits[self.current_visit].status = RsStageStatus::Completed;
            self.current_visit = target_index;
            self.visits[target_index].status = RsStageStatus::Active;
            self.status = RsFlowStatus::Active;
            if self.persist() {
                return RsAdvanceOutcome::EnterNextStage;
            }
            self.visits = old_visits;
            self.current_visit = old_index;
            self.status = old_status;
            return self.remain_blocked();
        }

        // Automatic rollback only when at least one required checkpoint is
        // explicitly Failed at the current revision/snapshot AND either the
        // stage declares `on_reject_stage_id` or a failed verdict explicitly
        // requests a strictly upstream `suggested_return_stage`.
        // Human `target_blocked` adjudication halts automatic rollback and keeps
        // the run explicitly blocked for human re-scoping.
        if plan_valid && artifacts_match {
            let stage = self.current().stage_id().to_owned();
            let default_target = self
                .plan
                .stage(&stage)
                .and_then(|s| s.on_reject_stage_id.clone());
            let required = self.plan.checkpoints_of(&stage);
            let visit = self.current();
            let mut latest: HashMap<&str, &RsAssessmentEntry> = HashMap::new();
            for a in visit.assessments() {
                latest.insert(a.checkpoint_id.as_str(), a);
            }
            let mut failed_ids = Vec::new();
            let mut reasons = Vec::new();
            let mut suggested_targets: Vec<String> = Vec::new();
            let mut human_target_blocked = false;
            for gate in required {
                if let Some(entry) = latest.get(gate.checkpoint_id.as_str()) {
                    if entry.evaluated_revision == visit.artifact_revision()
                        && entry.evaluated_snapshot_digest == visit.artifact_snapshot_digest()
                        && entry.outcome == RsCheckpointOutcome::Failed
                    {
                        failed_ids.push(gate.checkpoint_id.clone());
                        reasons.push(format!("{}: {}", gate.checkpoint_id, entry.rationale));
                        for jv in &entry.judge_verdicts {
                            if jv.authority == RsJudgeAuthority::Human
                                && jv.outcome == RsCheckpointOutcome::Failed
                                && jv.payload_schema.as_deref() == Some("xdesign.human_signoff.v1")
                                && jv
                                    .payload
                                    .as_ref()
                                    .and_then(|p| p.get("decision"))
                                    .and_then(|d| d.as_str())
                                    == Some("target_blocked")
                            {
                                human_target_blocked = true;
                            }
                        }
                        let arbiter_failed: Vec<&str> = entry
                            .judge_verdicts
                            .iter()
                            .filter(|jv| jv.arbiter && jv.outcome == RsCheckpointOutcome::Failed)
                            .filter_map(|jv| jv.suggested_return_stage.as_deref())
                            .collect();
                        if !arbiter_failed.is_empty() {
                            for s in arbiter_failed {
                                suggested_targets.push(s.to_owned());
                            }
                        } else {
                            for jv in &entry.judge_verdicts {
                                if jv.outcome == RsCheckpointOutcome::Failed {
                                    if let Some(suggested) = jv.suggested_return_stage.as_deref() {
                                        suggested_targets.push(suggested.to_owned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !failed_ids.is_empty() && !human_target_blocked {
                let current_stage_pos = self
                    .plan
                    .stages
                    .iter()
                    .position(|s| s.stage_id == stage)
                    .unwrap_or(0);
                let valid_suggested_positions: Vec<(usize, String)> = suggested_targets
                    .into_iter()
                    .filter_map(|t| {
                        self.plan
                            .stages
                            .iter()
                            .position(|s| s.stage_id == t)
                            .filter(|&pos| pos < current_stage_pos)
                            .map(|pos| (pos, t))
                    })
                    .collect();
                // Route to the earliest strictly-upstream stage requested by
                // failed verdicts; fall back to `default_target` if declared.
                if let Some(target_stage) = valid_suggested_positions
                    .into_iter()
                    .min_by_key(|(pos, _)| *pos)
                    .map(|(_, id)| id)
                    .or(default_target)
                {
                    let old_visits = self.visits.clone();
                    let old_index = self.current_visit;
                    let old_status = self.status;
                    if let Err(error) = self.retain_current_artifacts() {
                        let outcome = self.remain_blocked();
                        self.last_error = Some(error);
                        return outcome;
                    }
                    let from_visit_index = self.visits[old_index].visit_index();
                    self.visits[old_index].status = RsStageStatus::Rejected;
                    let next_visit_index = self
                        .visits
                        .iter()
                        .filter(|v| v.stage_id() == target_stage)
                        .map(|v| v.visit_index())
                        .max()
                        .map_or(0, |m| m + 1);
                    let context = RsReturnContext {
                        from_stage_id: stage,
                        from_visit_index,
                        failed_checkpoint_ids: failed_ids,
                        reasons,
                        occurred_at: utc_now_rfc3339(),
                    };
                    self.visits
                        .push(RsStageVisit::returned(target_stage, next_visit_index, context));
                    self.current_visit = self.visits.len() - 1;
                    self.status = RsFlowStatus::Active;
                    if self.persist() {
                        return RsAdvanceOutcome::ReturnToStage;
                    }
                    self.visits = old_visits;
                    self.current_visit = old_index;
                    self.status = old_status;
                    return self.remain_blocked();
                }
            }
        }

        self.remain_blocked()
    }

    /// Update the active run's frozen plan during a validated `checkpoint sync`.
    /// When `return_to` is provided, marks the current visit `Rejected` and
    /// appends a new `Active` visit on the upstream stage whose rules grew.
    pub fn sync_plan(
        &mut self,
        new_plan: RsFlowPlan,
        return_to: Option<(String, Vec<String>, Vec<String>)>,
    ) -> Result<bool, String> {
        if self.status == RsFlowStatus::Completed {
            return Err("cannot sync checkpoints on a completed run".into());
        }
        if new_plan.plan_id != self.plan_id || new_plan.plan_uri != self.plan_uri {
            return Err("synced plan does not match run plan_id or plan_uri".into());
        }
        let mut returned = false;
        if let Some((target_stage, checkpoint_ids, reasons)) = return_to {
            if new_plan.stage(&target_stage).is_none() {
                return Err(format!("unknown sync return stage: {target_stage}"));
            }
            self.retain_current_artifacts()?;
            let from_stage_id = self.current().stage_id().to_owned();
            let from_visit_index = self.current().visit_index();
            self.visits[self.current_visit].status = RsStageStatus::Rejected;
            let next_visit_index = self
                .visits
                .iter()
                .filter(|v| v.stage_id() == target_stage)
                .map(|v| v.visit_index())
                .max()
                .map_or(0, |m| m + 1);
            let context = RsReturnContext {
                from_stage_id,
                from_visit_index,
                failed_checkpoint_ids: checkpoint_ids,
                reasons,
                occurred_at: utc_now_rfc3339(),
            };
            self.visits
                .push(RsStageVisit::returned(target_stage, next_visit_index, context));
            self.current_visit = self.visits.len() - 1;
            self.status = RsFlowStatus::Active;
            returned = true;
        }
        self.plan_sha256 = new_plan.plan_sha256.clone();
        self.plan = new_plan;
        self.write_record()?;
        Ok(returned)
    }

    pub fn reopen_stage(&mut self, stage_id: &str) -> bool {
        if self.status != RsFlowStatus::Completed
            || self.plan.stage(stage_id).is_none_or(|s| !s.completes_flow)
        {
            return false;
        }
        let Some(previous) = self.visits.iter().rev().find(|v| v.stage_id() == stage_id) else {
            return false;
        };
        let mut new_visit = RsStageVisit::pending(stage_id.to_owned(), previous.visit_index() + 1);
        new_visit.status = RsStageStatus::Active;
        self.visits.push(new_visit);
        self.current_visit = self.visits.len() - 1;
        self.status = RsFlowStatus::Active;
        if self.persist() {
            true
        } else {
            self.visits.pop();
            self.current_visit -= 1;
            self.status = RsFlowStatus::Completed;
            false
        }
    }
}

use super::store::{artifact_path, read_file};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, path::Path};
use xdesign::core::{hash_artifact, snapshot_digest, RsArtifactDigest, RsFlowPlan, RsStageVisit};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkDefinition {
    pub schema_version: u32,
    pub flow_id: String,
    pub stages: Vec<StageWork>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageWork {
    pub stage_id: String,
    pub goal: String,
    pub instructions: String,
    pub inputs: Vec<String>,
    pub expected_outputs: Vec<String>,
    pub frozen_paths: Vec<String>,
}

pub struct Collection {
    pub artifacts: Vec<RsArtifactDigest>,
    pub snapshot: String,
    pub diagnostics: Vec<String>,
}

fn stage(id: &str, goal: &str, instructions: &str, output: &str) -> StageWork {
    StageWork {
        stage_id: id.into(),
        goal: goal.into(),
        instructions: instructions.into(),
        inputs: vec!["wish:model".into()],
        expected_outputs: vec![output.into()],
        frozen_paths: vec![],
    }
}

fn templates(flow: &str) -> Result<Vec<StageWork>, String> {
    let verify = stage("verify", "Demonstrate that the implementation satisfies the requirements.",
        "Run the planned tests, retain verification evidence and supply a permitted semantic judgment.", "result:artifacts");
    match flow {
        "simple-flow" => Ok(vec![
            stage("requirements", "Define requirements and their rationale.",
                "State the requirements, rationale and satisfaction relationships in the project model.", "checker:simpleRequirementsCheck"),
            stage("design", "Design the solution and its verification.",
                "Update the SysML design, API contracts and documentation; keep model views and checker declarations consistent.", "checker:simpleDesignCheck"),
            stage("implement", "Implement the reviewed design.",
                "Implement the source and tests required by the design; retain source artifacts for checking.", "source:src"),
            verify,
        ]),
        "wish-verify" => Ok(vec![stage("wish", "Record the wish and the artifacts that answer it.",
            "Record the requested outcome and its answering artifacts, then supply a permitted semantic judgment.", "wish:model"), verify]),
        "dev-flow" => Ok(vec![
            stage("design", "Design and freeze the goal-scoped specification.",
                "Update the design documents, model, and goal manifest; pass syntactic, format, and 3/3 independent clean-room semantic reviews.", "dev-flow:artifacts"),
            stage("implement", "Implement the frozen design.",
                "Implement the approved design without modifying upstream design artifacts; verify clean worktree, build, and tests.", "dev-flow:artifacts"),
            stage("rule_check", "Verify syntactic rules and design fidelity.",
                "Run full syntactic checks, format preflight, and 3/3 independent semantic reviews; any explicit failure returns to design.", "dev-flow:artifacts"),
            stage("goal_review", "Review goal achievement and obtain human release approval.",
                "Verify full evidence chain, pass the 4/4 independent goal panel, and obtain human release sign-off; any explicit failure returns to design.", "dev-flow:artifacts"),
        ]),
        "dev-flow-v2" => Ok(vec![
            stage("requirements", "Decompose the goal into verifiable requirements, glossary terms, and external acceptance vectors.",
                "Run stage actions (e.g. `xdesign act <wish> req`) to validate structured requirements, oracles, and independent vectors; pass syntactic checks and bidirectional review to freeze baseline R.", "dev-flow:artifacts"),
            stage("arch_design", "Define L1 module boundaries, unidirectional dependencies, and requirement allocation.",
                "Run stage actions (e.g. `xdesign act <wish> trace`) to record L1 architecture and traceability against frozen requirements R; pass syntactic checks and L1 bidirectional review.", "dev-flow:artifacts"),
            stage("detail_design", "Produce L2 interfaces, invariants, and executable behavior specifications.",
                "Run stage actions (e.g. `xdesign act <wish> gen-design`) to generate and verify interfaces, models, and decision specs; pass syntactic checks and L2 bidirectional review.", "dev-flow:artifacts"),
            stage("implement", "Implement the frozen L2 design without drifting upstream baselines.",
                "Implement against frozen interfaces and run stage actions (e.g. `xdesign act <wish> emit`) for projection, build, and tests; pass upstream freeze checks.", "dev-flow:artifacts"),
            stage("rule_check", "Verify deterministic rules, formal checks, and implementation fidelity.",
                "Run full syntactic rules and dynamic semantic review; explicit failures route back to the owning upstream stage.", "dev-flow:artifacts"),
            stage("goal_review", "Verify full delivery evidence, pass 3/3 goal panel, and obtain human sign-off.",
                "Run `xdesign check`, confirm readiness with `xdesign verify`, and obtain human decision via `xdesign signoff`.", "dev-flow:artifacts"),
        ]),
        _ => Err(format!("unsupported flow: {flow}")),
    }
}

fn has_custom_source_checker(plan: &RsFlowPlan, stage_id: &str) -> bool {
    plan.checkpoints_of(stage_id).into_iter().any(|gate| {
        gate.library.is_some() || gate.checker.as_ref().is_some_and(|c| c.custom.is_some())
    })
}

fn declared_rule_reads(plan: &RsFlowPlan, stage_id: &str) -> Result<Vec<String>, String> {
    let mut paths = BTreeSet::new();
    for gate in plan.checkpoints_of(stage_id) {
        if let Some(checker) = &gate.checker {
            for rule in &checker.rules {
                for uri in &rule.reads {
                    artifact_path(uri)?;
                    paths.insert(uri.clone());
                }
            }
        }
    }
    Ok(paths.into_iter().collect())
}

fn resolve_initial_paths(
    work: &StageWork,
    plan: &RsFlowPlan,
    cargo_toml_exists: bool,
) -> Result<(BTreeSet<String>, bool), String> {
    let custom_source = work.expected_outputs[0] == "source:src"
        && has_custom_source_checker(plan, &work.stage_id);
    if custom_source && work.frozen_paths == ["Cargo.toml"] && !cargo_toml_exists {
        let reads = declared_rule_reads(plan, &work.stage_id)?;
        return Ok((reads.into_iter().collect(), true));
    }
    Ok((work.frozen_paths.iter().cloned().collect(), custom_source))
}

impl WorkDefinition {
    /// Freeze work from the built-in per-stage input selection.
    #[allow(dead_code)]
    pub fn freeze(flow: &str, plan: &RsFlowPlan, wish: &str) -> Result<Self, String> {
        Self::freeze_with_inputs(flow, plan, wish, &std::collections::BTreeMap::new())
    }

    /// Freeze work with caller-supplied inputs for library-bound syntactic
    /// gates. Those `entry.inputs` replace the checker's `--list-inputs`
    /// invocation or default `Cargo.toml` source seed; every other stage keeps
    /// the built-in selection.
    pub fn freeze_with_inputs(
        flow: &str,
        plan: &RsFlowPlan,
        wish: &str,
        library_inputs: &std::collections::BTreeMap<String, Vec<String>>,
    ) -> Result<Self, String> {
        let mut stages = templates(flow)?;
        for work in &mut stages {
            let selector = work.expected_outputs[0].as_str();
            if selector.starts_with("checker:") {
                let checker = plan
                    .checkpoints_of(&work.stage_id)
                    .into_iter()
                    .find_map(|gate| gate.checker.as_ref())
                    .ok_or("work has no fixed checker")?;
                if let Some(inputs) = library_inputs.get(&work.stage_id) {
                    if inputs.is_empty() {
                        return Err(format!(
                            "library checkpoint for {} declares no inputs",
                            work.stage_id
                        ));
                    }
                    for input in inputs {
                        artifact_path(input)?;
                    }
                    work.frozen_paths = inputs.clone();
                    work.frozen_paths.sort();
                } else {
                    let attempt = format!(
                        "{}/discovery/{}",
                        Path::new(&plan.plan_uri).parent().unwrap().display(),
                        uuid::Uuid::new_v4()
                    );
                    let mut command = xdesign::simple_flow::resources::python_command(
                        checker,
                        &attempt,
                        &xdesign::simple_flow::resources::command_map(plan),
                    )?;
                    let output = xdesign::simple_flow::run_command_with_timeout(
                        command.arg("--list-inputs"),
                        xdesign::simple_flow::checker_timeout(),
                    )
                    .map_err(|e| format!("cannot list {} inputs: {e}", checker.checker_id))?;
                    if output.timed_out || !output.success {
                        return Err(format!(
                            "{} --list-inputs failed or exceeded its deadline: {}",
                            checker.command_uri,
                            String::from_utf8_lossy(&output.stderr)
                        ));
                    }
                    work.frozen_paths = serde_json::from_slice(&output.stdout)
                        .map_err(|e| format!("invalid checker input list: {e}"))?;
                    work.frozen_paths.sort();
                }
            } else if selector == "wish:model" {
                work.frozen_paths = vec![wish.into()];
            } else if selector == "source:src" {
                if let Some(inputs) = library_inputs.get(&work.stage_id) {
                    if inputs.is_empty() {
                        return Err(format!(
                            "library checkpoint for {} declares no inputs",
                            work.stage_id
                        ));
                    }
                    for input in inputs {
                        artifact_path(input)?;
                    }
                    work.frozen_paths = inputs.clone();
                    work.frozen_paths.sort();
                } else {
                    work.frozen_paths = vec!["Cargo.toml".into()];
                }
            } else if selector == "dev-flow:artifacts" {
                if let Some(inputs) = library_inputs.get(&work.stage_id) {
                    for input in inputs {
                        artifact_path(input)?;
                    }
                    let dedup: BTreeSet<String> = inputs.iter().cloned().collect();
                    work.frozen_paths = dedup.into_iter().collect();
                } else {
                    work.frozen_paths = vec![];
                }
            }
        }
        let definition = Self {
            schema_version: 1,
            flow_id: flow.into(),
            stages,
        };
        definition.validate(flow, plan, wish)?;
        Ok(definition)
    }

    pub fn validate(&self, flow: &str, plan: &RsFlowPlan, wish: &str) -> Result<(), String> {
        let expected = templates(flow)?;
        if self.schema_version != 1
            || self.flow_id != flow
            || self.stages.len() != expected.len()
            || self.stages.len() != plan.stages.len()
        {
            return Err("unsupported work definition".into());
        }
        for ((work, template), planned) in self.stages.iter().zip(expected).zip(&plan.stages) {
            let mut compare = work.clone();
            compare.frozen_paths.clear();
            if compare != template || work.stage_id != planned.stage_id {
                return Err(format!(
                    "incomplete or incompatible work definition: {}",
                    work.stage_id
                ));
            }
            let mut seen = BTreeSet::new();
            for path in &work.frozen_paths {
                artifact_path(path)?;
                if !seen.insert(path) {
                    return Err("duplicate frozen output path".into());
                }
            }
            match work.expected_outputs[0].as_str() {
                "wish:model" if work.frozen_paths != [wish] => {
                    return Err("work names a different wish".into())
                }
                "source:src" => {
                    if has_custom_source_checker(plan, &work.stage_id) {
                        if work.frozen_paths.is_empty() {
                            return Err("empty custom source work definition".into());
                        }
                    } else if work.frozen_paths != ["Cargo.toml"] {
                        return Err("invalid source work definition".into());
                    }
                }
                "result:artifacts" if !work.frozen_paths.is_empty() => {
                    return Err("invalid verification work definition".into())
                }
                selector if selector.starts_with("checker:") && work.frozen_paths.is_empty() => {
                    return Err("empty checker work definition".into())
                }
                "dev-flow:artifacts" => (),
                _ => (),
            }
        }
        Ok(())
    }

    pub fn stage(&self, id: &str) -> Result<&StageWork, String> {
        self.stages
            .iter()
            .find(|stage| stage.stage_id == id)
            .ok_or_else(|| format!("work definition missing stage: {id}"))
    }
}

fn source_paths(
    directory: &Path,
    paths: &mut BTreeSet<String>,
    diagnostics: &mut Vec<String>,
) -> Result<(), String> {
    let uri = directory.to_str().ok_or("non-UTF-8 source path")?;
    artifact_path(uri)?;
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            diagnostics.push(format!("Cannot collect {uri}: {error}"));
            return Ok(());
        }
    };
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        // Do not follow directory links: they can cycle or silently hide source trees.
        if file_type.is_symlink() {
            let uri = path.to_str().ok_or("non-UTF-8 source path")?;
            artifact_path(uri)?;
            if path.is_dir() {
                return Err(format!("source directory symlinks are unsupported: {uri}"));
            }
        }
        if file_type.is_dir() {
            source_paths(&path, paths, diagnostics)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            paths.insert(path.to_str().ok_or("non-UTF-8 source path")?.into());
        }
    }
    Ok(())
}

fn declared(work: &StageWork, custom_source: bool, uri: &str) -> bool {
    work.frozen_paths.iter().any(|path| path == uri)
        || work.expected_outputs[0] == "source:src"
            && !custom_source
            && uri.starts_with("src/")
            && uri.ends_with(".rs")
}

pub fn collect(
    work: &StageWork,
    plan: &RsFlowPlan,
    visit: &RsStageVisit,
    supplied: &[RsArtifactDigest],
) -> Result<Collection, String> {
    let (mut paths, custom_source) =
        resolve_initial_paths(work, plan, Path::new("Cargo.toml").exists())?;
    let mut diagnostics = vec![];
    if work.expected_outputs[0] == "source:src" && !custom_source {
        source_paths(Path::new("src"), &mut paths, &mut diagnostics)?;
        if !paths
            .iter()
            .any(|uri| uri.starts_with("src/") && uri.ends_with(".rs"))
        {
            diagnostics.push("No Rust source files exist under src/.".into());
        }
    }
    // Supplemental paths are retained for the current visit. Dynamic source removals
    // are intentionally omitted so record_activity can record their deletion.
    for artifact in visit.artifact_digests() {
        if !declared(work, custom_source, &artifact.uri) {
            paths.insert(artifact.uri.clone());
        }
    }
    for activity in visit.activities() {
        for uri in &activity.artifact_uris {
            if !declared(work, custom_source, uri) {
                paths.insert(uri.clone());
            }
        }
    }
    paths.extend(supplied.iter().map(|artifact| artifact.uri.clone()));
    let mut artifacts = vec![];
    for uri in paths {
        artifact_path(&uri)?;
        match read_file(&uri).and_then(|_| hash_artifact(&uri)) {
            Ok(artifact) => artifacts.push(artifact),
            Err(error) => diagnostics.push(format!("Missing or unreadable output {uri}: {error}")),
        }
    }
    if work.expected_outputs[0] == "result:artifacts" && artifacts.is_empty() {
        diagnostics.push(
            "Supply verification evidence in result.artifacts before this stage can pass.".into(),
        );
    }
    if work.expected_outputs[0] == "dev-flow:artifacts" && artifacts.is_empty() {
        diagnostics.push(
            "Supply stage artifacts in result.artifacts or bind checkpoint library inputs before this stage can pass.".into(),
        );
    }
    let snapshot = snapshot_digest(&artifacts);
    Ok(Collection {
        artifacts,
        snapshot,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_work_matches_the_six_modeled_stage_overrides() {
        let model = include_str!("../../mbse/model/detailedDesign.sysml");
        for (flow, definition) in [
            ("simple-flow", "DesignedSimpleFlow"),
            ("wish-verify", "DesignedWishVerifyFlow"),
        ] {
            let start = model.find(&format!("part def {definition} ")).unwrap();
            let body = &model[start..];
            for work in templates(flow).unwrap() {
                let name = if work.stage_id == "verify" {
                    "'verify'"
                } else {
                    &work.stage_id
                };
                let stage_start = body.find(&format!("part redefines {name} {{")).unwrap();
                let stage = body[stage_start..].split_once('}').unwrap().0;
                for (attribute, value) in [
                    ("goal", work.goal),
                    ("workInstructions", work.instructions),
                    ("inputArtifacts", work.inputs[0].clone()),
                    ("expectedOutputs", work.expected_outputs[0].clone()),
                ] {
                    assert!(
                        stage.contains(&format!("attribute redefines {attribute} = \"{value}\";")),
                        "{definition}.{name}.{attribute} diverges from the runtime work definition"
                    );
                }
            }
        }
    }

    fn custom_implement_plan() -> RsFlowPlan {
        let mut plan = xdesign::simple_flow::designed_simple_flow_plan();
        plan.plan_uri = "cache/xdesign/test/plan.json".into();
        let gate = plan
            .checkpoints
            .iter_mut()
            .find(|g| g.checkpoint_id == "simpleImplementationAccepted")
            .unwrap();
        gate.library = Some("custom-impl-gate".into());
        let checker = gate.checker.as_mut().unwrap();
        checker.checker_id = "custom-impl-gate".into();
        checker.command_uri = "checkpoints/scripts/custom_gate.py".into();
        checker.rules = vec![xdesign::core::RsCheckerRuleSpec {
            rule_id: "custom-rule".into(),
            condition: "Custom non-Rust implementation check.".into(),
            reads: vec!["mbse/model/requirements.sysml".into()],
        }];
        checker.custom = Some(xdesign::core::RsCustomChecker {
            runner: xdesign::core::RsCustomRunner::Process,
            cli: None,
            model: None,
        });
        plan
    }

    #[test]
    fn library_bound_implement_stage_uses_declared_inputs_and_skips_rust_collection() {
        let plan = custom_implement_plan();
        let mut library_inputs = std::collections::BTreeMap::new();
        library_inputs.insert(
            "requirements".into(),
            vec!["mbse/model/requirements.sysml".into()],
        );
        library_inputs.insert(
            "design".into(),
            vec!["mbse/model/detailedDesign.sysml".into()],
        );
        library_inputs.insert(
            "implement".into(),
            vec!["mbse/model/architecture.sysml".into()],
        );
        let work =
            WorkDefinition::freeze_with_inputs("simple-flow", &plan, "cache/wishes/w.sysml", &library_inputs)
                .unwrap();
        assert_eq!(
            work.stage("implement").unwrap().frozen_paths,
            vec!["mbse/model/architecture.sysml".to_string()]
        );
        work.validate("simple-flow", &plan, "cache/wishes/w.sysml")
            .unwrap();

        let visit: RsStageVisit = serde_json::from_value(serde_json::json!({
            "stage_id": "implement",
            "visit_index": 0,
            "status": "active",
            "artifact_revision": 0,
            "artifact_snapshot_digest": snapshot_digest(&[]),
            "artifact_digests": [],
            "activities": [],
            "assessments": []
        }))
        .unwrap();
        let collected = collect(work.stage("implement").unwrap(), &plan, &visit, &[]).unwrap();
        assert!(collected.diagnostics.is_empty(), "{:?}", collected.diagnostics);
        assert_eq!(
            collected
                .artifacts
                .iter()
                .map(|a| a.uri.as_str())
                .collect::<Vec<_>>(),
            vec!["mbse/model/architecture.sysml"]
        );
    }

    #[test]
    fn custom_implement_stage_accepts_legacy_cargo_toml_and_falls_back_to_rule_reads() {
        let plan = custom_implement_plan();
        let mut work = templates("simple-flow").unwrap();
        work[0].frozen_paths = vec!["mbse/model/requirements.sysml".into()];
        work[1].frozen_paths = vec!["mbse/model/detailedDesign.sysml".into()];
        work[2].frozen_paths = vec!["Cargo.toml".into()];
        let definition = WorkDefinition {
            schema_version: 1,
            flow_id: "simple-flow".into(),
            stages: work,
        };
        definition
            .validate("simple-flow", &plan, "cache/wishes/w.sysml")
            .unwrap();
        let (paths, custom_source) =
            resolve_initial_paths(definition.stage("implement").unwrap(), &plan, false).unwrap();
        assert!(custom_source);
        assert_eq!(
            paths.into_iter().collect::<Vec<_>>(),
            vec!["mbse/model/requirements.sysml".to_string()]
        );
        assert!(!declared(
            definition.stage("implement").unwrap(),
            custom_source,
            "src/lib.rs"
        ));
    }

    #[test]
    fn builtin_implement_stage_rejects_non_cargo_frozen_paths() {
        let plan = xdesign::simple_flow::designed_simple_flow_plan();
        let mut work = templates("simple-flow").unwrap();
        work[0].frozen_paths = vec!["mbse/model/requirements.sysml".into()];
        work[1].frozen_paths = vec!["mbse/model/detailedDesign.sysml".into()];
        work[2].frozen_paths = vec!["checkpoints/v0-1-acceptance.json".into()];
        let definition = WorkDefinition {
            schema_version: 1,
            flow_id: "simple-flow".into(),
            stages: work,
        };
        assert_eq!(
            definition
                .validate("simple-flow", &plan, "cache/wishes/w.sysml")
                .unwrap_err(),
            "invalid source work definition"
        );
    }
}

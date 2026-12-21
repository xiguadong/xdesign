use super::blueprint::validate_dev_flow_plan;
use crate::core::{RsCheckCommand, RsFlowPlan, RsFlowRun, RsJudge, RsPlanError};

/// Blueprint conformance check followed by generic run construction.
pub fn create_dev_flow_run(
    plan: RsFlowPlan,
    wish_model_uri: String,
    run_record_uri: String,
    check: Box<dyn RsCheckCommand>,
    judgment: Box<dyn RsJudge>,
) -> Result<RsFlowRun, RsPlanError> {
    validate_dev_flow_plan(&plan)?;
    crate::core::create_run(plan, wish_model_uri, run_record_uri, check, judgment)
}

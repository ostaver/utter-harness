//! Structured turn checklist tool (`update_plan`).
//!
//! Lets the model publish and update a concise step-by-step plan and active
//! status line for multi-step work. Pure in-memory validation — zero disk,
//! network, or process side effects.

use crate::harness::registry::{PermLevel, Tool, ToolContext, ToolResult};
use crate::models::{PlanStep, PlanStepStatus, TurnPlan};
use serde_json::Value;

const MAX_PLAN_STEPS: usize = 12;
const MAX_STEP_CHARS: usize = 160;
const MAX_STATUS_CHARS: usize = 120;

fn collapse_single_line(raw: &str, max_chars: usize) -> String {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = cleaned.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

/// Parses and normalizes a [`TurnPlan`] from tool JSON arguments.
pub fn parse_turn_plan(args: &Value) -> Result<TurnPlan, &'static str> {
    let raw_steps = args
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("missing `steps` array")?;
    if raw_steps.is_empty() {
        return Err("`steps` must contain at least one item");
    }

    let mut steps = Vec::with_capacity(raw_steps.len().min(MAX_PLAN_STEPS));
    let mut saw_in_progress = false;

    for item in raw_steps.iter().take(MAX_PLAN_STEPS) {
        let Some(obj) = item.as_object() else {
            return Err("each entry in `steps` must be an object");
        };
        let raw_text = obj
            .get("step")
            .and_then(Value::as_str)
            .ok_or("each step requires a string `step`")?;
        let text = collapse_single_line(raw_text, MAX_STEP_CHARS);
        if text.is_empty() {
            continue;
        }
        let raw_status = obj
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        let mut status = match raw_status.trim().to_ascii_lowercase().as_str() {
            "completed" | "done" => PlanStepStatus::Completed,
            "in_progress" | "in-progress" | "active" | "running" => PlanStepStatus::InProgress,
            "pending" | "todo" => PlanStepStatus::Pending,
            _ => return Err("step `status` must be `pending`, `in_progress`, or `completed`"),
        };
        if status == PlanStepStatus::InProgress {
            if saw_in_progress {
                status = PlanStepStatus::Pending;
            } else {
                saw_in_progress = true;
            }
        }
        steps.push(PlanStep { step: text, status });
    }

    if steps.is_empty() {
        return Err("`steps` must contain at least one non-empty step");
    }

    let status = args
        .get("status")
        .and_then(Value::as_str)
        .map(|s| collapse_single_line(s, MAX_STATUS_CHARS))
        .filter(|s| !s.is_empty());

    Ok(TurnPlan { status, steps })
}

pub struct UpdatePlanTool;

impl Tool for UpdatePlanTool {
    fn name(&self) -> &'static str {
        "update_plan"
    }

    fn description(&self) -> &'static str {
        "Create or update the live step-by-step task checklist shown to the user during multi-step work. Keep 3-7 concise steps, mark at most one step `in_progress`, update steps to `completed` as you finish them, and optionally include a short present-participle `status` line describing the current phase. Skip for trivial single-step replies."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "status": {
                    "type": "string",
                    "description": "Optional short live status line (e.g. 'Inspecting model picker and provider code')"
                },
                "steps": {
                    "type": "array",
                    "description": "Ordered list of task steps (1 to 12 items)",
                    "items": {
                        "type": "object",
                        "properties": {
                            "step": {
                                "type": "string",
                                "description": "Concise task step label"
                            },
                            "status": {
                                "type": "string",
                                "enum": ["pending", "in_progress", "completed"],
                                "description": "Current status of the step"
                            }
                        },
                        "required": ["step", "status"]
                    }
                }
            },
            "required": ["steps"]
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(interrupted) = ctx.interruption_result("update_plan") {
            return Ok(interrupted);
        }
        match parse_turn_plan(args) {
            Ok(plan) => {
                let total = plan.steps.len();
                let done = plan
                    .steps
                    .iter()
                    .filter(|s| s.status == PlanStepStatus::Completed)
                    .count();
                Ok(
                    ToolResult::ok(format!("Plan updated ({done}/{total} completed)."))
                        .with_summary(format!("{done}/{total} steps"))
                        .with_plan(plan),
                )
            }
            Err(reason) => Ok(ToolResult::err(format!("invalid plan: {reason}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    fn ctx() -> ToolContext {
        ToolContext {
            roots: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + Duration::from_secs(10),
            shell_timeout: Duration::from_secs(10),
            web: Default::default(),
        }
    }

    #[test]
    fn parses_valid_plan_and_normalizes_multiple_in_progress() {
        let args = json!({
            "status": "  Inspecting   model picker  ",
            "steps": [
                {"step": "Verify current changes", "status": "completed"},
                {"step": "Inspect model picker", "status": "in_progress"},
                {"step": "Design modal", "status": "in_progress"},
                {"step": "Verify tests", "status": "pending"}
            ]
        });
        let res = UpdatePlanTool.execute(&args, &ctx()).unwrap();
        assert!(!res.is_error);
        let plan = res.plan.expect("plan should be attached");
        assert_eq!(plan.status.as_deref(), Some("Inspecting model picker"));
        assert_eq!(plan.steps.len(), 4);
        assert_eq!(plan.steps[0].status, PlanStepStatus::Completed);
        assert_eq!(plan.steps[1].status, PlanStepStatus::InProgress);
        assert_eq!(plan.steps[2].status, PlanStepStatus::Pending);
        assert_eq!(plan.steps[3].status, PlanStepStatus::Pending);
    }

    #[test]
    fn rejects_empty_or_invalid_plans_and_caps_length() {
        assert!(parse_turn_plan(&json!({})).is_err());
        assert!(parse_turn_plan(&json!({"steps": []})).is_err());
        assert!(
            parse_turn_plan(&json!({"steps": [{"step": "   ", "status": "pending"}]})).is_err()
        );
        assert!(parse_turn_plan(&json!({"steps": [{"step": "a", "status": "bogus"}]})).is_err());

        let many: Vec<Value> = (0..20)
            .map(|i| json!({"step": format!("Step {i}"), "status": "pending"}))
            .collect();
        let plan = parse_turn_plan(&json!({"steps": many})).unwrap();
        assert_eq!(plan.steps.len(), MAX_PLAN_STEPS);
    }
}

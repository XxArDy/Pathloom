//! Code review rounds on a task (`task_info.<ID>.review`): findings, fixes and the pass mark (m11 §6).

use crate::error::{Error, Result};
use crate::fsutil::now_rfc3339;
use crate::model::Stage;
use crate::project::Project;
use serde::{Deserialize, Serialize};

/// Most findings one task keeps.
pub const MAX_FINDINGS: usize = 100;

/// How serious a finding is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    High,
    #[default]
    Med,
    Low,
}

/// A finding to add (`review_task.findings`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
pub struct NewFinding {
    /// What is wrong, 1-500 characters, one line.
    pub text: String,
    /// `high` | `med` (default) | `low`.
    #[serde(default)]
    pub severity: Severity,
}

/// One finding of a review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Finding {
    /// Number within the task, from 1.
    pub id: u32,
    /// Round that found it.
    pub round: u32,
    pub text: String,
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fixed_by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fixed_at: String,
}

/// Review state of a task. In code review = a review exists and `passed` is false.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Review {
    /// Current round, from 1. New findings open the next round.
    pub round: u32,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Finding>,
}

impl Review {
    /// Findings that are not fixed yet.
    pub fn open(&self) -> Vec<&Finding> {
        self.findings.iter().filter(|f| !f.fixed).collect()
    }
}

impl Stage {
    /// The task is in code review: a review exists and has not passed (computed, does not block `set_task`).
    pub fn in_code_review(&self, id: &str) -> bool {
        self.task_info.get(id).and_then(|i| i.review.as_ref()).is_some_and(|r| !r.passed)
    }
}

fn bad(msg: impl Into<String>) -> Error {
    Error::InvalidSpec(msg.into())
}

impl Project {
    /// Record review work on a task: `new` findings open the next round (and set `passed = false`), `fixed` marks
    /// finding ids as fixed by `by`, `passed` closes (`Some(true)`) or reopens the review (an explicit value wins
    /// over the reset by new findings). Closing with open findings is allowed. Returns the stage.
    pub fn review_task(&self, task_id: &str, new: &[NewFinding], fixed: &[u32], passed: Option<bool>, by: &str) -> Result<Stage> {
        if new.is_empty() && fixed.is_empty() && passed.is_none() {
            return Err(bad("review_task needs findings, fixed or passed"));
        }
        let new: Vec<(String, Severity)> = new
            .iter()
            .map(|f| {
                let t = f.text.replace(['\r', '\n'], " ").trim().to_string();
                if (1..=500).contains(&t.chars().count()) { Ok((t, f.severity)) } else { Err(bad("finding text must be 1-500 characters")) }
            })
            .collect::<Result<_>>()?;
        self.edit_task_info(task_id, |info| {
            let r = info.review.get_or_insert_with(Review::default);
            for id in fixed {
                let f = r.findings.iter_mut().find(|f| f.id == *id).ok_or_else(|| bad(format!("no finding {id} on {task_id}")))?;
                if !f.fixed {
                    (f.fixed, f.fixed_by, f.fixed_at) = (true, by.into(), now_rfc3339());
                }
            }
            if r.findings.len() + new.len() > MAX_FINDINGS {
                return Err(bad(format!("a task keeps at most {MAX_FINDINGS} findings")));
            }
            if !new.is_empty() {
                r.round += 1;
                r.passed = false;
                let last = r.findings.iter().map(|f| f.id).max().unwrap_or(0);
                for (id, (text, severity)) in (last + 1..).zip(new) {
                    r.findings.push(Finding { id, round: r.round, text, severity, fixed: false, fixed_by: String::new(), fixed_at: String::new() });
                }
            }
            if let Some(p) = passed {
                r.passed = p;
                r.round = r.round.max(1);
            }
            (r.by, r.at) = (by.into(), now_rfc3339());
            Ok(())
        })
    }
}

//! Proof that a task is really done (`evidence` in the stage frontmatter): the check an agent ran and its result.
//!
//! Stored per task id; kept only for tasks that exist and are done (stale entries are dropped on write).

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};

/// Result of a check (tests, build, lint) attached to a done task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Evidence {
    /// Command that was run, e.g. `cargo test --workspace` (1-500 chars, one line). May be empty when `link` is set.
    #[serde(default)]
    pub command: String,
    /// Process exit code. Only 0 can mark a task done. Required, except with `link` (then a missing one is 0).
    #[serde(default = "no_exit_code")]
    pub exit_code: i32,
    /// How long the check ran, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Short result, e.g. `94 passed` (up to 120 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Link (`https://...`) or project-relative path to the full log, without spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// Commit the check ran on (7-40 hex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Git branch the check ran on (up to 200 chars, one line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Pathloom ran the command itself (`run_check`, `task done --run`, the app). Agents cannot set it: it is
    /// forced to false on everything an agent sends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_by_pathloom: bool,
    /// Tests that failed first and passed on a rerun (up to 20). The board shows "green, with rerun".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reruns: Vec<Rerun>,
    /// Proof that is not a command: an http(s) link (post, Figma, PR) or a project-relative path (a screenshot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// When it was attached (RFC3339 UTC). Set by Pathloom.
    #[serde(default)]
    pub at: String,
    /// Who attached it (agent id or `me`). Set by Pathloom.
    #[serde(default)]
    pub by: String,
}

/// Serde default for a missing `exit_code`: a marker that [`Evidence::normalize`] turns into 0 (with `link`) or an
/// error, so a forgotten exit code can never count as a pass. Values built in Rust use `Default` (0).
fn no_exit_code() -> i32 {
    i32::MIN
}

/// Result of one rerun of a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RerunResult {
    Pass,
    Fail,
}

/// A test that was run again (flaky test, retry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Rerun {
    /// Test name, 1-200 characters, one line.
    pub test: String,
    /// `pass` | `fail`.
    pub result: RerunResult,
    /// How many runs it took (1 or more).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
}

/// Most reruns kept on one piece of evidence.
pub const MAX_RERUNS: usize = 20;

fn bad(msg: impl Into<String>) -> Error {
    Error::InvalidSpec(msg.into())
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ").trim().to_string()
}

impl Evidence {
    /// Trim to one line, drop empty optional fields and validate.
    pub fn normalize(self) -> Result<Evidence> {
        let opt = |v: Option<String>| v.map(|s| one_line(&s)).filter(|s| !s.is_empty());
        let e = Evidence {
            command: one_line(&self.command),
            exit_code: self.exit_code,
            duration_ms: self.duration_ms,
            summary: opt(self.summary),
            log: opt(self.log),
            commit: opt(self.commit).map(|c| crate::taskstatus::check_sha(&c)).transpose()?,
            branch: opt(self.branch),
            run_by_pathloom: self.run_by_pathloom,
            reruns: self.reruns,
            link: opt(self.link).map(|l| crate::project::check_artifact(&l)).transpose()?,
            at: self.at.trim().to_string(),
            by: self.by.trim().to_string(),
        };
        let command_len = e.command.chars().count();
        if command_len > 500 || (command_len == 0 && e.link.is_none()) {
            return Err(bad("evidence command must be 1-500 characters (or give a link)"));
        }
        if e.reruns.len() > MAX_RERUNS {
            return Err(bad(format!("evidence reruns: at most {MAX_RERUNS}")));
        }
        let mut e = e;
        if e.exit_code == i32::MIN {
            if e.link.is_none() {
                return Err(bad("evidence exit_code is required (0 = the check passed)"));
            }
            e.exit_code = 0;
        }
        for r in &mut e.reruns {
            r.test = one_line(&r.test);
            if !(1..=200).contains(&r.test.chars().count()) {
                return Err(bad("rerun test must be 1-200 characters"));
            }
            if r.attempts == Some(0) {
                return Err(bad("rerun attempts must be 1 or more"));
            }
        }
        if e.summary.as_ref().is_some_and(|s| s.chars().count() > 120) {
            return Err(bad("evidence summary must be at most 120 characters"));
        }
        if e.branch.as_ref().is_some_and(|b| b.chars().count() > 200 || b.chars().any(char::is_control)) {
            return Err(bad("evidence branch must be at most 200 characters, no control characters"));
        }
        if let Some(l) = &e.log {
            let web = crate::url::scheme_of(l).is_some();
            if l.len() > 2048 || l.contains(' ') || (web && crate::url::check_http(l).is_err()) {
                return Err(bad("evidence log must be an http(s) link or a path without spaces"));
            }
        }
        Ok(e)
    }

    /// The check passed (exit code 0).
    pub fn passed(&self) -> bool {
        self.exit_code == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(cmd: &str, code: i32) -> Evidence {
        Evidence { command: cmd.into(), exit_code: code, ..Default::default() }
    }

    #[test]
    fn normalize_trims_and_validates() {
        let e = Evidence { summary: Some("  ".into()), log: Some(" ci/log.txt ".into()), ..ev(" cargo test\n", 0) }.normalize().unwrap();
        assert_eq!((e.command.as_str(), e.summary.as_deref(), e.log.as_deref()), ("cargo test", None, Some("ci/log.txt")));
        assert!(e.passed() && !ev("x", 1).passed());
        assert!(ev(" ", 0).normalize().is_err());
        assert!(ev(&"x".repeat(501), 0).normalize().is_err());
        assert!(Evidence { log: Some("javascript:alert(1)".into()), ..ev("x", 0) }.normalize().is_err());
        assert!(Evidence { commit: Some("zz".into()), ..ev("x", 0) }.normalize().is_err());
        let c = Evidence { commit: Some(" ABCDEF1 ".into()), ..ev("x", 0) }.normalize().unwrap();
        assert_eq!(c.commit.as_deref(), Some("abcdef1"));
        assert!(Evidence { summary: Some("y".repeat(121)), ..ev("x", 0) }.normalize().is_err());
        let b = Evidence { branch: Some(" feat/x ".into()), ..ev("x", 0) }.normalize().unwrap();
        assert_eq!(b.branch.as_deref(), Some("feat/x"));
        assert!(Evidence { branch: Some("b".repeat(201)), ..ev("x", 0) }.normalize().is_err());
        assert!(Evidence { branch: Some(format!("a{}b", char::from(7u8))), ..ev("x", 0) }.normalize().is_err());
        assert_eq!(Evidence { branch: Some("  ".into()), ..ev("x", 0) }.normalize().unwrap().branch, None);
    }

    #[test]
    fn link_and_reruns() {
        let link = |l: &str| Evidence { link: Some(l.into()), ..Default::default() };
        let e = link(" https://example.com/post/42 ").normalize().unwrap();
        assert_eq!((e.command.as_str(), e.exit_code, e.passed()), ("", 0, true));
        assert_eq!(e.link.as_deref(), Some("https://example.com/post/42"));
        assert!(link(".pathloom/artifacts/UI-03/a.png").normalize().is_ok());
        for bad in ["../x.png", "/abs.png", "javascript:alert(1)", "C:/x.png"] {
            assert!(link(bad).normalize().is_err(), "{bad}");
        }
        assert!(ev("", 0).normalize().is_err(), "no command and no link");
        // a missing exit_code is an error, not a pass; with a link it is 0
        let no_code = |j: &str| serde_json::from_str::<Evidence>(j).unwrap().normalize();
        assert!(no_code(r#"{"command":"cargo test"}"#).is_err());
        assert_eq!(no_code(r#"{"command":"cargo test","exit_code":0}"#).unwrap().exit_code, 0);
        assert_eq!(no_code(r#"{"link":"https://example.com/x"}"#).unwrap().exit_code, 0);
        assert_eq!(no_code(r#"{"command":"x","exit_code":2}"#).unwrap().exit_code, 2);
        let rr = |t: &str, a: Option<u32>| Rerun { test: t.into(), result: RerunResult::Pass, attempts: a };
        let ok = Evidence { reruns: vec![rr(" claims::expiry
", Some(2))], ..ev("x", 0) }.normalize().unwrap();
        assert_eq!(ok.reruns[0].test, "claims::expiry");
        assert!(Evidence { reruns: vec![rr("", None)], ..ev("x", 0) }.normalize().is_err());
        assert!(Evidence { reruns: vec![rr(&"t".repeat(201), None)], ..ev("x", 0) }.normalize().is_err());
        assert!(Evidence { reruns: vec![rr("t", Some(0))], ..ev("x", 0) }.normalize().is_err());
        assert!(Evidence { reruns: vec![rr("t", None); 21], ..ev("x", 0) }.normalize().is_err());
        assert!(Evidence { reruns: vec![rr("t", None); 20], ..ev("x", 0) }.normalize().is_ok());
        let j = serde_json::to_value(ev("x", 0)).unwrap();
        assert!(j.get("reruns").is_none() && j.get("link").is_none() && j.get("run_by_pathloom").is_none());
    }
}

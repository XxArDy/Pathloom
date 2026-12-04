//! `run_check` (MCP) and the owner's allow-list commands (`pathloom checks`): Pathloom runs the check itself.

use crate::ops::{self, Actor, ApiError, ApiResult};
use pathloom_core::{Project, hash_bytes};
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

/// Default and longest run time of a check, in minutes.
pub const DEFAULT_TIMEOUT_MIN: u64 = 30;
pub const MAX_TIMEOUT_MIN: u64 = 180;
const TAIL_LINES: usize = 40;

/// Arguments of the `run_check` tool.
pub struct RunCheck {
    pub command: String,
    pub task_id: Option<String>,
    /// Mark the task done when the check passes (default true).
    pub done: Option<bool>,
    pub timeout_minutes: Option<u64>,
    /// Add a `Fix: ...` task to this stage when the check fails.
    pub fail_stage: Option<String>,
}

/// Last `n` lines of a log file (reads at most the last 64 KiB; invalid UTF-8 is replaced).
pub fn tail(path: &Path, n: usize) -> String {
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(64 * 1024)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Unique log name: UTC `yyyymmdd-hhmmss` plus 6 hex characters.
fn log_name() -> String {
    let stamp: String = pathloom_core::now_rfc3339().chars().filter(char::is_ascii_digit).take(14).collect();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let salt = hash_bytes(format!("{nanos}-{}", std::process::id()).as_bytes());
    format!("{}-{}-{}.log", &stamp[..8], &stamp[8..], &salt[..6])
}

/// Run an allow-listed check in `cwd`, store the evidence and (on request) close the task or open a fix task.
/// Blocks until the command ends or the timeout kills it.
pub fn run_check(p: &Project, a: &Actor, cwd: &Path, args: &RunCheck) -> ApiResult<Value> {
    let cmd = args.command.trim();
    if !p.checks().iter().any(|c| c.trim() == cmd) {
        return Err(ApiError::new(
            "FORBIDDEN",
            format!("this command is not on the owner's allow-list: ask the owner to allow it: pathloom checks add \"{cmd}\""),
        ));
    }
    // Fail before the (long) run when the target does not exist.
    if let Some(t) = &args.task_id {
        let s = p.load_stage(pathloom_core::stage_key_of(t)).map_err(|_| pathloom_core::Error::NotFound(format!("task {t}")))?;
        if !s.task_ids().contains(t.as_str()) {
            return Err(pathloom_core::Error::NotFound(format!("task {t}")).into());
        }
    }
    if let Some(k) = &args.fail_stage {
        p.load_stage(k)?;
    }
    let timeout = Duration::from_secs(args.timeout_minutes.unwrap_or(DEFAULT_TIMEOUT_MIN).clamp(1, MAX_TIMEOUT_MIN) * 60);
    run_with_timeout(p, a, cwd, args, cmd, timeout)
}

/// Run `cmd` in `cwd` with its output in a new `.pathloom/checks/` log. The evidence is `run_by_pathloom`, with
/// commit and branch read from git by Pathloom, the project-relative `log` and `by`; the log path is returned too.
pub fn run_recorded(p: &Project, a: &Actor, cwd: &Path, cmd: &str, timeout: Duration) -> ApiResult<(pathloom_core::Evidence, String)> {
    let rel = format!(".pathloom/checks/{}", log_name());
    p.ensure_gitignore();
    let mut ev = pathloom_core::run_check_logged(cmd, cwd, &p.root.join(&rel), timeout)?;
    ev.log = Some(rel.clone());
    ev.by.clone_from(&a.name);
    Ok((ev, rel))
}

const RUNS: &str = ".pathloom/runs.jsonl";
const RUNS_PER_TASK: usize = 50;

/// Append one run of a check for `task_id` to the git-ignored `.pathloom/runs.jsonl` (time, exit code, duration);
/// only the last [`RUNS_PER_TASK`] runs of each task are kept. Best effort: history never fails a run.
/// shortcut: no lock, two processes that finish in the same instant can lose one line.
pub fn record_run(p: &Project, task_id: &str, ev: &pathloom_core::Evidence) {
    let path = p.root.join(RUNS);
    let line = json!({"task": task_id, "at": pathloom_core::now_rfc3339(), "exit": ev.exit_code, "ms": ev.duration_ms}).to_string();
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<&str> = old.lines().filter(|l| !l.trim().is_empty()).collect();
    lines.push(&line);
    let mut seen = std::collections::HashMap::<String, usize>::new();
    let mut keep: Vec<&str> = Vec::new();
    for l in lines.iter().rev() {
        let t = serde_json::from_str::<Value>(l).ok().and_then(|v| v["task"].as_str().map(String::from));
        let n = t.map(|t| *seen.entry(t).and_modify(|n| *n += 1).or_insert(1));
        if n.is_some_and(|n| n <= RUNS_PER_TASK) {
            keep.push(l);
        }
    }
    keep.reverse();
    p.ensure_gitignore();
    let _ = pathloom_core::write_file_atomic(&path, format!("{}
", keep.join("
")).as_bytes());
}

/// Pass rate of a task's recorded runs: `{runs, passed, pass_rate: "3/5", flaky}`; `flaky` = both a pass and a
/// failure among the last 10 runs. `None` when the task was never run by Pathloom.
pub fn run_stats(p: &Project, task_id: &str) -> Option<Value> {
    let text = std::fs::read_to_string(p.root.join(RUNS)).ok()?;
    let exits: Vec<i64> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["task"] == task_id)
        .filter_map(|v| v["exit"].as_i64())
        .collect();
    if exits.is_empty() {
        return None;
    }
    let passed = exits.iter().filter(|&&e| e == 0).count();
    let last10 = &exits[exits.len().saturating_sub(10)..];
    let flaky = last10.contains(&0) && last10.iter().any(|&e| e != 0);
    Some(json!({"runs": exits.len(), "passed": passed, "pass_rate": format!("{passed}/{}", exits.len()), "flaky": flaky}))
}

fn run_with_timeout(p: &Project, a: &Actor, cwd: &Path, args: &RunCheck, cmd: &str, timeout: Duration) -> ApiResult<Value> {
    let (ev, rel) = run_recorded(p, a, cwd, cmd, timeout)?;
    let passed = ev.passed();
    if let Some(t) = &args.task_id {
        record_run(p, t, &ev);
    }
    let mut v = json!({
        "exit_code": ev.exit_code, "passed": passed, "duration_ms": ev.duration_ms, "log": rel,
        "tail": tail(&p.root.join(&rel), TAIL_LINES),
    });
    if let Some(t) = &args.task_id
        && passed
        && args.done.unwrap_or(true)
    {
        // The run happened and is worth keeping: a failure to close the task is reported next to the result.
        match ops::set_task(p, a, "task done", t, true, Some(ev.clone()), true) {
            Ok(task) => v["task"] = task,
            Err(e) => v["task_error"] = e.to_json(),
        }
    }
    if let (Some(stage), false) = (&args.fail_stage, passed) {
        match fix_task(p, a, stage, cmd, &ev) {
            Ok(task) => v["created_task"] = task,
            Err(e) => v["created_task_error"] = e.to_json(),
        }
    }
    let summary = format!("ran `{}`: exit {}", cmd.chars().take(60).collect::<String>(), ev.exit_code);
    let tasks = args.task_id.iter().cloned().collect();
    Ok(ops::log(p, a, ops::entry("run_check", summary, vec![], tasks, vec![]), v))
}

/// Add `Fix: <cmd> failed (exit N)` to `stage` with the command, log and commit in its note.
/// In review mode agents may not change the plan directly: nothing is created then.
fn fix_task(p: &Project, a: &Actor, stage: &str, cmd: &str, ev: &pathloom_core::Evidence) -> ApiResult<Value> {
    if p.config.agent_changes == pathloom_core::AgentChanges::Review {
        return Ok(json!({"skipped": "review mode: propose the fix task with apply"}));
    }
    let title: String = format!("Fix: {cmd} failed (exit {})", ev.exit_code);
    let s = p.add_task(stage, &title)?;
    let id = s.tasks.last().map(|t| t.id.clone()).unwrap_or_default();
    let mut note = format!("Command: {cmd}\nLog: {}", ev.log.as_deref().unwrap_or(""));
    if let Some(c) = &ev.commit {
        note.push_str(&format!("\nCommit: {c}"));
    }
    let s = p.set_task_note(&id, &note)?;
    let file = p.stage_rel_path(&s.key);
    let e = ops::entry("task add", format!("added {id}: {title}"), vec![s.key.clone()], vec![id.clone()], vec![file]);
    Ok(ops::log(p, a, e, json!({"task_id": id, "stage": s.key, "title": title})))
}

/// `pathloom checks list`.
pub fn list(p: &Project) -> Value {
    json!({"checks": p.checks()})
}

/// `pathloom checks add|remove` (owner only; not exposed over MCP).
pub fn change(p: &Project, cmd: &str, add: bool) -> ApiResult<Value> {
    if add { p.add_check(cmd)? } else { p.remove_check(cmd)? }
    Ok(list(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, Project) {
        let d = tempfile::tempdir().unwrap();
        let p = Project::init(d.path(), "t").unwrap();
        let spec = Project::parse_spec("stages: [{id: A, title: Alpha, tasks: [one]}, {id: BUGS, title: Bugs}]").unwrap();
        p.apply(&spec, &pathloom_core::ApplyOptions::default()).unwrap();
        (d, p)
    }

    fn args(cmd: &str) -> RunCheck {
        RunCheck { command: cmd.into(), task_id: Some("A-01".into()), done: None, timeout_minutes: None, fail_stage: None }
    }

    #[test]
    fn allow_list_decides() {
        let (d, p) = project();
        let a = Actor::new("claude", "mcp");
        let e = run_check(&p, &a, d.path(), &args("echo hi")).unwrap_err();
        assert_eq!(e.code, "FORBIDDEN");
        assert!(e.message.contains("pathloom checks add \"echo hi\""));
        change(&p, "echo hi", true).unwrap();
        change(&p, "echo hi", true).unwrap();
        assert_eq!(p.checks(), vec!["echo hi".to_string()], "adding twice keeps one entry");
        assert_eq!(run_check(&p, &a, d.path(), &args(" echo hi ")).unwrap()["passed"], true, "trimmed before comparing");
        assert!(change(&p, "nope", false).is_err());
        change(&p, "echo hi", false).unwrap();
        assert!(Project::open(d.path()).unwrap().checks().is_empty());
        // a `checks` key in the tracked project.toml grants nothing
        let toml = std::fs::read_to_string(d.path().join(".pathloom/project.toml")).unwrap();
        std::fs::write(d.path().join(".pathloom/project.toml"), format!("checks = [\"echo hi\"]\n{toml}")).unwrap();
        let q = Project::open(d.path()).unwrap();
        assert_eq!(run_check(&q, &a, d.path(), &args("echo hi")).unwrap_err().code, "FORBIDDEN");
    }

    #[test]
    fn pass_closes_task_with_evidence_and_fail_opens_fix_task() {
        let (d, p) = project();
        let a = Actor::new("claude", "mcp");
        change(&p, "echo hi", true).unwrap();
        change(&p, "exit 3", true).unwrap();
        let v = run_check(&p, &a, d.path(), &args("echo hi")).unwrap();
        assert_eq!((v["exit_code"].as_i64(), v["passed"].as_bool()), (Some(0), Some(true)));
        assert!(v["tail"].as_str().unwrap().contains("hi"));
        assert!(v["log"].as_str().unwrap().starts_with(".pathloom/checks/"));
        let s = p.load_stage("A").unwrap();
        assert!(s.tasks[0].done);
        let ev = &s.evidence["A-01"];
        assert!(ev.run_by_pathloom && ev.command == "echo hi" && ev.by == "claude" && ev.log.is_some());
        assert!(std::fs::read_to_string(d.path().join(".pathloom/.gitignore")).unwrap().contains("checks/"));

        let mut f = args("exit 3");
        f.task_id = None;
        f.fail_stage = Some("BUGS".into());
        let v = run_check(&p, &a, d.path(), &f).unwrap();
        assert_eq!((v["exit_code"].as_i64(), v["passed"].as_bool()), (Some(3), Some(false)));
        assert_eq!(v["created_task"]["title"], "Fix: exit 3 failed (exit 3)");
        let bugs = p.load_stage("BUGS").unwrap();
        assert_eq!(bugs.tasks.len(), 1);
        assert!(bugs.task_info["BUGS-01"].note.starts_with("Command: exit 3\nLog: .pathloom/checks/"));
    }

    #[test]
    fn failing_check_keeps_task_open_and_done_false_skips_closing() {
        let (d, p) = project();
        let a = Actor::new("claude", "mcp");
        change(&p, "exit 3", true).unwrap();
        change(&p, "echo hi", true).unwrap();
        let v = run_check(&p, &a, d.path(), &args("exit 3")).unwrap();
        assert!(v.get("task").is_none() && !p.load_stage("A").unwrap().tasks[0].done);
        let mut no_done = args("echo hi");
        no_done.done = Some(false);
        run_check(&p, &a, d.path(), &no_done).unwrap();
        assert!(!p.load_stage("A").unwrap().tasks[0].done);
        let mut bad = args("echo hi");
        bad.task_id = Some("A-99".into());
        assert_eq!(run_check(&p, &a, d.path(), &bad).unwrap_err().code, "NOT_FOUND");
    }

    #[test]
    fn a_failed_follow_up_keeps_the_run_result() {
        let (d, p) = project();
        let a = Actor::new("claude", "mcp");
        // the command breaks the stage file, so closing A-01 afterwards fails
        let cmd = "echo not a stage > plan/stages/A.md";
        change(&p, cmd, true).unwrap();
        let v = run_check(&p, &a, d.path(), &args(cmd)).unwrap();
        assert_eq!(v["exit_code"], 0);
        assert!(v["log"].is_string() && v["tail"].is_string(), "{v}");
        assert!(v["task_error"]["code"].is_string() && v.get("task").is_none(), "{v}");
        // a failing check whose fix task cannot be created (BUGS file is broken too)
        std::fs::write(d.path().join("plan/stages/BUGS.md"), "garbage").unwrap();
        change(&p, "exit 3", true).unwrap();
        let mut f = args("exit 3");
        f.task_id = None;
        f.fail_stage = Some("BUGS".into());
        assert!(run_check(&p, &a, d.path(), &f).is_err(), "a stage that does not load is refused before the run");
    }

    #[test]
    fn run_history_gives_pass_rate_and_flaky() {
        let (d, p) = project();
        let a = Actor::new("claude", "mcp");
        assert!(run_stats(&p, "A-01").is_none());
        let mut no_done = args("echo hi");
        no_done.done = Some(false);
        change(&p, "echo hi", true).unwrap();
        change(&p, "exit 3", true).unwrap();
        run_check(&p, &a, d.path(), &no_done).unwrap();
        let mut bad = args("exit 3");
        bad.done = Some(false);
        run_check(&p, &a, d.path(), &bad).unwrap();
        let s = run_stats(&p, "A-01").unwrap();
        assert_eq!((s["pass_rate"].as_str(), s["flaky"].as_bool()), (Some("1/2"), Some(true)));
        assert!(std::fs::read_to_string(d.path().join(".pathloom/.gitignore")).unwrap().contains("runs.jsonl"));
        // trimmed to the last 50 runs per task
        let ev = pathloom_core::Evidence::default();
        for _ in 0..60 {
            record_run(&p, "A-01", &ev);
        }
        assert_eq!(run_stats(&p, "A-01").unwrap()["runs"], 50);
        assert_eq!(run_stats(&p, "A-01").unwrap()["flaky"], false);
    }

    #[test]
    fn timeout_kills_the_command() {
        let (d, p) = project();
        let a = Actor::new("claude", "mcp");
        let sleep = if cfg!(windows) { "ping -n 30 127.0.0.1" } else { "sleep 30" };
        change(&p, sleep, true).unwrap();
        let mut x = args(sleep);
        x.task_id = None;
        let v = run_with_timeout(&p, &a, d.path(), &x, sleep, Duration::from_millis(300)).unwrap();
        assert_eq!((v["exit_code"].as_i64(), v["passed"].as_bool()), (Some(-1), Some(false)));
    }
}

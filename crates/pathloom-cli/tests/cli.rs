//! Runs the built `pathloom` binary against a temp project.

use serde_json::Value;
use std::io::Write;
use std::process::{Command, Output, Stdio};

/// The binary with a fixed language: templates and reports default to the system language.
fn pathloom_cmd() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pathloom"));
    c.env("LC_ALL", "en_US.UTF-8");
    c
}

struct Proj {
    dir: tempfile::TempDir,
}

impl Proj {
    fn new() -> Proj {
        let p = Proj { dir: tempfile::tempdir().unwrap() };
        assert!(p.run(&["init", "--name", "demo"]).status.success());
        p
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = pathloom_cmd();
        c.arg("--project").arg(self.dir.path()).args(args);
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut a = vec!["--json"];
        a.extend_from_slice(args);
        let o = self.run(&a);
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice(&o.stdout).unwrap()
    }

    fn set_review(&self) {
        let path = self.dir.path().join(".pathloom/project.toml");
        let t = std::fs::read_to_string(&path).unwrap().replace("\"auto\"", "\"review\"");
        std::fs::write(path, t).unwrap();
    }
}

const SPEC: &str = "board: roadmap\nstages:\n  - {id: A, title: Alpha, tasks: [one]}\n  - {id: B, title: Beta, depends: [A], tasks: [two]}\n";

#[test]
fn full_flow_with_json() {
    let p = Proj::new();
    p.run(&["stage", "add", "M0", "Core", "--direct"]);
    let v = p.json(&["stage", "add", "AUTH", "Authentication", "--after", "M0"]);
    assert_eq!(v["mode"], "applied");
    let v = p.json(&["task", "add", "M0", "Write format"]);
    assert_eq!(v["task_id"], "M0-01");
    p.json(&["task", "add", "AUTH", "Login"]);
    p.json(&["task", "add", "M0", "Write tests"]);

    // AUTH is blocked until M0 is done, so only M0 tasks are next
    let next = p.json(&["next"]);
    let ids: Vec<&str> = next["tasks"].as_array().unwrap().iter().map(|t| t["task_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["M0-01", "M0-02"]);

    p.json(&["task", "done", "M0-01"]);
    p.json(&["task", "done", "M0-02"]);
    let ids: Vec<String> = p.json(&["next"])["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["task_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["AUTH-01"]);

    p.json(&["stage", "add", "UI", "Interface"]);
    p.json(&["link", "M0", "UI", "--soft"]);
    assert_eq!(p.json(&["stage", "show", "UI"])["depends"][0]["soft"], true);
    let show = p.json(&["stage", "show", "AUTH"]);
    assert_eq!(show["status"], "ready");
    assert_eq!(show["hash"].as_str().unwrap().len(), 64);
    let list = p.json(&["stage", "list", "--status", "done"]);
    assert_eq!(list["stages"][0]["key"], "M0");

    p.json(&["comment", "AUTH", "started"]);
    let show = p.json(&["--author", "me", "stage", "show", "AUTH"]);
    assert_eq!(show["comments"][0]["author"], "agent");
    assert_eq!(p.json(&["board", "list"])["boards"][0], "roadmap");
    assert_eq!(p.json(&["validate"])["ok"], true);
    p.json(&["layout", "roadmap"]);
    for k in ["stage", "board", "spec"] {
        let o = p.run(&["schema", k]);
        let s: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert!(s.get("properties").is_some() || s.get("$defs").is_some(), "{k}");
    }
}

#[test]
fn apply_dry_run_stdin_and_real() {
    let p = Proj::new();
    let mut c = p.cmd(&["--json", "apply", "-", "--dry-run"]);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(SPEC.as_bytes()).unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["mode"], "dry_run");
    assert_eq!(v["report"]["created"][1], "B");
    assert!(!p.dir.path().join("plan/stages/A.md").exists());

    let file = p.dir.path().join("spec.yaml");
    std::fs::write(&file, SPEC).unwrap();
    let v = p.json(&["apply", file.to_str().unwrap()]);
    assert_eq!(v["mode"], "applied");
    assert!(p.dir.path().join("plan/stages/B.md").exists());
    // second run: nothing changes
    let v = p.json(&["apply", file.to_str().unwrap()]);
    assert_eq!(v["report"]["files"].as_array().unwrap().len(), 0);
}

#[test]
fn errors_are_structured_and_exit_1() {
    let p = Proj::new();
    let o = p.run(&["--json", "task", "done", "NOPE-01"]);
    assert_eq!(o.status.code(), Some(1));
    let e: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["code"], "NOT_FOUND");

    std::fs::write(p.dir.path().join("s.yaml"), "stages: [{id: A, title: A}, {id: B, title: B, depends: [A]}]").unwrap();
    p.json(&["apply", p.dir.path().join("s.yaml").to_str().unwrap()]);
    let o = p.run(&["--json", "link", "B", "A"]);
    assert_eq!(o.status.code(), Some(1));
    let e: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["code"], "CYCLE");
    assert!(e["details"]["nodes"].is_array());

    let o = p.run(&["--json", "layout", "../evil"]);
    let e: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["code"], "OUT_OF_PROJECT");

    let o = p.run(&["task", "done", "NOPE-01"]);
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("error [NOT_FOUND]"));
}

#[test]
fn review_mode_creates_proposals() {
    let p = Proj::new();
    p.set_review();
    let file = p.dir.path().join("spec.yaml");
    std::fs::write(&file, SPEC).unwrap();
    let v = p.json(&["apply", file.to_str().unwrap()]);
    assert_eq!(v["mode"], "proposed");
    let id = v["proposal_id"].as_str().unwrap().to_string();
    assert!(!p.dir.path().join("plan/stages/A.md").exists());
    assert_eq!(p.json(&["proposals", "list"])["proposals"].as_array().unwrap().len(), 1);

    let v = p.json(&["proposals", "accept", &id]);
    assert_eq!(v["report"]["created"][0], "A");
    assert!(p.dir.path().join("plan/stages/A.md").exists());

    // --direct bypasses review; stage add in review mode proposes
    assert_eq!(p.json(&["stage", "add", "C", "Gamma"])["mode"], "proposed");
    let v = p.json(&["stage", "add", "D", "Delta", "--direct"]);
    assert_eq!(v["mode"], "applied");
    let id = p.json(&["proposals", "list"])["proposals"][0]["id"].as_str().unwrap().to_string();
    p.json(&["proposals", "reject", &id]);
    assert_eq!(p.json(&["proposals", "list"])["proposals"].as_array().unwrap().len(), 0);
}

#[test]
fn validate_fix_and_exit_code() {
    let p = Proj::new();
    std::fs::write(p.dir.path().join("s.yaml"), "stages: [{id: A, title: A}, {id: B, title: B, depends: [A]}]").unwrap();
    p.json(&["apply", p.dir.path().join("s.yaml").to_str().unwrap()]);
    let f = p.dir.path().join("plan/stages/B.md");
    std::fs::write(&f, std::fs::read_to_string(&f).unwrap().replace("depends: [A]", "depends: [A, GONE]")).unwrap();
    let o = p.run(&["--json", "validate"]);
    assert_eq!(o.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["issues"][0]["code"], "BROKEN_DEPEND");
    let v = p.json(&["validate", "--fix"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["fixed"].as_array().unwrap().len(), 1);
}

#[test]
fn not_a_project() {
    let d = tempfile::tempdir().unwrap();
    let o = pathloom_cmd().arg("--project").arg(d.path()).args(["--json", "next"]).output().unwrap();
    assert_eq!(o.status.code(), Some(1));
    let e: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["code"], "NOT_FOUND");
}

#[test]
fn claims_and_log_commands() {
    let p = Proj::new();
    let file = p.dir.path().join("spec.yaml");
    std::fs::write(&file, SPEC).unwrap();
    p.json(&["--author", "agent:Claude", "apply", file.to_str().unwrap()]);

    let c = p.json(&["--author", "agent:Claude", "task", "claim", "A-01", "--ttl", "10m", "--note", "working"]);
    assert_eq!(c["task_id"], "A-01");
    assert_eq!(c["agent"], "claude");
    assert_eq!(c["note"], "working");

    // another agent: conflict with structured error, and the task is hidden from `next`
    let o = p.run(&["--json", "--author", "codex", "task", "claim", "A-01"]);
    assert!(!o.status.success());
    let e: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["code"], "CLAIMED");
    assert_eq!(e["details"]["by"], "claude");
    assert_eq!(e["details"]["task_id"], "A-01");
    assert_eq!(p.json(&["--author", "codex", "next"])["tasks"].as_array().unwrap().len(), 0);
    assert_eq!(p.json(&["--author", "claude", "next"])["tasks"][0]["claimed_by"], "claude");

    let list = p.json(&["claims"]);
    assert_eq!(list["claims"].as_array().unwrap().len(), 1);
    assert_eq!(list["claims"][0]["agent"], "claude");

    // release by a stranger needs --force
    assert!(!p.run(&["--author", "codex", "task", "release", "A-01"]).status.success());
    p.json(&["--author", "codex", "task", "release", "A-01", "--force"]);
    assert_eq!(p.json(&["claims"])["claims"].as_array().unwrap().len(), 0);

    // done releases
    p.json(&["--author", "claude", "task", "claim", "A-01"]);
    p.json(&["--author", "claude", "task", "done", "A-01"]);
    assert_eq!(p.json(&["claims"])["claims"].as_array().unwrap().len(), 0);

    let log = p.json(&["log", "--limit", "50"]);
    let actions: Vec<&str> = log["entries"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert_eq!(actions, ["task done", "claim_task", "release_task", "claim_task", "apply"]);
    let first_apply = &log["entries"][4];
    assert_eq!((first_apply["author"].as_str(), first_apply["source"].as_str()), (Some("claude"), Some("cli")));
    assert_eq!(first_apply["stages"], serde_json::json!(["A", "B"]));
    assert_eq!(first_apply["files"][0], "plan/stages/A.md");
    assert_eq!(log["entries"][2]["author"], "codex");
    let only_b = p.json(&["log", "--stage", "B"]);
    assert_eq!(only_b["entries"].as_array().unwrap().len(), 1);
    assert!(p.run(&["log"]).status.success());
}

/// The board shows what an agent works on only through its claim: `next` tells agents to claim, closing an
/// unclaimed task says so, and `heartbeat <ID>` claims a task the agent skipped claiming.
#[test]
fn agents_are_nudged_to_claim() {
    let p = Proj::new();
    let file = p.dir.path().join("spec.yaml");
    std::fs::write(&file, SPEC).unwrap();
    p.json(&["--author", "claude", "apply", file.to_str().unwrap()]);

    assert!(p.json(&["--author", "claude", "next"])["hint"].as_str().unwrap().contains("claim"));

    // heartbeat with a task id the agent does not hold: claims it, note included, logged as claim_task
    let hb = p.json(&["--author", "claude", "task", "heartbeat", "A-01", "--note", "reading the spec"]);
    assert_eq!(hb["claimed"], "A-01");
    let list = p.json(&["claims"]);
    assert_eq!(list["claims"][0]["task_id"], "A-01");
    assert_eq!(list["claims"][0]["note"], "reading the spec");
    assert_eq!(p.json(&["log"])["entries"][0]["action"], "claim_task");
    assert!(p.json(&["--author", "claude", "next"]).get("hint").is_none(), "no nudge while the agent holds a task");

    // claimed, then done: no hint
    let done = p.json(&["--author", "claude", "task", "done", "A-01"]);
    assert!(done.get("hint").is_none(), "{done}");

    // done without a claim (task done and apply tasks_done): hint; human output prints it too
    p.json(&["--author", "claude", "task", "undo", "A-01"]);
    let done = p.json(&["--author", "claude", "task", "done", "A-01"]);
    assert!(done["hint"].as_str().unwrap().starts_with("A-01 closed without a claim"));
    let o = p.run(&["--author", "claude", "task", "undo", "A-01"]);
    assert!(o.status.success());
    let o = p.run(&["--author", "claude", "task", "done", "A-01"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("hint: A-01 closed without a claim"));
    p.json(&["--author", "claude", "task", "undo", "A-01"]);
    std::fs::write(&file, "stages:
  - {id: A, tasks_done: [A-01]}
").unwrap();
    let v = p.json(&["--author", "claude", "apply", file.to_str().unwrap()]);
    assert!(v["hint"].as_str().unwrap().contains("A-01"));
}

#[test]
fn log_failure_is_only_a_warning() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    // a directory where the log file should be: appending fails
    let log = p.dir.path().join(".pathloom/log/agent.jsonl");
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir_all(&log).unwrap();
    let o = p.run(&["--json", "task", "add", "A", "one"]);
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["task_id"], "A-01");
    assert!(v["log_warning"].as_str().unwrap().contains("activity log not written"));
    assert!(String::from_utf8_lossy(&o.stderr).contains("warning:"));
}

#[test]
fn info_json_has_protocol_and_capabilities() {
    let p = Proj::new();
    let v = p.json(&["info"]);
    assert_eq!(v["protocol"], "pathloom/1");
    assert_eq!(v["name"], "demo");
    assert!(v["capabilities"].as_array().unwrap().iter().any(|c| c == "events"));
    let human = p.run(&["info"]);
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("protocol: pathloom/1") && text.contains("capabilities:"), "{text}");
}

#[test]
fn agent_set_list_remove() {
    let p = Proj::new();
    let v = p.json(&["agent", "set", "claude-code", "--name", "Claude", "--color", "#d97757", "--avatar", "🤖"]);
    assert_eq!(v["agent"]["kind"], "agent");
    p.json(&["agent", "set", "maestro", "--name", "Maestro", "--kind", "orchestrator"]);
    p.json(&["agent", "set", "claude-code", "--color", "#fff"]); // merge keeps name
    let v = p.json(&["agent", "list"]);
    assert_eq!(v["agents"][0]["name"], "Claude");
    assert_eq!(v["agents"][0]["color"], "#fff");
    assert_eq!(v["agents"][1]["kind"], "orchestrator");
    assert!(!p.run(&["agent", "set", "x", "--color", "red"]).status.success());
    assert!(!p.run(&["agent", "set", "Bad Id"]).status.success());
    p.json(&["agent", "remove", "maestro"]);
    assert!(!p.run(&["agent", "remove", "maestro"]).status.success());
    assert_eq!(p.json(&["agent", "list"])["agents"].as_array().unwrap().len(), 1);
    assert_eq!(p.json(&["log", "--limit", "1"])["entries"][0]["action"], "agent remove");
}

#[test]
fn task_claim_with_session() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    p.json(&["task", "add", "A", "one", "--direct"]);
    let v = p.json(&[
        "--author", "maestro", "task", "claim", "A-01", "--session-client", "maestro", "--session-id", "sess_1",
        "--session-url", "maestro://session/sess_1", "--session-title", "Implement auth",
    ]);
    assert_eq!(v["session"]["id"], "sess_1");
    assert_eq!(p.json(&["stage", "show", "A"])["sessions"][0]["title"], "Implement auth");
    assert_eq!(p.json(&["log", "--limit", "1"])["entries"][0]["session"]["client"], "maestro");
    // --session-client alone, and invalid sessions, are errors
    assert!(!p.run(&["task", "claim", "A-01", "--session-client", "maestro"]).status.success());
    assert!(!p.run(&["task", "claim", "A-01", "--session-client", "M", "--session-id", "1"]).status.success());
}

#[test]
fn skill_install_refuses_overwrite_without_force() {
    let p = Proj::new();
    let file = p.dir.path().join(".agents/skills/pathloom/SKILL.md");
    let v = p.json(&["skill", "install"]);
    assert!(v["path"].as_str().unwrap().ends_with("SKILL.md"));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("---") && text.contains("pathloom"), "{text}");
    std::fs::write(&file, "mine").unwrap();
    let o = p.run(&["--json", "skill", "install"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("ALREADY_EXISTS"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    p.json(&["skill", "install", "--force"]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    p.json(&["skill", "install", "--dir", "custom/skills"]);
    assert!(p.dir.path().join("custom/skills/pathloom/SKILL.md").is_file());
    assert!(!p.run(&["skill", "install", "--dir", "../out"]).status.success());
}

#[test]
fn init_agents_skill() {
    let d = tempfile::tempdir().unwrap();
    let o = pathloom_cmd()
        .arg("--project")
        .arg(d.path())
        .args(["init", "--agents-skill"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(d.path().join(".agents/skills/pathloom/SKILL.md").is_file());
}

#[test]
fn init_template_and_user_templates() {
    let d = tempfile::tempdir().unwrap();
    let tdir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        pathloom_cmd()
            .env("PATHLOOM_TEMPLATES_DIR", tdir.path())
            .arg("--project")
            .arg(d.path())
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    assert!(!run(&["init", "--template", "nope"]).status.success());
    assert!(!d.path().join(".pathloom").exists());
    let o = run(&["init", "--template", "book", "--lang", "uk"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let n = |o: &Output| serde_json::from_slice::<Value>(&o.stdout).unwrap();
    assert_eq!(run(&["validate"]).status.code(), Some(0));
    assert!(run(&["template", "save", "mine", "--title", "Mine"]).status.success());
    assert!(!run(&["template", "save", "Bad Name"]).status.success());
    let l = n(&run(&["template", "list"]));
    let ids: Vec<&str> = l["templates"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["product-launch", "book", "renovation", "course", "content-plan", "research", "test-plan", "design-sprint", "client-project", "software-feature", "mine"]);
    let a = n(&run(&["template", "apply", "mine"]));
    assert_eq!(a["report"]["created"].as_array().unwrap().len(), 8);
}

/// Spawn `pathloom watch --json`, return the child and a channel of its stdout lines.
fn spawn_watch(p: &Proj, extra: &[&str]) -> (std::process::Child, std::sync::mpsc::Receiver<String>) {
    use std::io::BufRead;
    let mut child = p.cmd(&["--json", "watch"]).args(extra).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            let _ = tx.send(l);
        }
    });
    (child, rx)
}

fn next_line(rx: &std::sync::mpsc::Receiver<String>, secs: u64) -> Option<Value> {
    rx.recv_timeout(std::time::Duration::from_secs(secs)).ok().map(|l| serde_json::from_str(&l).unwrap())
}

#[test]
fn watch_json_hello_then_stage_event() {
    let p = Proj::new();
    let (mut child, rx) = spawn_watch(&p, &[]);
    let hello = next_line(&rx, 10).expect("hello");
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["protocol"], "pathloom/1");
    assert!(p.run(&["stage", "add", "AUTH", "Authentication", "--direct"]).status.success());
    let mut seen = Vec::new();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut found = false;
    while std::time::Instant::now() < end {
        let Some(v) = next_line(&rx, 1) else { continue };
        if v["type"] == "stage" && v["key"] == "AUTH" {
            assert_eq!(v["change"], "created");
            found = true;
            break;
        }
        seen.push(v["type"].to_string());
    }
    let _ = child.kill();
    assert!(found, "no stage event; saw {seen:?}");
}

#[test]
fn watch_since_replays_log_then_goes_live() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    let (mut child, rx) = spawn_watch(&p, &["--since", "2000-01-01T00:00:00Z"]);
    assert_eq!(next_line(&rx, 10).expect("hello")["type"], "hello");
    let v = next_line(&rx, 10).expect("replayed entry");
    assert_eq!((v["type"].as_str(), v["entry"]["action"].as_str()), (Some("activity"), Some("stage add")));
    let _ = child.kill();
    // a future --since replays nothing; a malformed one is an error
    let (mut child, rx) = spawn_watch(&p, &["--since", "2999-01-01T00:00:00Z"]);
    assert_eq!(next_line(&rx, 10).expect("hello")["type"], "hello");
    assert!(next_line(&rx, 1).is_none());
    let _ = child.kill();
    assert!(!p.run(&["watch", "--since", "yesterday"]).status.success());
}

#[test]
fn proposal_subcommand_propose_flag_approve_reject_conflict() {
    let p = Proj::new();
    let file = p.dir.path().join("spec.yaml");
    std::fs::write(&file, "stages: [{id: A, title: Alpha, tasks: [one]}]").unwrap();
    // --propose works in auto mode too
    let v = p.json(&["apply", file.to_str().unwrap(), "--propose"]);
    assert_eq!(v["mode"], "proposed");
    let id = v["proposal_id"].as_str().unwrap().to_string();
    assert!(!p.dir.path().join("plan/stages/A.md").exists());
    let l = p.json(&["proposal", "list"]);
    assert_eq!(l["proposals"][0]["changes"][0]["path"], "plan/stages/A.md");

    let v = p.json(&["proposal", "approve", &id, "--comment", "ok"]);
    assert_eq!(v["state"], "approved");
    assert!(p.dir.path().join("plan/stages/A.md").exists());
    assert_eq!(p.json(&["proposal", "list", "--state", "approved"])["proposals"][0]["decision"]["comment"], "ok");
    assert!(p.json(&["proposal", "list"])["proposals"].as_array().unwrap().is_empty());

    // reject with a comment
    std::fs::write(&file, "stages: [{id: B, title: Beta}]").unwrap();
    let id = p.json(&["apply", file.to_str().unwrap(), "--propose"])["proposal_id"].as_str().unwrap().to_string();
    let v = p.json(&["proposal", "reject", &id, "--comment", "no"]);
    assert_eq!(v["state"], "rejected");
    assert_eq!(p.json(&["proposal", "list", "--state", "rejected"])["proposals"][0]["decision"]["comment"], "no");

    // a stage edited after the proposal: conflict, exit code 1, nothing applied
    std::fs::write(&file, "stages: [{id: A, tasks: [two]}]").unwrap();
    let id = p.json(&["apply", file.to_str().unwrap(), "--propose"])["proposal_id"].as_str().unwrap().to_string();
    p.json(&["task", "add", "A", "sneaky"]);
    let o = p.run(&["--json", "proposals", "accept", &id]);
    assert!(!o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["state"], "conflict");
    assert_eq!(p.json(&["proposal", "list", "--state", "conflict"])["proposals"].as_array().unwrap().len(), 1);
}

#[test]
fn approvals_decisions_and_inbox_via_cli() {
    let p = Proj::new();
    let file = p.dir.path().join("s.yaml");
    std::fs::write(
        &file,
        "stages:\n  - {id: APPR, title: Approvals, tasks: [Icon]}\n  - {id: DECIDE, title: Decisions, tasks: [Database]}\n  - {id: DEV, title: Dev, tasks: [Build]}\n",
    )
    .unwrap();
    p.json(&["apply", file.to_str().unwrap()]);

    // the human CLI is not limited by require_approval
    assert_eq!(p.json(&["approval", "require", "on"])["require_approval"], true);
    assert_eq!(p.json(&["info"])["require_approval"], true);
    let v = p.json(&["task", "done", "DEV-01"]);
    assert_eq!(v["done"], true);
    assert!(p.json(&["info"])["capabilities"].as_array().unwrap().iter().any(|c| c == "inbox"));

    p.json(&["approval", "request", "APPR-01", "--file", "shots/a.png", "--note", "New icon"]);
    assert_eq!(p.json(&["inbox"])["items"][0]["kind"], "approval");
    p.json(&["approval", "reject", "APPR-01", "--reason", "off-theme", "--reason", "quality", "--comment", "Darker"]);
    let a = &p.json(&["approval", "list", "--state", "rejected"])["approvals"][0];
    assert_eq!((a["reasons"][1].as_str(), a["comment"].as_str(), a["by"].as_str()), (Some("quality"), Some("Darker"), Some("me")));
    let st = p.json(&["stage", "show", "APPR"]);
    assert_eq!(st["tasks"][0]["done"], false);
    assert_eq!(st["comments"][0]["text"], "rejected APPR-01 [off-theme, quality]: Darker");
    p.json(&["approval", "request", "APPR-01"]);
    p.json(&["approval", "approve", "APPR-01"]);
    assert_eq!(p.json(&["stage", "show", "APPR"])["tasks"][0]["done"], true);

    p.json(&["decision", "ask", "DECIDE-01", "--question", "Which DB?", "--option", "SQLite|local", "--option", "Postgres", "--recommended", "0"]);
    let inbox = p.json(&["inbox"]);
    assert_eq!((inbox["count"].as_u64(), inbox["items"][0]["task_id"].as_str()), (Some(1), Some("DECIDE-01")));
    assert!(String::from_utf8_lossy(&p.run(&["decisions", "--md"]).stdout).trim().is_empty());
    p.json(&["decision", "answer", "DECIDE-01", "SQLite"]);
    assert_eq!(p.json(&["inbox"])["count"], 0);
    let md = String::from_utf8_lossy(&p.run(&["decisions", "--md"]).stdout).replace("\r\n", "\n");
    let day = &p.json(&["decisions"])["decisions"][0]["at"].as_str().unwrap()[..10].to_string();
    assert_eq!(
        md.trim_end(),
        format!("## DECIDE-01 — Which DB?\n- Decision: SQLite\n- By/when: me, {day}\n- Options: SQLite (recommended), Postgres")
    );
}

#[test]
fn status_commits_and_usage_quota() {
    let p = Proj::new();
    let file = p.dir.path().join("s.yaml");
    std::fs::write(&file, "stages: [{id: A, title: Alpha, tasks: [one, two]}]").unwrap();
    p.json(&["apply", file.to_str().unwrap()]);
    let v = p.json(&["task", "claim", "A-01", "--by", "opus", "--parent", "lead", "--branch", "feat/x", "--worktree", "wt/a"]);
    assert_eq!((v["by"].as_str(), v["worktree"].as_str()), (Some("opus"), Some("wt/a")));
    assert_eq!(p.json(&["claims"])["claims"][0]["stale"], false);
    let v = p.json(&["task", "status", "A-01", "pushed", "--branch", "feat/x", "--sha", "3f2a9c1", "--evidence", "shots/a.png"]);
    assert_eq!(v["status"]["step"], "pushed");
    assert!(!p.run(&["task", "status", "A-01", "pushed", "--sha", "xyz"]).status.success());
    assert!(!p.run(&["task", "status", "A-01", "nope"]).status.success());
    p.json(&["usage", "--tokens-in", "10", "--tokens-out", "2", "--task", "A-01", "--model", "opus"]);
    p.json(&["usage", "--percent-weekly", "30", "--resets-at", "2026-11-27T00:00:00Z"]);
    p.json(&["usage", "--percent-weekly", "55"]);
    let u = p.json(&["usage"]);
    assert_eq!(u["by_stage_model"]["A"]["opus"]["tokens_in"], 10);
    assert_eq!(u["quota"].as_object().unwrap().values().next().unwrap()["percent_weekly"], 55.0);

    // commits need git: the temp project becomes a repo (skipped when git is missing)
    let git = |args: &[&str]| {
        Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(p.dir.path())
            .output()
    };
    if git(&["init", "-q"]).is_ok_and(|o| o.status.success()) {
        git(&["add", "-A"]).unwrap();
        git(&["commit", "-q", "-m", "A-01: first"]).unwrap();
        git(&["commit", "-q", "--allow-empty", "-m", "unrelated"]).unwrap();
        git(&["commit", "-q", "--allow-empty", "-m", "ZZ-01: unknown stage"]).unwrap();
        let v = p.json(&["commits"]);
        let list = v["commits"].as_array().unwrap();
        assert_eq!(list.len(), 1, "{v}");
        assert_eq!(list[0]["tasks"][0], "A-01");
        assert_eq!(p.json(&["commits", "--stage", "B"])["commits"].as_array().unwrap().len(), 0);
    }
}

#[test]
fn today_and_digest_json() {
    let p = Proj::new();
    let spec = "stages:\n  - {id: LATE, title: Late, tasks: [a], due: '2000-01-01'}\n  - {id: B, title: Beta, depends: [LATE], tasks: [b]}\n";
    let f = p.dir.path().join("spec.yaml");
    std::fs::write(&f, spec).unwrap();
    assert!(p.run(&["apply", f.to_str().unwrap()]).status.success());
    let v = p.json(&["today"]);
    assert_eq!(v["days"], 1);
    assert_eq!(v["overdue"][0]["key"], "LATE");
    assert_eq!(v["blocked"][0]["key"], "B");
    assert_eq!(p.json(&["today", "--week"])["days"], 7);
    let d = p.json(&["digest", "--since", "24h"]);
    assert_eq!(d["stuck"]["overdue"][0]["key"], "LATE");
    assert!(d["done"].as_array().unwrap().is_empty());
    let md = String::from_utf8(p.run(&["digest", "--md"]).stdout).unwrap();
    assert!(md.starts_with("## Digest ") && md.contains("### Overdue"), "{md}");
    assert!(!p.run(&["digest", "--since", "nope"]).status.success());
}

fn err_json(o: &std::process::Output) -> Value {
    assert!(!o.status.success());
    serde_json::from_slice(&o.stderr).unwrap()
}

#[test]
fn session_set_upserts_and_logs_only_on_state_change() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    p.json(&["task", "add", "A", "one"]);
    let set = |state: &str| {
        p.json(&["session", "set", "--client", "maestro", "--id", "s1", "--url", "maestro://s/1", "--title", "Auth", "--state", state, "--task", "A-01"])
    };
    assert_eq!(set("working")["changed"], true);
    assert_eq!(set("working")["changed"], false);
    assert_eq!(set("waiting")["changed"], true);
    let s = &p.json(&["stage", "show", "A"])["sessions"][0];
    assert_eq!((s["state"].as_str(), s["url"].as_str()), (Some("waiting"), Some("maestro://s/1")));
    assert!(s["state_at"].is_string());
    let log = p.json(&["log"]);
    let n = log["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "update_session").count();
    assert_eq!(n, 2, "one entry per state change: {log}");
    let bad = p.run(&["--json", "session", "set", "--client", "m", "--id", "1", "--state", "busy", "--task", "A-01"]);
    assert_eq!(err_json(&bad)["code"], "INVALID_SPEC");
    let none = p.run(&["--json", "session", "set", "--client", "m", "--id", "1", "--state", "done"]);
    assert_eq!(err_json(&none)["code"], "INVALID_SPEC");
}

#[test]
fn second_answer_is_already_decided() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    p.json(&["task", "add", "A", "one"]);
    p.json(&["task", "add", "A", "two"]);
    p.json(&["approval", "request", "A-01"]);
    p.json(&["approval", "approve", "A-01"]);
    let e = err_json(&p.run(&["--json", "approval", "reject", "A-01", "--reason", "quality"]));
    assert_eq!(e["code"], "ALREADY_DECIDED");
    assert_eq!((e["details"]["by"].as_str(), e["details"]["state"].as_str()), (Some("me"), Some("approved")));
    assert!(e["details"]["at"].is_string());

    p.json(&["decision", "ask", "A-02", "--question", "Which?", "--option", "X", "--option", "Y"]);
    p.json(&["decision", "answer", "A-02", "X"]);
    let e = err_json(&p.run(&["--json", "decision", "answer", "A-02", "Y"]));
    assert_eq!(e["code"], "ALREADY_DECIDED");
    assert_eq!(e["details"]["choice"], "X");
}

#[test]
fn task_done_run_is_recorded_by_pathloom_not_self_reported() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    p.json(&["task", "add", "A", "one"]);
    // commit, branch and log cannot be given with --run: Pathloom fills them from git and writes the log itself
    for flag in [["--branch", "feat/x"], ["--commit", "3f2a9c1"], ["--log", "x.log"]] {
        let o = p.cmd(&["task", "done", "A-01", "--run", "exit 0", flag[0], flag[1]]).current_dir(p.dir.path()).output().unwrap();
        assert!(!o.status.success(), "{flag:?} must be refused");
    }
    let o = p.cmd(&["--json", "task", "done", "A-01", "--run", "echo proof", "--summary", "ok"]).current_dir(p.dir.path()).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let ev = &p.json(&["stage", "show", "A"])["evidence"]["A-01"];
    assert_eq!((ev["run_by_pathloom"].as_bool(), ev["summary"].as_str()), (Some(true), Some("ok")));
    let log = ev["log"].as_str().unwrap();
    assert!(log.starts_with(".pathloom/checks/") && std::fs::read_to_string(p.dir.path().join(log)).unwrap().contains("proof"));
}

#[test]
fn watch_rejects_unknown_type() {
    let p = Proj::new();
    assert_eq!(err_json(&p.run(&["--json", "watch", "--type", "stage,bogus"]))["code"], "INVALID_SPEC");
}

#[test]
fn add_schedule_and_export_html() {
    let p = Proj::new();
    let spec = "stages:\n  - {id: AUTH, title: Authorization, estimate: 3, tasks: [a]}\n  - {id: UI, title: Interface, depends: [AUTH], tasks: [b]}\n";
    let f = p.dir.path().join("spec.yaml");
    std::fs::write(&f, spec).unwrap();
    assert!(p.run(&["apply", f.to_str().unwrap()]).status.success());
    let d = p.json(&["add", "add task \"Fix <login>\" to stage auth tomorrow for me"]);
    assert_eq!((d["title"].as_str(), d["stage"].as_str(), d["applied"].as_bool()), (Some("Fix <login>"), Some("AUTH"), Some(false)));
    assert!(p.run(&["add", "do it", "--yes"]).status.code() != Some(0), "no stage must fail");
    let d = p.json(&["add", "add task \"Fix <login>\" to stage auth tomorrow", "--yes"]);
    assert_eq!(d["applied"], true, "{d}");
    assert!(d["due"].is_string());
    let s = p.json(&["schedule"]);
    let item = |k: &str| s["items"].as_array().unwrap().iter().find(|i| i["key"] == k).unwrap().clone();
    assert_eq!((item("AUTH")["estimate"].as_u64(), item("UI")["critical"].as_bool()), (Some(3), Some(true)));
    assert!(item("AUTH")["slack"].is_i64());
    let out = p.dir.path().join("plan.html");
    assert!(p.run(&["export", "html", "-o", out.to_str().unwrap()]).status.success());
    let html = std::fs::read_to_string(out).unwrap();
    assert!(html.contains("Fix &lt;login&gt;") && html.contains("<svg") && !html.contains("<login>"), "{html}");
}

#[test]
fn deeplink_prints_and_parses() {
    let p = Proj::new();
    let l = p.json(&["deeplink"])["link"].as_str().unwrap().to_string();
    assert_eq!(pathloom_core::link::parse_link(&l).unwrap().stage, None);
    let l = p.json(&["deeplink", "A-02"])["link"].as_str().unwrap().to_string();
    let t = pathloom_core::link::parse_link(&l).unwrap();
    assert_eq!((t.stage.as_deref(), t.task.as_deref()), (Some("A"), Some("A-02")));
    assert!(!p.run(&["deeplink", "bad key"]).status.success());
}

#[test]
fn export_import_history_and_revert() {
    let p = Proj::new();
    let f = p.dir.path().join("spec.yaml");
    std::fs::write(&f, SPEC).unwrap();
    assert!(p.run(&["apply", f.to_str().unwrap()]).status.success());

    let md = String::from_utf8(p.run(&["export", "md"]).stdout).unwrap();
    assert!(md.contains("## A: Alpha") && md.contains("- [ ] two") && md.contains("Depends: A"), "{md}");
    let csv_path = p.dir.path().join("plan.csv");
    assert!(p.run(&["export", "csv", "-o", csv_path.to_str().unwrap()]).status.success());
    assert!(std::fs::read_to_string(&csv_path).unwrap().starts_with("stage_id,stage_title,"));
    let gh: Value = serde_json::from_slice(&p.run(&["export", "github"]).stdout).unwrap();
    assert_eq!(gh.as_array().unwrap().len(), 2);

    // import with dry-run writes nothing, then for real (new stage keys, no collision with A and B)
    let mdf = p.dir.path().join("in.md");
    std::fs::write(&mdf, "## Launch\n- [x] announce\n- [ ] celebrate\n").unwrap();
    let v = p.json(&["import", "md", mdf.to_str().unwrap(), "--dry-run"]);
    assert_eq!(v["mode"], "dry_run");
    assert_eq!(p.json(&["stage", "list"])["stages"].as_array().unwrap().len(), 2);
    let v = p.json(&["import", "md", mdf.to_str().unwrap()]);
    assert_eq!(v["mode"], "applied");
    assert_eq!(p.json(&["stage", "list"])["stages"].as_array().unwrap().len(), 3);

    // history lists the import; reverting removes the stage again
    let h = p.json(&["history"]);
    assert_eq!(h["entries"][0]["action"], "import");
    let id = h["entries"][0]["id"].as_str().unwrap().to_string();
    assert!(p.run(&["revert", &id]).status.success());
    assert_eq!(p.json(&["stage", "list"])["stages"].as_array().unwrap().len(), 2);
    assert_eq!(p.json(&["history"])["entries"][0]["action"], "revert");
    // the old entry cannot be reverted twice any more: files no longer equal "after"
    let o = p.run(&["--json", "revert", &id]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("CONFLICT"));
}

#[test]
fn gate_run_needs_allow_listed_check() {
    let p = Proj::new();
    let spec = "stages:\n  - {id: G, title: Gate, kind: gate, check: \"echo gate-ok\"}\n";
    let mut c = p.cmd(&["--json", "apply", "-", "--direct"]);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(spec.as_bytes()).unwrap();
    assert!(ch.wait_with_output().unwrap().status.success());
    let e = err_json(&p.run(&["--json", "gate", "run", "G"]));
    assert_eq!(e["code"], "FORBIDDEN");
    assert!(e["message"].as_str().unwrap().contains("pathloom checks add \"echo gate-ok\""), "{e}");
    p.json(&["checks", "add", "echo gate-ok"]);
    let o = p.cmd(&["--json", "gate", "run", "G"]).current_dir(p.dir.path()).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn git_in(dir: &std::path::Path, args: &[&str]) -> Option<Output> {
    Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().ok()
}

#[test]
fn task_done_link_show_and_export_format() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    p.json(&["task", "add", "A", "post"]);
    assert!(!p.run(&["task", "done", "A-01", "--summary", "x"]).status.success(), "--summary alone is refused");
    p.json(&["task", "done", "A-01", "--link", "https://example.com/post/42", "--summary", "published"]);
    let v = p.json(&["task", "show", "A-01"]);
    assert_eq!((v["done"].as_bool(), v["evidence"]["link"].as_str()), (Some(true), Some("https://example.com/post/42")));
    let text = String::from_utf8(p.run(&["task", "show", "A-01"]).stdout).unwrap();
    assert!(text.contains("[x] A-01 post") && text.contains("proof: https://example.com/post/42"), "{text}");
    assert!(!p.run(&["task", "show", "A-99"]).status.success());
    let a = String::from_utf8(p.run(&["export", "--format", "md"]).stdout).unwrap();
    assert_eq!(a, String::from_utf8(p.run(&["export", "md"]).stdout).unwrap());
    assert!(a.contains("- [x] post"), "{a}");
}

#[test]
fn review_pass_with_open_findings_needs_force() {
    let p = Proj::new();
    p.json(&["stage", "add", "A", "Alpha", "--direct"]);
    p.json(&["task", "add", "A", "one"]);
    p.json(&["review", "A-01", "--finding", "race"]);
    let e = err_json(&p.run(&["--json", "review", "A-01", "--pass"]));
    assert_eq!(e["code"], "OPEN_FINDINGS");
    assert_eq!(p.json(&["review", "A-01", "--pass", "--force"])["passed"], true);
}

#[test]
fn stage_list_in_plan_order_and_blocked_claim_warns_owner_tasks_no_hint() {
    let p = Proj::new();
    p.json(&["stage", "add", "ZED", "First", "--direct"]);
    p.json(&["stage", "add", "ABC", "Second", "--after", "ZED", "--direct"]);
    p.json(&["task", "add", "ZED", "z"]);
    p.json(&["task", "add", "ABC", "a"]);
    let v = p.json(&["stage", "list"]);
    assert_eq!((v["stages"][0]["key"].as_str(), v["stages"][1]["key"].as_str()), (Some("ZED"), Some("ABC")));
    let c = p.json(&["task", "claim", "ABC-01"]);
    assert!(c["warning"].as_str().unwrap().contains("blocked") && c["warning"].as_str().unwrap().contains("ZED"), "{c}");
    // owner's own stage: no claim hint
    p.json(&["stage", "add", "OWN", "Mine", "--who", "me", "--direct"]);
    p.json(&["task", "add", "OWN", "o"]);
    let o = p.json(&["--author", "claude", "task", "done", "OWN-01"]);
    assert!(o.get("hint").is_none(), "{o}");
    let n = p.json(&["next"]);
    assert!(n["tasks"].as_array().unwrap().iter().any(|t| t["task_id"] == "ZED-01"));
}

#[test]
fn bad_depends_names_the_accepted_forms_and_next_shows_soft() {
    let p = Proj::new();
    let mut c = p.cmd(&["--json", "apply", "-", "--direct"]);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(b"stages:\n  - {id: A, title: A, depends: [[X]]}\n").unwrap();
    let e = err_json(&{ ch.wait_with_output().unwrap() });
    assert!(e["message"].as_str().unwrap().contains("{id: AUTH, soft: true}"), "{e}");
    p.json(&["stage", "add", "API", "Api", "--direct"]);
    p.json(&["task", "add", "API", "t"]);
    let spec = "stages:\n  - {id: UI, title: Ui, depends: [{id: API, soft: true}], tasks: [x]}\n";
    let f = p.dir.path().join("s.yaml");
    std::fs::write(&f, spec).unwrap();
    assert!(p.run(&["apply", f.to_str().unwrap(), "--direct"]).status.success());
    let text = String::from_utf8(p.run(&["next"]).stdout).unwrap();
    assert!(text.contains("after: API (soft)"), "{text}");
}

#[test]
fn auto_commit_switch_commits_project_toml_and_report_md_uk() {
    let p = Proj::new();
    if git_in(p.dir.path(), &["init", "-q"]).is_some_and(|o| o.status.success()) {
        git_in(p.dir.path(), &["config", "user.name", "t"]);
        git_in(p.dir.path(), &["config", "user.email", "t@t"]);
        git_in(p.dir.path(), &["config", "commit.gpgsign", "false"]);
        git_in(p.dir.path(), &["add", "-A"]);
        git_in(p.dir.path(), &["commit", "-q", "-m", "init"]);
        let v = p.json(&["git", "auto-commit", "on"]);
        assert!(v["commit"].is_string(), "{v}");
        let st = git_in(p.dir.path(), &["status", "--porcelain", "--untracked-files=no"]).unwrap();
        assert!(st.stdout.is_empty(), "{}", String::from_utf8_lossy(&st.stdout));
    }
    let md = String::from_utf8(p.run(&["report", "--md", "--lang", "uk"]).stdout).unwrap();
    assert!(md.starts_with("Цього тижня: зроблено 0"), "{md}");
    assert!(String::from_utf8(p.run(&["report"]).stdout).unwrap().starts_with("This week"));
}

//! Spawns `pathloom mcp` and talks newline-delimited JSON-RPC over stdio.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// The binary with a fixed language: templates and reports default to the system language.
fn pathloom_cmd() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pathloom"));
    c.env("LC_ALL", "en_US.UTF-8");
    c
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    next_id: u64,
}

impl Client {
    fn start(dir: &std::path::Path, extra: &[&str]) -> Client {
        let mut c = pathloom_cmd();
        c.arg("--project").arg(dir).arg("mcp").args(extra);
        Client::spawn(c)
    }

    /// Server launched in `cwd` without `--project` (the project is found from there).
    fn start_in(cwd: &std::path::Path) -> Client {
        let mut c = pathloom_cmd();
        c.arg("mcp").current_dir(cwd);
        Client::spawn(c)
    }

    fn spawn(mut c: Command) -> Client {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    let _ = tx.send(v);
                }
            }
        });
        Client { child, stdin, rx, next_id: 1 }
    }

    fn send(&mut self, v: &Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let v = self.rx.recv_timeout(Duration::from_secs(20)).expect("no response from server");
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    fn handshake(&mut self) -> Value {
        let r = self.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test-client", "version": "1"}}),
        );
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        r
    }

    /// A tool the server does not list (read-only server, writer): the call is a protocol error.
    fn not_offered(&mut self, name: &str, args: Value) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        assert!(r["error"].is_object(), "{name} must not be offered: {r}");
    }

    fn call(&mut self, name: &str, args: Value) -> (bool, Value) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        let text = res["content"][0]["text"].as_str().unwrap_or("null");
        (res["isError"] == json!(true), serde_json::from_str(text).unwrap_or(Value::Null))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn project() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    pathloom_core_init(d.path());
    d
}

fn pathloom_core_init(p: &std::path::Path) {
    assert!(pathloom_cmd().arg("--project").arg(p).args(["init", "--name", "demo"]).status().unwrap().success());
}

#[test]
fn initialize_list_tools_and_call() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    let init = c.handshake();
    assert_eq!(init["result"]["serverInfo"]["name"], "pathloom");
    assert!(init["result"]["capabilities"]["tools"].is_object());

    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["project_info", "list_stages", "get_stage", "next", "search", "apply", "set_task", "add_comment", "layout_board", "validate"] {
        assert!(names.contains(&n), "missing tool {n}: {names:?}");
    }

    let (err, v) = c.call("project_info", json!({}));
    assert!(!err);
    assert_eq!(v["name"], "demo");

    let spec = json!({"stages": [{"id": "A", "title": "Alpha", "tasks": ["one"]}, {"id": "B", "title": "Beta", "depends": ["A"]}]});
    let (err, v) = c.call("apply", json!({"spec": spec, "dry_run": true}));
    assert!(!err, "{v}");
    assert_eq!(v["mode"], "dry_run");
    assert!(!d.path().join("plan/stages/A.md").exists());
    let (err, v) = c.call("apply", json!({"spec": "stages: [{id: A, title: Alpha, tasks: [one]}]"}));
    assert!(!err, "{v}");
    assert_eq!(v["report"]["created"][0], "A");

    let (_, v) = c.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["hash"].as_str().unwrap().len(), 64);
    let (err, v) = c.call("set_task", json!({"task_id": "A-01", "done": true}));
    assert!(!err);
    assert_eq!(v["stage"]["status"], "done");
    let (err, v) = c.call("add_comment", json!({"stage": "A", "text": "hi"}));
    assert!(!err);
    assert_eq!(v["author"], "agent:test-client");
    let (_, v) = c.call("search", json!({"query": "alp"}));
    assert_eq!(v["results"][0]["stage"], "A");
    let (_, v) = c.call("list_stages", json!({"status": "done"}));
    assert_eq!(v["total"], 1);
    let (_, v) = c.call("next", json!({}));
    assert_eq!(v["tasks"].as_array().unwrap().len(), 0);
    let (_, v) = c.call("validate", json!({}));
    assert_eq!(v["ok"], true);

    // structured errors
    let (err, v) = c.call("get_stage", json!({"key": "NOPE"}));
    assert!(err);
    assert_eq!(v["code"], "NOT_FOUND");
    let (err, v) = c.call("apply", json!({"spec": {"stages": [{"id": "A", "depends": ["A"]}]}}));
    assert!(err);
    assert_eq!(v["code"], "CYCLE");
    let (err, v) = c.call("apply", json!({"spec": {"bogus": 1}}));
    assert!(err);
    assert_eq!(v["code"], "INVALID_SPEC");

    // resources
    let r = c.request("resources/list", json!({}));
    assert_eq!(r["result"]["resources"].as_array().unwrap().len(), 4);
    let r = c.request("resources/read", json!({"uri": "pathloom://guide/workflow"}));
    assert!(r["result"]["contents"][0]["text"].as_str().unwrap().contains("Recommended workflow"));
    let r = c.request("resources/read", json!({"uri": "pathloom://schema/spec"}));
    assert!(r["result"]["contents"][0]["text"].as_str().unwrap().contains("tasks_done"));
}

#[test]
fn read_only_blocks_writes() {
    let d = project();
    let mut c = Client::start(d.path(), &["--read-only"]);
    c.handshake();
    c.not_offered("apply", json!({"spec": {"stages": [{"id": "A", "title": "A"}]}}));
    c.not_offered("set_task", json!({"task_id": "A-01", "done": true}));
    c.not_offered("layout_board", json!({}));
    // tools/list: read tools only
    let tools = c.request("tools/list", json!({}))["result"]["tools"].clone();
    assert!(!tools.as_array().unwrap().is_empty());
    for t in tools.as_array().unwrap() {
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{} listed on a read-only server", t["name"]);
    }
    let (err, _) = c.call("project_info", json!({}));
    assert!(!err);
}

impl Client {
    fn handshake_as(&mut self, name: &str) {
        self.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": name, "version": "1"}}),
        );
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }
}

#[test]
fn two_agents_claim_conflict_and_activity() {
    let d = project();
    let mut a = Client::start(d.path(), &[]);
    a.handshake_as("Claude Code");
    let mut b = Client::start(d.path(), &[]);
    b.handshake_as("codex");

    let tools = a.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["claim_task", "release_task", "activity"] {
        assert!(names.contains(&n), "missing tool {n}");
    }

    let spec = json!({"stages": [{"id": "A", "title": "Alpha", "who": "ai:claude-code", "tasks": ["one", "two"]}]});
    let (err, v) = a.call("apply", json!({"spec": spec}));
    assert!(!err, "{v}");

    let (err, v) = a.call("claim_task", json!({"task_id": "A-01", "ttl_minutes": 5, "note": "mine"}));
    assert!(!err, "{v}");
    assert_eq!(v["agent"], "claude-code");

    // second agent: CLAIMED with details, and the task is hidden from `next`
    let (err, v) = b.call("claim_task", json!({"task_id": "A-01"}));
    assert!(err);
    assert_eq!(v["code"], "CLAIMED");
    assert_eq!(v["details"]["task_id"], "A-01");
    assert_eq!(v["details"]["by"], "claude-code");
    assert!(v["details"]["expires_at"].as_str().unwrap().ends_with('Z'));
    let (err, v) = b.call("release_task", json!({"task_id": "A-01"}));
    assert!(err);
    assert_eq!(v["code"], "CLAIMED");
    let (_, v) = b.call("next", json!({}));
    let ids: Vec<&str> = v["tasks"].as_array().unwrap().iter().map(|t| t["task_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["A-02"]);
    // first agent sees its own claim first
    let (_, v) = a.call("next", json!({}));
    assert_eq!(v["tasks"][0]["task_id"], "A-01");
    assert_eq!(v["tasks"][0]["claimed_by"], "claude-code");
    let (_, v) = a.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["claims"][0]["task_id"], "A-01");

    // done releases the claim
    let (err, _) = a.call("set_task", json!({"task_id": "A-01", "done": true}));
    assert!(!err);
    let (_, v) = a.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["claims"].as_array().unwrap().len(), 0);
    let (err, v) = b.call("claim_task", json!({"task_id": "A-02"}));
    assert!(!err, "{v}");

    // activity shows both agents, newest first
    let (_, v) = b.call("activity", json!({}));
    let e = v["entries"].as_array().unwrap();
    let rows: Vec<(&str, &str, &str)> =
        e.iter().map(|x| (x["author"].as_str().unwrap(), x["source"].as_str().unwrap(), x["action"].as_str().unwrap())).collect();
    assert_eq!(
        rows,
        [("codex", "mcp", "claim_task"), ("claude-code", "mcp", "task done"), ("claude-code", "mcp", "claim_task"), ("claude-code", "mcp", "apply")]
    );
    let (_, v) = b.call("activity", json!({"limit": 1, "stage": "A"}));
    assert_eq!(v["entries"].as_array().unwrap().len(), 1);
    let (_, v) = b.call("activity", json!({"stage": "NOPE"}));
    assert_eq!(v["entries"].as_array().unwrap().len(), 0);

    // guide explains the protocol
    let r = a.request("resources/read", json!({"uri": "pathloom://guide/workflow"}));
    let text = r["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(text.contains("claim_task") && text.contains("ai:<name>"));
}

#[test]
fn read_only_blocks_claims() {
    let d = project();
    let mut c = Client::start(d.path(), &["--read-only"]);
    c.handshake();
    c.not_offered("claim_task", json!({"task_id": "A-01"}));
    let (err, _) = c.call("activity", json!({}));
    assert!(!err);
}

#[test]
fn project_info_protocol_capabilities_and_read_only() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let (_, v) = c.call("project_info", json!({}));
    assert_eq!(v["protocol"], "pathloom/1");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["agent_changes"], "auto");
    assert_eq!(v["agents"], json!([]));
    let caps: Vec<&str> = v["capabilities"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert!(caps.contains(&"sessions") && caps.contains(&"agents") && caps.contains(&"events"), "{caps:?}");
    let mut ro = Client::start(d.path(), &["--read-only"]);
    ro.handshake();
    let (_, v) = ro.call("project_info", json!({}));
    assert_eq!(v["capabilities"], json!(pathloom_core::capabilities(true)));
    for c in ["approvals", "decisions", "proposals", "history", "templates"] {
        assert!(v["capabilities"].as_array().unwrap().contains(&json!(c)), "{c}");
    }
    for c in ["client_answers", "quick_add", "telegram"] {
        assert!(caps.contains(&c), "{c}");
    }
    let (err, v) = ro.call("make_link", json!({"id": "A-01"}));
    assert!(!err, "{v}");
    assert!(v["link"].as_str().unwrap().ends_with("&stage=A&task=A-01"), "{v}");
    assert!(ro.call("make_link", json!({"id": "bad id"})).0);
    let (err, v) = ro.call("list_commits", json!({}));
    assert!(!err, "{v}");
    assert!(v["commits"].is_array());
    ro.not_offered("set_task_status", json!({"task_id": "A-01", "status": "pushed"}));
    ro.not_offered("register_agent", json!({"name": "X"}));
    let (err, _) = ro.call("list_agents", json!({}));
    assert!(!err);
}

#[test]
fn register_agent_self_only_with_two_identities() {
    let d = project();
    let mut a = Client::start(d.path(), &[]);
    a.handshake_as("Claude Code");
    let mut b = Client::start(d.path(), &[]);
    b.handshake_as("maestro");
    let (err, v) = a.call("register_agent", json!({"name": "Claude", "color": "#d97757", "avatar": "🤖"}));
    assert!(!err, "{v}");
    assert_eq!(v["agent"]["id"], "claude-code");
    let (err, v) = b.call("register_agent", json!({"name": "Maestro", "color": "#3fb6f2", "kind": "orchestrator"}));
    assert!(!err, "{v}");
    assert_eq!(v["agent"]["id"], "maestro");
    // a second call merges: only the given fields change
    let (_, v) = a.call("register_agent", json!({"color": "#fff"}));
    let agent = &v["agent"];
    assert_eq!((agent["name"].as_str(), agent["color"].as_str(), agent["avatar"].as_str()), (Some("Claude"), Some("#fff"), Some("🤖")));
    // invalid input is rejected and changes nothing
    let (err, v) = a.call("register_agent", json!({"color": "red"}));
    assert!(err);
    assert_eq!(v["code"], "INVALID_SPEC");
    let (_, v) = b.call("list_agents", json!({}));
    let ids: Vec<&str> = v["agents"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude-code", "maestro"]);
    assert_eq!(v["agents"][0]["color"], "#fff");
    let (_, v) = b.call("project_info", json!({}));
    assert_eq!(v["agents"].as_array().unwrap().len(), 2);
    let (_, v) = b.call("activity", json!({}));
    assert_eq!(v["entries"][0]["action"], "register_agent");
}

#[test]
fn claim_with_session_is_logged_and_linked() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    c.handshake_as("maestro");
    c.call("apply", json!({"spec": "stages: [{id: A, title: Alpha, tasks: [one]}]"}));
    let session = json!({"client": "maestro", "id": "sess_8f2", "url": "maestro://session/sess_8f2", "title": "Implement auth"});
    let (err, v) = c.call("claim_task", json!({"task_id": "A-01", "session": session}));
    assert!(!err, "{v}");
    assert_eq!(v["session"]["id"], "sess_8f2");
    let (_, v) = c.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["sessions"][0]["client"], "maestro");
    assert_eq!(v["claims"][0]["session"]["id"], "sess_8f2");
    let (_, v) = c.call("activity", json!({"limit": 1}));
    assert_eq!(v["entries"][0]["session"]["url"], "maestro://session/sess_8f2");
    // another mutating tool accepts a session too; a bad one is rejected before anything changes
    let (err, _) = c.call("set_task", json!({"task_id": "A-01", "done": true, "session": {"client": "maestro", "id": "s2"}}));
    assert!(!err);
    let (_, v) = c.call("activity", json!({"limit": 1}));
    assert_eq!(v["entries"][0]["session"]["id"], "s2");
    let (err, v) = c.call("add_comment", json!({"stage": "A", "text": "x", "session": {"client": "m", "id": "1", "url": "javascript://x"}}));
    assert!(err);
    assert_eq!(v["code"], "INVALID_SPEC");
}

#[test]
fn apply_propose_then_list_and_decide() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let spec = json!({"stages": [{"id": "A", "title": "Alpha", "tasks": ["one"]}]});
    let (err, v) = c.call("apply", json!({"spec": spec, "propose": true}));
    assert!(!err, "{v}");
    assert_eq!(v["mode"], "proposed");
    let id = v["proposal_id"].as_str().unwrap().to_string();
    assert!(!d.path().join("plan/stages/A.md").exists());

    let (_, v) = c.call("list_proposals", json!({}));
    assert_eq!(v["proposals"][0]["id"], id.as_str());
    assert_eq!(v["proposals"][0]["changes"][0]["path"], "plan/stages/A.md");
    assert!(v["proposals"][0]["decision"].is_null());

    // relaying a human's answer is off by default
    let (err, v) = c.call("decide_proposal", json!({"id": id, "approve": true, "human": "alice"}));
    assert!(err && v["code"] == "FORBIDDEN", "{v}");
    enable_client_answers(d.path());
    // never on its own proposal, whoever it names as the human
    let (err, v) = c.call("decide_proposal", json!({"id": id, "approve": true, "human": "alice"}));
    assert!(err && v["code"] == "FORBIDDEN", "{v}");
    assert!(!d.path().join("plan/stages/A.md").exists());
    // another client relays the owner's answer
    let mut other = Client::start(d.path(), &[]);
    other.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "maestro", "version": "1"}}),
    );
    other.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let (err, v) = other.call("decide_proposal", json!({"id": id, "approve": true, "human": "alice", "comment": "go"}));
    assert!(!err, "{v}");
    assert_eq!(v["state"], "approved");
    assert!(d.path().join("plan/stages/A.md").exists());
    let (_, v) = c.call("list_proposals", json!({"state": "approved"}));
    assert_eq!(v["proposals"][0]["decision"]["comment"], "go");
    let (_, v) = c.call("list_proposals", json!({}));
    assert!(v["proposals"].as_array().unwrap().is_empty());
    let (err, _) = c.call("list_proposals", json!({"state": "bogus"}));
    assert!(err);
}

fn cli(dir: &std::path::Path, args: &[&str]) {
    let o = pathloom_cmd().arg("--project").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn require_approval_review_and_approval_tools() {
    let d = project();
    cli(d.path(), &["approval", "require", "on"]);
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["request_approval", "get_approvals", "ask_decision", "list_decisions"] {
        assert!(names.contains(&n), "missing tool {n}");
    }
    assert!(!names.contains(&"decide_approval"), "agents cannot approve themselves");
    let spec = json!({"stages": [
        {"id": "APPR", "title": "Approvals", "tasks": ["Icon"]},
        {"id": "DECIDE", "title": "Decisions", "tasks": ["DB"]},
        {"id": "DEV", "title": "Dev", "tasks": ["Build", "Ship"]}]});
    assert!(!c.call("apply", json!({"spec": spec})).0);

    // set_task done -> review, evidence kept, not done
    let ev = json!({"command": "cargo test", "exit_code": 0});
    let (err, v) = c.call("set_task", json!({"task_id": "DEV-01", "done": true, "evidence": ev}));
    assert!(!err, "{v}");
    assert_eq!((v["state"].as_str(), v["done"].clone()), (Some("review"), json!(false)));
    let (_, st) = c.call("get_stage", json!({"key": "DEV"}));
    assert_eq!(st["tasks"][0]["done"], false);
    assert_eq!(st["evidence"]["DEV-01"]["command"], "cargo test");
    assert_eq!(st["taskInfo"]["DEV-01"]["approval"]["state"], "pending");
    assert_eq!(st["status"], "active");

    // apply tasks_done by an agent -> review as well
    let (err, v) = c.call("apply", json!({"spec": {"stages": [{"id": "DEV", "tasks_done": ["DEV-02"]}]}}));
    assert!(!err, "{v}");
    assert_eq!((v["state"].as_str(), v["review"][0].as_str()), (Some("review"), Some("DEV-02")));
    assert_eq!(c.call("get_stage", json!({"key": "DEV"})).1["tasks"][1]["done"], false);

    // request_approval, the owner rejects in the CLI, the agent reads reasons and comment
    let (err, v) = c.call("request_approval", json!({"task_id": "APPR-01", "files": ["shots/a.png"], "note": "icon"}));
    assert!(!err, "{v}");
    let (_, v) = c.call("get_approvals", json!({"state": "pending"}));
    assert_eq!(v["approvals"].as_array().unwrap().len(), 3);
    cli(d.path(), &["approval", "reject", "APPR-01", "--reason", "scale", "--comment", "Too big"]);
    let (_, v) = c.call("get_approvals", json!({"state": "rejected"}));
    let a = &v["approvals"][0];
    assert_eq!((a["task_id"].as_str(), a["reasons"][0].as_str(), a["comment"].as_str()), (Some("APPR-01"), Some("scale"), Some("Too big")));
    assert_eq!(a["files"][0], "shots/a.png");

    // decisions
    let q = json!({"task_id": "DECIDE-01", "question": "Which DB?", "options": [{"label": "SQLite"}, {"label": "Postgres", "description": "server"}], "recommended": 0});
    let (err, v) = c.call("ask_decision", q);
    assert!(!err, "{v}");
    assert_eq!(c.call("list_decisions", json!({"open": true})).1["decisions"].as_array().unwrap().len(), 1);
    cli(d.path(), &["decision", "answer", "DECIDE-01", "Postgres"]);
    let (_, v) = c.call("list_decisions", json!({}));
    assert_eq!(v["decisions"][0]["choice"], "Postgres");
    assert_eq!(c.call("list_decisions", json!({"open": true})).1["decisions"].as_array().unwrap().len(), 0);
    assert_eq!(c.call("get_stage", json!({"key": "DECIDE"})).1["taskInfo"]["DECIDE-01"]["decision"]["choice"], "Postgres");

    // read-only server: write tools refuse, reads work
    let mut r = Client::start(d.path(), &["--read-only"]);
    r.handshake();
    r.not_offered("request_approval", json!({"task_id": "DEV-01"}));
    assert!(!r.call("get_approvals", json!({})).0);
}

#[test]
fn delegation_status_and_usage_tools() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    c.handshake_as("worker");
    c.call("apply", json!({"spec": "stages: [{id: A, title: Alpha, tasks: [one]}]"}));
    let (err, v) = c.call("claim_task", json!({"task_id": "A-01", "by": "opus", "parent": "lead", "branch": "feat/x"}));
    assert!(!err, "{v}");
    assert_eq!((v["by"].as_str(), v["parent"].as_str(), v["branch"].as_str()), (Some("opus"), Some("lead"), Some("feat/x")));
    let (_, v) = c.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["claims"][0]["by"], "opus");
    let (err, v) = c.call(
        "set_task_status",
        json!({"task_id": "A-01", "status": "pushed", "branch": "feat/x", "sha": "3f2a9c1", "evidence": ["shots/x.png"]}),
    );
    assert!(!err, "{v}");
    assert_eq!(v["status"]["step"], "pushed");
    let (_, v) = c.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["taskInfo"]["A-01"]["status"]["sha"], "3f2a9c1");
    let (err, v) = c.call("set_task_status", json!({"task_id": "A-01", "status": "pushed", "sha": "nothex1"}));
    assert!(err && v["code"] == "INVALID_SPEC");
    let (err, _) = c.call("set_task_status", json!({"task_id": "A-01", "status": "flying"}));
    assert!(err);
    let (err, _) = c.call("set_task", json!({"task_id": "A-01", "done": true, "evidence": {"command": "x", "exit_code": 0, "commit": "zz"}}));
    assert!(err);
    let (err, v) = c.call("set_task", json!({"task_id": "A-01", "done": true, "evidence": {"command": "x", "exit_code": 0, "commit": "3F2A9C1"}}));
    assert!(!err, "{v}");
    let (_, v) = c.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["evidence"]["A-01"]["commit"], "3f2a9c1");
    let (err, v) = c.call("report_usage", json!({"tokens_in": 10, "tokens_out": 5, "task_id": "A-01", "model": "opus"}));
    assert!(!err, "{v}");
    let (_, v) = c.call("activity", json!({"limit": 1}));
    assert_eq!((v["entries"][0]["tasks"][0].as_str(), v["entries"][0]["stages"][0].as_str()), (Some("A-01"), Some("A")));
    let (err, _) = c.call("report_usage", json!({"percent_weekly": 42.5, "resets_at": "2026-11-27T00:00:00Z"}));
    assert!(!err);
    let (err, _) = c.call("report_usage", json!({"percent_weekly": 101}));
    assert!(err);
    let (err, _) = c.call("report_usage", json!({"task_id": "A-99"}));
    assert!(err);
}

fn enable_client_answers(dir: &std::path::Path) {
    pathloom_core::Project::open(dir).unwrap().set_allow_client_answers(true).unwrap();
}

#[test]
fn update_session_tool_upserts_and_logs_on_change() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let spec = json!({"stages": [{"id": "A", "title": "Alpha", "tasks": ["one"]}]});
    assert!(!c.call("apply", json!({"spec": spec})).0);
    let s = |state: &str| json!({"session": {"client": "maestro", "id": "s1", "url": "maestro://s/1", "state": state}, "task_id": "A-01"});
    let (err, v) = c.call("update_session", s("working"));
    assert!(!err, "{v}");
    assert_eq!(v["changed"], true);
    assert_eq!(c.call("update_session", s("working")).1["changed"], false);
    assert_eq!(c.call("update_session", s("blocked")).1["changed"], true);
    let no_target = c.call("update_session", json!({"session": {"client": "maestro", "id": "s1"}}));
    assert_eq!(no_target.1["code"], "INVALID_SPEC");
    let (_, st) = c.call("get_stage", json!({"key": "A"}));
    assert_eq!((st["sessions"][0]["state"].as_str(), st["sessions"][0]["url"].as_str()), (Some("blocked"), Some("maestro://s/1")));
    let (_, log) = c.call("activity", json!({}));
    assert_eq!(log["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "update_session").count(), 2);

    // any mutating call that carries a session with a state updates it too
    let sess = json!({"client": "maestro", "id": "s1", "state": "done"});
    assert!(!c.call("add_comment", json!({"stage": "A", "text": "hi", "session": sess})).0);
    assert_eq!(c.call("get_stage", json!({"key": "A"})).1["sessions"][0]["state"], "done");

    let mut r = Client::start(d.path(), &["--read-only"]);
    r.handshake();
    r.not_offered("update_session", s("working"));
}

#[test]
fn client_answers_forbidden_then_allowed_and_first_wins() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let spec = json!({"stages": [{"id": "APPR", "title": "Approvals", "tasks": ["Icon", "Logo"]}, {"id": "DECIDE", "title": "Decisions", "tasks": ["DB"]}]});
    assert!(!c.call("apply", json!({"spec": spec})).0);
    assert!(!c.call("request_approval", json!({"task_id": "APPR-01"})).0);
    assert!(!c.call("request_approval", json!({"task_id": "APPR-02"})).0);
    let q = json!({"task_id": "DECIDE-01", "question": "Which DB?", "options": [{"label": "SQLite"}, {"label": "Postgres"}]});
    assert!(!c.call("ask_decision", q).0);

    // off by default
    let (err, v) = c.call("respond_approval", json!({"task_id": "APPR-01", "approve": true, "human": "alice"}));
    assert!(err);
    assert_eq!(v["code"], "FORBIDDEN");
    assert_eq!(c.call("answer_decision", json!({"task_id": "DECIDE-01", "choice": "SQLite", "human": "alice"})).1["code"], "FORBIDDEN");

    enable_client_answers(d.path());
    // `human` is required, 1-64 chars and not the agent itself
    for human in ["", "   ", "test-client", "Test-Client"] {
        let (err, v) = c.call("respond_approval", json!({"task_id": "APPR-01", "approve": true, "human": human}));
        assert!(err, "{human:?}: {v}");
    }
    assert!(c.call("respond_approval", json!({"task_id": "APPR-01", "approve": true, "human": "x".repeat(65)})).0);
    assert!(c.call("respond_approval", json!({"task_id": "APPR-01", "approve": true})).0);

    let (err, v) = c.call("respond_approval", json!({"task_id": "APPR-01", "approve": true, "human": "alice"}));
    assert!(!err, "{v}");
    assert_eq!((v["state"].as_str(), v["by"].as_str()), (Some("approved"), Some("test-client:alice")));
    let (_, a) = c.call("get_approvals", json!({"state": "approved"}));
    assert_eq!(a["approvals"][0]["by"], "test-client:alice");

    // first answer wins
    let (err, v) = c.call("respond_approval", json!({"task_id": "APPR-01", "approve": false, "human": "bob"}));
    assert!(err);
    let by = v["details"]["by"].as_str();
    assert_eq!((v["code"].as_str(), by, v["details"]["state"].as_str()), (Some("ALREADY_DECIDED"), Some("test-client:alice"), Some("approved")));

    // rejection relayed
    let rej = json!({"task_id": "APPR-02", "approve": false, "reasons": ["quality"], "comment": "Redo", "human": "bob"});
    let (err, v) = c.call("respond_approval", rej);
    assert!(!err, "{v}");
    assert_eq!(c.call("get_approvals", json!({"state": "rejected"})).1["approvals"][0]["comment"], "Redo");

    let (err, v) = c.call("answer_decision", json!({"task_id": "DECIDE-01", "choice": "SQLite", "human": "alice"}));
    assert!(!err, "{v}");
    assert_eq!(c.call("list_decisions", json!({})).1["decisions"][0]["by"], "test-client:alice");
    let (err, v) = c.call("answer_decision", json!({"task_id": "DECIDE-01", "choice": "Postgres", "human": "bob"}));
    assert!(err);
    assert_eq!((v["code"].as_str(), v["details"]["choice"].as_str()), (Some("ALREADY_DECIDED"), Some("SQLite")));
    // re-asking cannot wipe the answer either
    let q = json!({"task_id": "DECIDE-01", "question": "Really?", "options": [{"label": "Postgres"}]});
    assert_eq!(c.call("ask_decision", q).1["code"], "ALREADY_DECIDED");

    // an answer given in the CLI first also wins
    cli(d.path(), &["approval", "request", "APPR-02"]);
    cli(d.path(), &["approval", "approve", "APPR-02"]);
    assert_eq!(c.call("respond_approval", json!({"task_id": "APPR-02", "approve": false, "human": "alice"})).1["code"], "ALREADY_DECIDED");

    let mut r = Client::start(d.path(), &["--read-only"]);
    r.handshake();
    r.not_offered("answer_decision", json!({"task_id": "DECIDE-01", "choice": "x", "human": "alice"}));
}

#[test]
fn export_import_and_revert_tools() {
    let d = project();
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let (err, v) = c.call("import_tasks", json!({"format": "csv", "text": "Name,Status\nWrite docs,Done\nShip,Todo\n"}));
    assert!(!err, "{v}");
    let (_, v) = c.call("export_plan", json!({"format": "md"}));
    assert!(v["text"].as_str().unwrap().contains("- [x] Write docs"), "{v}");
    assert!(c.call("export_plan", json!({"format": "pdf"})).0);
    let (_, h) = c.call("list_history", json!({}));
    let id = h["entries"][0]["id"].as_str().unwrap().to_string();
    let (err, v) = c.call("revert_change", json!({"id": id}));
    assert!(!err, "{v}");
    let (_, v) = c.call("export_plan", json!({"format": "csv"}));
    assert_eq!(v["text"].as_str().unwrap().lines().count(), 1); // header only
    let (err, v) = c.call("revert_change", json!({"id": id}));
    assert!(err && v["code"] == "CONFLICT", "{v}");
    let mut ro = Client::start(d.path(), &["--read-only"]);
    ro.handshake();
    assert!(!ro.call("list_history", json!({})).0);
    ro.not_offered("revert_change", json!({"id": id}));

    // in review mode an agent cannot undo changes behind the owner's back
    let mut p = pathloom_core::Project::open(d.path()).unwrap();
    p.set_agent_changes(pathloom_core::AgentChanges::Review).unwrap();
    let (_, h) = c.call("list_history", json!({}));
    let newest = h["entries"][0]["id"].as_str().unwrap().to_string();
    let (err, v) = c.call("revert_change", json!({"id": newest}));
    assert!(err && v["code"] == "FORBIDDEN", "{v}");
}

#[test]
fn m11_tools_profiles_run_check_review_and_shots() {
    let d = project();
    let spec = d.path().join("spec.yaml");
    std::fs::write(&spec, "stages: [{id: A, title: Alpha, tasks: [one, two]}, {id: BUGS, title: Bugs}]").unwrap();
    cli(d.path(), &["apply", spec.to_str().unwrap()]);
    cli(d.path(), &["checks", "add", "echo hi"]);
    let outside = tempfile::tempdir().unwrap(); // a file outside the project is copied into it
    let img = outside.path().join("shot.png");
    std::fs::write(&img, PNG).unwrap();
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let tools = c.request("tools/list", json!({}));
    let list = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(list.len(), 45);
    for t in list {
        let a = &t["annotations"];
        for h in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
            assert!(a[h].is_boolean(), "{} lacks {h}", t["name"]);
        }
        assert!(a["title"].is_string(), "{} lacks a title", t["name"]);
    }

    // run_check: allow-list, evidence flag, closing the task
    let (err, v) = c.call("run_check", json!({"command": "rm -rf /"}));
    assert!(err && v["code"] == "FORBIDDEN" && v["message"].as_str().unwrap().contains("pathloom checks add"), "{v}");
    let (err, v) = c.call("run_check", json!({"command": "echo hi", "task_id": "A-01"}));
    assert!(!err && v["passed"] == true && v["task"]["done"] == true && v["tail"].as_str().unwrap().contains("hi"), "{v}");
    let (_, v) = c.call("get_stage", json!({"key": "A"}));
    assert_eq!(v["evidence"]["A-01"]["run_by_pathloom"], true);

    // evidence an agent sends never claims run_by_pathloom
    let (err, v) = c.call("set_task", json!({"task_id": "A-02", "done": true, "evidence": {"command": "cargo test", "exit_code": 0, "run_by_pathloom": true}}));
    assert!(!err, "{v}");
    let (_, v) = c.call("get_stage", json!({"key": "A"}));
    assert!(v["evidence"]["A-02"].get("run_by_pathloom").is_none(), "{v}");

    // review rounds and screenshots
    let (err, v) = c.call("review_task", json!({"task_id": "BUGS-01", "findings": [{"text": "Race", "severity": "high"}]}));
    assert!(err, "no such task yet: {v}");
    c.call("apply", json!({"spec": "stages: [{id: BUGS, tasks: [fix]}]"}));
    let (err, v) = c.call("review_task", json!({"task_id": "BUGS-01", "findings": [{"text": "Race", "severity": "high"}]}));
    assert!(!err && v["round"] == 1 && v["passed"] == false && v["open"].as_array().unwrap().len() == 1, "{v}");
    let (err, v) = c.call("review_task", json!({"task_id": "BUGS-01", "passed": true}));
    assert!(err && v["code"] == "OPEN_FINDINGS", "{v}");
    let (_, v) = c.call("review_task", json!({"task_id": "BUGS-01", "fixed": [1], "passed": true}));
    assert!(v["passed"] == true && v["open"].as_array().unwrap().is_empty(), "{v}");
    let (err, v) = c.call("add_artifact", json!({"task_id": "BUGS-01", "path": img.to_str().unwrap(), "label": "after", "theme": "dark"}));
    assert!(!err && v["shot"]["path"].as_str().unwrap().starts_with(".pathloom/artifacts/BUGS-01/"), "{v}");

    // resume and report
    let (err, v) = c.call("resume", json!({}));
    assert!(!err && v["project"]["name"] == "demo" && v["stages"]["total"] == 2, "{v}");
    let (err, v) = c.call("report", json!({"days": 7}));
    assert!(!err && v["done_count"].as_u64().unwrap() >= 2 && v["text"].as_str().unwrap().starts_with("This week: done"), "{v}");
}

#[test]
fn tools_profile_core_and_unknown_names() {
    let d = project();
    let mut c = Client::start(d.path(), &["--tools", "core"]);
    c.handshake();
    let tools = c.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 14, "{names:?}");
    assert!(names.contains(&"resume") && names.contains(&"run_check") && !names.contains(&"list_templates"));
    let out = pathloom_cmd().arg("--project").arg(d.path()).args(["mcp", "--tools", "nope"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown tool `nope`"));
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-bytes";

#[test]
fn review_fixes_exit_code_conn_claims_and_own_review() {
    let d = project();
    let spec = d.path().join("spec.yaml");
    std::fs::write(&spec, "stages: [{id: A, title: Alpha, tasks: [one, two]}]").unwrap();
    cli(d.path(), &["apply", spec.to_str().unwrap()]);
    cli(d.path(), &["task", "claim", "A-02"]); // a CLI claim: no connection
    let mut c = Client::start(d.path(), &[]);
    let init = c.handshake();
    // a missing exit_code is an error, never a pass; a link needs none
    let (err, v) = c.call("set_task", json!({"task_id": "A-01", "done": true, "evidence": {"command": "cargo test"}}));
    assert!(err && v["code"] == "INVALID_SPEC" && v["message"].as_str().unwrap().contains("exit_code"), "{v}");
    // claims made through this connection carry its id (only they are kept alive); CLI claims do not
    let (err, _) = c.call("claim_task", json!({"task_id": "A-01"}));
    assert!(!err);
    let claims: Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".pathloom/claims.json")).unwrap()).unwrap();
    let conn_of = |id: &str| claims["claims"].as_array().unwrap().iter().find(|c| c["task_id"] == id).unwrap()["conn"].clone();
    assert!(conn_of("A-01").as_str().is_some_and(|s| s.len() >= 8), "{claims}");
    assert!(conn_of("A-02").is_null(), "a CLI claim has no connection");
    // the agent that holds the claim cannot pass its own review
    let (err, _) = c.call("review_task", json!({"task_id": "A-01", "findings": [{"text": "x"}]}));
    assert!(!err, "annotations stay direct");
    let (err, v) = c.call("review_task", json!({"task_id": "A-01", "passed": true}));
    assert!(err && v["code"] == "FORBIDDEN", "{v}");
    cli(d.path(), &["review", "A-01", "--fixed", "1", "--pass"]); // the owner (CLI) can
    // set_gate and release_task say they can destroy state
    let tools = c.request("tools/list", json!({}));
    for n in ["set_gate", "release_task"] {
        let t = tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == n).unwrap();
        assert_eq!(t["annotations"]["destructiveHint"], true, "{n}");
    }
    // server instructions point at a tool the core profile has
    assert!(init["result"]["instructions"].as_str().unwrap().contains("Start with resume"), "{init}");
}

#[test]
fn worktree_launch_uses_the_main_plan_and_reports_the_worktree_only_there() {
    let ok = |args: &[&str], dir: &std::path::Path| {
        let o = Command::new("git").args(args).current_dir(dir).output();
        o.is_ok_and(|o| o.status.success())
    };
    let base = tempfile::tempdir().unwrap();
    let main = base.path().join("main");
    std::fs::create_dir_all(&main).unwrap();
    if !ok(&["init", "--quiet"], &main) {
        return;
    }
    for a in [["config", "user.name", "T"], ["config", "user.email", "t@t"], ["config", "commit.gpgsign", "false"]] {
        assert!(ok(&a, &main));
    }
    pathloom_core_init(&main);
    assert!(ok(&["add", "-f", ".pathloom/project.toml", "plan"], &main) && ok(&["commit", "--quiet", "-m", "init"], &main));
    let wt = base.path().join("wt");
    assert!(ok(&["worktree", "add", "--quiet", wt.to_str().unwrap()], &main));
    assert!(wt.join(".pathloom/project.toml").is_file(), "the worktree holds a committed copy");

    let mut c = Client::start_in(&wt);
    c.handshake();
    let (_, v) = c.call("project_info", json!({}));
    let canon = |s: &str| std::fs::canonicalize(s).unwrap();
    assert_eq!(canon(v["root"].as_str().unwrap()), std::fs::canonicalize(&main).unwrap(), "the main plan, not the copy");
    assert!(v["worktree"].is_string(), "{v}");
    // started in the project itself: no worktree field
    let mut m = Client::start_in(&main);
    m.handshake();
    let (_, v) = m.call("project_info", json!({}));
    assert!(v.get("worktree").is_none(), "{v}");
    // started in a subfolder of the project: still none
    std::fs::create_dir_all(main.join("sub")).unwrap();
    let mut sub = Client::start_in(&main.join("sub"));
    sub.handshake();
    let (_, v) = sub.call("project_info", json!({}));
    assert!(v.get("worktree").is_none(), "{v}");
}

#[test]
fn run_check_screenshots_check_magic_bytes_over_mcp() {
    let d = project();
    let spec = d.path().join("spec.yaml");
    std::fs::write(&spec, "stages: [{id: A, title: Alpha, tasks: [one]}]").unwrap();
    cli(d.path(), &["apply", spec.to_str().unwrap()]);
    let out = tempfile::tempdir().unwrap();
    std::fs::write(out.path().join("fake.png"), b"just text").unwrap();
    std::fs::write(out.path().join("real.png"), PNG).unwrap();
    let mut c = Client::start(d.path(), &[]);
    c.handshake();
    let (err, v) = c.call("add_artifact", json!({"task_id": "A-01", "path": out.path().join("fake.png").to_str().unwrap()}));
    assert!(err, "{v}");
    let (err, v) = c.call("add_artifact", json!({"task_id": "A-01", "path": out.path().join("real.png").to_str().unwrap()}));
    assert!(!err, "{v}");
    let (err, v) = c.call("add_artifact", json!({"task_id": "A-01/../../x", "path": out.path().join("real.png").to_str().unwrap()}));
    assert!(err, "{v}");
}

#[test]
fn core_tools_list_stays_small() {
    let d = project();
    let mut c = Client::start(d.path(), &["--tools", "core"]);
    c.handshake();
    let tools = c.request("tools/list", json!({}))["result"]["tools"].clone();
    let size = tools.to_string().len();
    assert!(size <= 18 * 1024, "core tools/list is {size} bytes");
}

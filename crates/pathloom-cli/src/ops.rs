//! Operations shared by the CLI and the MCP server. Everything returns JSON values and `ApiError`.

use pathloom_core::{
    AgentProfile, ApplyOptions, ApplySpec, Delegation, Error, Evidence, LogEntry, Project, SessionRef, Stage, StageView, Status, Who,
    capabilities, compute_statuses, stage_views,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

/// Structured error: `{code, message, details}` (spec §7.2).
#[derive(Debug, Clone)]
pub struct ApiError {
    pub code: &'static str,
    pub message: String,
    pub details: Value,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        ApiError { code, message: message.into(), details: Value::Null }
    }

    pub fn read_only() -> Self {
        Self::new("READ_ONLY", "server runs with --read-only; this tool changes files")
    }

    pub fn to_json(&self) -> Value {
        json!({"code": self.code, "message": self.message, "details": self.details})
    }
}

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        let message = e.to_string();
        let (code, details) = match &e {
            Error::NotFound(w) => ("NOT_FOUND", json!({"what": w})),
            Error::NotAProject => ("NOT_FOUND", Value::Null),
            Error::Cycle(nodes) => ("CYCLE", json!({"nodes": nodes})),
            Error::DuplicateKey(k) => ("DUPLICATE_KEY", json!({"key": k})),
            Error::Conflict { key } => ("CONFLICT", json!({"key": key})),
            Error::HistoryConflict { id, paths } => ("CONFLICT", json!({"id": id, "paths": paths})),
            Error::Claimed { task_id, by, expires_at } => {
                ("CLAIMED", json!({"task_id": task_id, "by": by, "expires_at": expires_at}))
            }
            Error::InvalidName(n) if looks_like_path_escape(n) => ("OUT_OF_PROJECT", json!({"name": n})),
            Error::OutsideProject(n) => ("OUT_OF_PROJECT", json!({"name": n})),
            Error::InvalidName(_)
            | Error::InvalidKey(_)
            | Error::InvalidSpec(_)
            | Error::Parse { .. }
            | Error::AlreadyInitialized(_) => ("INVALID_SPEC", Value::Null),
            Error::AlreadyDecided { what, by, at, value, .. } => {
                let k = if *what == "decision" { "choice" } else { "state" };
                ("ALREADY_DECIDED", json!({"by": by, "at": at, k: value}))
            }
            Error::Io(_) => ("IO_ERROR", Value::Null),
            Error::Git(_) => ("GIT_ERROR", Value::Null),
            Error::Forbidden(_) => ("FORBIDDEN", Value::Null),
        };
        ApiError { code, message, details }
    }
}

fn looks_like_path_escape(n: &str) -> bool {
    n.contains("..") || n.contains(['\\', ':']) || n.starts_with('/')
}

fn to_v<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// Absolute project root: `--project` or the current dir, then search upwards for `.pathloom/`.
pub fn locate_root(project: Option<&Path>) -> ApiResult<PathBuf> {
    let start = match project {
        Some(p) => std::path::absolute(p),
        None => std::env::current_dir(),
    }
    .map_err(|e| ApiError::new("IO_ERROR", e.to_string()))?;
    Ok(Project::find(&start)?.root)
}

/// Open the project and refuse a `plan_dir` that points outside the root.
pub fn open_project(root: &Path) -> ApiResult<Project> {
    // `Project::open` refuses a `plan_dir` outside the root (OUT_OF_PROJECT).
    Ok(Project::open(root)?)
}

pub fn parse_status(s: &str) -> ApiResult<Status> {
    serde_json::from_value(json!(s))
        .map_err(|_| ApiError::new("INVALID_SPEC", format!("unknown status `{s}` (done|active|ready|blocked)")))
}

pub fn parse_who(s: &str) -> ApiResult<Who> {
    Who::parse(s).map_err(|m| ApiError::new("INVALID_SPEC", m))
}

fn row(v: &StageView) -> Value {
    let s = &v.stage;
    json!({
        "key": s.key, "title": s.title, "kind": to_v(&s.kind), "status": to_v(&v.status),
        "progress": {"done": v.progress.0, "total": v.progress.1},
        "who": to_v(&s.who), "priority": to_v(&s.priority), "due": s.due,
    })
}

#[derive(Default)]
pub struct StageFilter {
    pub status: Option<Status>,
    pub who: Option<Who>,
    pub board: Option<String>,
    pub query: Option<String>,
}

/// Compact stage rows with offset pagination (`cursor` = offset). `limit` 0 = default 50, max 500.
pub fn list_stages(p: &Project, f: &StageFilter, limit: usize, cursor: Option<&str>) -> ApiResult<Value> {
    let on_board: Option<Vec<String>> = match &f.board {
        Some(b) => Some(
            p.load_board(b)?
                .elements
                .iter()
                .filter_map(|e| e.get("ref").and_then(Value::as_str).map(String::from))
                .collect(),
        ),
        None => None,
    };
    let q = f.query.as_deref().map(str::to_lowercase);
    let views: Vec<StageView> = stage_views(&pathloom_core::plan_sorted(p.load_stages()?))
        .into_iter()
        .filter(|v| f.status.is_none_or(|s| s == v.status))
        .filter(|v| f.who.as_ref().is_none_or(|w| *w == v.stage.who))
        .filter(|v| on_board.as_ref().is_none_or(|b| b.contains(&v.stage.key)))
        .filter(|v| q.as_ref().is_none_or(|q| v.stage.key.to_lowercase().contains(q) || v.stage.title.to_lowercase().contains(q)))
        .collect();
    let limit = if limit == 0 { 50 } else { limit.min(500) };
    let start = match cursor {
        None | Some("") => 0,
        Some(c) => c.parse::<usize>().map_err(|_| ApiError::new("INVALID_SPEC", format!("bad cursor `{c}`")))?,
    };
    let page: Vec<Value> = views.iter().skip(start).take(limit).map(row).collect();
    let end = start + page.len();
    Ok(json!({
        "stages": page, "total": views.len(),
        "next_cursor": (end < views.len()).then(|| end.to_string()),
    }))
}

pub fn get_stage(p: &Project, key: &str) -> ApiResult<Value> {
    let stage = p.load_stage(key)?;
    let hash = p.stage_hash(key)?;
    let all = p.load_stages()?;
    let view = stage_views(&all).into_iter().find(|v| v.stage.key == key);
    let mut v = to_v(&stage);
    if let (Some(view), Some(o)) = (view, v.as_object_mut()) {
        o.insert("status".into(), to_v(&view.status));
        o.insert("progress".into(), json!({"done": view.progress.0, "total": view.progress.1}));
    }
    let now = pathloom_core::now_secs();
    let claims: Vec<Value> = p
        .claims()?
        .into_iter()
        .filter(|c| stage_key(&c.task_id) == key)
        .map(|c| {
            let mut j = to_v(&c);
            j["connected"] = json!(c.is_connected(now));
            j
        })
        .collect();
    if let Some(o) = v.as_object_mut() {
        o.insert("hash".into(), json!(hash));
        o.insert("claims".into(), json!(claims));
        let runs: serde_json::Map<String, Value> =
            stage.task_ids().iter().filter_map(|t| crate::checks::run_stats(p, t).map(|s| (t.to_string(), s))).collect();
        if !runs.is_empty() {
            o.insert("run_stats".into(), Value::Object(runs));
        }
    }
    Ok(v)
}

/// One task in full (`pathloom task show`): title, state, note, files, proof, review, shots, claim, check history.
pub fn task_show(p: &Project, task_id: &str) -> ApiResult<Value> {
    let key = stage_key(task_id);
    let nf = || pathloom_core::Error::NotFound(format!("task {task_id}"));
    let stage = p.load_stage(&key).map_err(|_| nf())?;
    let task = stage.tasks.iter().flat_map(|t| std::iter::once(t).chain(t.sub.iter())).find(|t| t.id == task_id).ok_or_else(nf)?;
    let all = p.load_stages()?;
    let view = stage_views(&all).into_iter().find(|v| v.stage.key == key);
    let mut v = json!({
        "task_id": task_id, "title": task.title, "done": task.is_done(), "stage": key, "stage_title": stage.title,
        "stage_status": view.map(|v| to_v(&v.status)),
    });
    let info = stage.task_info.get(task_id).map(to_v).unwrap_or_else(|| json!({}));
    if let (Some(o), Some(i)) = (v.as_object_mut(), info.as_object()) {
        o.extend(i.iter().map(|(k, x)| (k.clone(), x.clone())));
    }
    if let Some(e) = stage.evidence.get(task_id) {
        v["evidence"] = to_v(e);
    }
    if let Some(c) = p.claims()?.into_iter().find(|c| c.task_id == task_id) {
        v["claim"] = to_v(&c);
    }
    if let Some(r) = crate::checks::run_stats(p, task_id) {
        v["run_stats"] = r;
    }
    Ok(v)
}

/// Stage counts per computed status.
fn stage_counts(stages: &[Stage]) -> Value {
    let statuses = compute_statuses(stages);
    let count = |s: Status| statuses.values().filter(|x| **x == s).count();
    json!({"total": stages.len(), "done": count(Status::Done), "active": count(Status::Active),
           "ready": count(Status::Ready), "blocked": count(Status::Blocked)})
}

pub fn project_info(p: &Project, read_only: bool) -> ApiResult<Value> {
    let (stages, unreadable) = p.load_stages_report()?;
    let mut info = json!({
        "name": p.config.name, "root": p.root.to_string_lossy(), "plan_dir": p.config.plan_dir,
        "protocol": pathloom_core::PROTOCOL, "version": env!("CARGO_PKG_VERSION"),
        "capabilities": capabilities(read_only),
        "agent_changes": to_v(&p.config.agent_changes), "require_evidence": p.config.require_evidence,
        "require_approval": p.config.require_approval,
        "read_only": read_only,
        "agents": p.agents()?,
        "boards": p.list_boards()?,
        "stages": stage_counts(&stages),
        "next": p.next_tasks(5)?,
        "waiting": p.waiting()?,
        "pending_proposals": p.list_proposals()?.len(),
        "unreadable_files": unreadable,
    });
    if let Some(w) = p.ignored_checks_warning() {
        info["warnings"] = json!([w]);
    }
    Ok(info)
}

pub fn search(p: &Project, query: &str, limit: usize) -> ApiResult<Value> {
    let q = query.to_lowercase();
    if q.trim().is_empty() {
        return Err(ApiError::new("INVALID_SPEC", "query must not be empty"));
    }
    let limit = if limit == 0 { 20 } else { limit.min(200) };
    let mut hits: Vec<Value> = Vec::new();
    let has = |s: &str| s.to_lowercase().contains(&q);
    'outer: for s in p.load_stages()? {
        let mut push = |kind: &str, id: &str, text: &str| hits.push(json!({"stage": s.key, "kind": kind, "id": id, "text": text}));
        if has(&s.key) || has(&s.title) {
            push("stage", &s.key, &s.title);
        } else if has(&s.description) {
            push("description", &s.key, &s.title);
        }
        for t in s.tasks.iter().flat_map(|t| std::iter::once(t).chain(t.sub.iter())) {
            if has(&t.title) {
                push("task", &t.id, &t.title);
            }
        }
        if hits.len() >= limit {
            break 'outer;
        }
    }
    hits.truncate(limit);
    Ok(json!({"query": query, "results": hits}))
}

/// Run an apply spec honoring `agent_changes`: review mode stores a proposal unless `direct`.
pub fn submit(p: &Project, spec: &ApplySpec, author: &str, dry_run: bool, direct: bool) -> ApiResult<Value> {
    submit_with(p, spec, author, dry_run, direct, false)
}

/// [`submit`] with `propose`: store a proposal whatever `agent_changes` says (`direct` is ignored then).
pub fn submit_with(p: &Project, spec: &ApplySpec, author: &str, dry_run: bool, direct: bool, propose: bool) -> ApiResult<Value> {
    use pathloom_core::AgentChanges;
    if dry_run {
        let r = p.apply(spec, &ApplyOptions { dry_run: true, author: author.into() })?;
        return Ok(json!({"mode": "dry_run", "report": r}));
    }
    if propose || (p.config.agent_changes == AgentChanges::Review && !direct) {
        let prop = p.propose(spec, author)?;
        return Ok(json!({"mode": "proposed", "proposal_id": prop.id, "report": prop.preview,
                         "note": "the plan is unchanged until a human approves this proposal (list_proposals shows the decision)"}));
    }
    let done: Vec<String> = spec.stages.iter().flat_map(|s| s.tasks_done.iter().cloned()).collect();
    let hint = unclaimed_hint(p, &normalize_agent(author), &done);
    let r = p.apply(spec, &ApplyOptions { dry_run: false, author: author.into() })?;
    let mut v = json!({"mode": "applied", "report": r});
    if let Some(h) = hint {
        v["hint"] = json!(h);
    }
    Ok(v)
}

/// Proposals by state (`pending` default): `{"proposals": [{id, author, created_at, preview, changes, decision}]}`.
pub fn list_proposals(p: &Project, state: Option<&str>) -> ApiResult<Value> {
    let filter = pathloom_core::ProposalFilter::parse(state.unwrap_or("pending"))?;
    let list: Vec<Value> = p
        .list_proposals_by(filter)?
        .into_iter()
        .map(|x| json!({"id": x.id, "author": x.author, "created_at": x.created_at, "preview": x.preview,
                        "changes": x.changes, "decision": x.decision}))
        .collect();
    Ok(json!({"proposals": list}))
}

/// A client relays a human's decision on a proposal (MCP `decide_proposal`): needs `allow_client_answers`,
/// `human` must not be the agent, and an agent can never decide its own proposal (`FORBIDDEN`).
pub fn decide_proposal_for(p: &Project, a: &Actor, id: &str, approve: bool, comment: Option<&str>, human: &str) -> ApiResult<Value> {
    let by = client_author(p, a, human)?;
    if normalize_agent(&p.proposal(id)?.author) == a.name {
        return Err(ApiError::new("FORBIDDEN", format!("{} cannot decide its own proposal {id}: the owner decides it", a.name)));
    }
    decide_proposal_as(p, a, "decide_proposal", id, approve, comment, &by)
}

/// Approve or reject a proposal and log it. A conflict is a result (`state: conflict`), not an error.
pub fn decide_proposal(p: &Project, a: &Actor, action: &str, id: &str, approve: bool, comment: Option<&str>) -> ApiResult<Value> {
    decide_proposal_as(p, a, action, id, approve, comment, &a.name)
}

fn decide_proposal_as(p: &Project, a: &Actor, action: &str, id: &str, approve: bool, comment: Option<&str>, by: &str) -> ApiResult<Value> {
    let prop = p.decide_proposal(id, approve, comment, by)?;
    let state = prop.decision.as_ref().map_or("", |d| d.state.as_str());
    let stages: Vec<String> = prop.preview.created.iter().chain(&prop.preview.updated).cloned().collect();
    let (summary, stages, files) = match state {
        "approved" => (format!("approved proposal {id}"), stages, prop.preview.files.clone()),
        "conflict" => (format!("proposal {id}: conflict, nothing applied"), vec![], vec![]),
        _ => (format!("rejected proposal {id}"), vec![], vec![]),
    };
    let v = json!({"id": id, "state": state, "decision": prop.decision, "report": prop.preview});
    Ok(log(p, a, entry(action, summary, stages, vec![], files), v))
}

pub fn parse_spec_value(v: &Value) -> ApiResult<ApplySpec> {
    match v {
        Value::String(s) => Ok(Project::parse_spec(s)?),
        other => serde_json::from_value(other.clone()).map_err(|e| ApiError::new("INVALID_SPEC", pathloom_core::explain_spec_error(&e.to_string()))),
    }
}

/// Mark a task done/undone, optionally with evidence (its `by` defaults to the actor).
/// `enforce`: apply the project's `require_evidence` policy (agents via MCP).
pub fn set_task(
    p: &Project,
    a: &Actor,
    action: &str,
    task_id: &str,
    done: bool,
    evidence: Option<Evidence>,
    enforce: bool,
) -> ApiResult<Value> {
    if enforce && done && evidence.is_none() {
        require_no_evidence_policy(p, &[task_id.to_string()])?;
    }
    let evidence = evidence.map(|mut e| {
        if e.by.trim().is_empty() {
            e.by.clone_from(&a.name);
        }
        if done && e.commit.as_deref().is_none_or(|c| c.trim().is_empty()) {
            // No commit given: the newest commit that names the task is the best proof of what ran.
            let keys = p.load_stages().map(|v| v.into_iter().map(|s| s.key).collect()).unwrap_or_default();
            e.commit = pathloom_core::commits::latest_for_task(&p.root, task_id, &keys);
        }
        e
    });
    let verified = evidence.as_ref().map(|e| e.command.clone());
    if enforce && done && needs_review(p, task_id)? {
        let s = p.submit_for_review(task_id, evidence, &a.name)?;
        let v = json!({"state": "review", "task_id": task_id, "done": false, "verified": verified.is_some(),
                       "note": "this project requires the owner's approval: the task waits in review until they approve it",
                       "stage": brief(&s, p)?});
        let e = entry("task review", format!("{task_id} sent to review"), vec![s.key.clone()], vec![task_id.into()], vec![stage_file(p, &s.key)]);
        return Ok(log(p, a, e, v));
    }
    let hint = if done { unclaimed_hint(p, &a.name, &[task_id.to_string()]) } else { None };
    let s = p.set_task_done_with(task_id, done, evidence)?;
    let mut v = json!({"task_id": task_id, "done": done, "verified": verified.is_some(), "stage": brief(&s, p)?});
    if let Some(h) = hint {
        v["hint"] = json!(h);
    }
    let summary = match (done, verified) {
        (true, Some(cmd)) => format!("{task_id} done, verified: {}", cmd.chars().take(60).collect::<String>()),
        (true, None) => format!("{task_id} done"),
        (false, _) => format!("{task_id} reopened"),
    };
    let e = entry(action, summary, vec![s.key.clone()], vec![task_id.into()], vec![stage_file(p, &s.key)]);
    Ok(log(p, a, e, v))
}

/// Record review work on a task (`review_task`): new findings open a round, `fixed` ids are marked, `passed` closes.
pub fn review_task(
    p: &Project,
    a: &Actor,
    task_id: &str,
    findings: &[pathloom_core::NewFinding],
    fixed: &[u32],
    passed: Option<bool>,
    force: bool,
) -> ApiResult<Value> {
    // An agent must not pass its own review: someone else (a reviewer agent or the owner) closes it.
    if passed == Some(true) && p.claims()?.iter().any(|c| c.task_id == task_id && c.agent == a.name) {
        return Err(ApiError::new(
            "FORBIDDEN",
            format!("{} holds the claim on {task_id}: another agent or the owner must pass the review", a.name),
        ));
    }
    if passed == Some(true) && !force {
        let current = p.load_stage(pathloom_core::stage_key_of(task_id)).ok().and_then(|s| s.task_info.get(task_id).and_then(|i| i.review.clone()));
        let open = current.map_or(0, |r| r.open().iter().filter(|f| !fixed.contains(&f.id)).count()) + findings.len();
        if open > 0 {
            return Err(ApiError::new(
                "OPEN_FINDINGS",
                format!("{task_id} has {open} open finding(s): fix them first, or pass anyway with --force (force: true)"),
            ));
        }
    }
    let s = p.review_task(task_id, findings, fixed, passed, &a.name)?;
    let r = s.task_info.get(task_id).and_then(|i| i.review.clone()).unwrap_or_default();
    let open: Vec<&pathloom_core::Finding> = r.open();
    let v = json!({"task_id": task_id, "round": r.round, "passed": r.passed, "open": open, "findings": r.findings.len()});
    let state = if r.passed { "passed" } else { "open" };
    let summary = format!("review of {task_id}: round {} {state}, {} open finding(s)", r.round, open.len());
    Ok(task_log(p, a, "review_task", summary, &s, task_id, v))
}

/// Attach a screenshot to a task (`add_artifact`).
pub fn add_shot(p: &Project, a: &Actor, task_id: &str, path: &str, label: Option<&str>, theme: Option<&str>, caption: Option<&str>) -> ApiResult<Value> {
    let (s, shot) = p.add_shot(task_id, path, label, theme, caption, &a.name)?;
    let n = s.task_info.get(task_id).map_or(0, |i| i.shots.len());
    let v = json!({"task_id": task_id, "shot": shot, "shots": n});
    Ok(task_log(p, a, "add_artifact", format!("screenshot on {task_id}: {}", shot.path), &s, task_id, v))
}

/// `pathloom git auto-commit on|off` (owner command, not logged). In a git repo the changed `project.toml` is
/// committed by itself, so the switch does not leave the tree dirty (`commit` / `commit_warning` in the result).
pub fn set_auto_commit(p: &mut Project, on: bool) -> ApiResult<Value> {
    p.set_auto_commit(on)?;
    let mut v = json!({"auto_commit": on});
    if p.root.join(".git").exists() {
        let msg = format!("Pathloom: auto-commit {}", if on { "on" } else { "off" });
        match pathloom_core::gitsrc::commit_paths(&p.root, &[".pathloom/project.toml"], &msg) {
            Ok(Some(sha)) => v["commit"] = json!(sha),
            Ok(None) => {}
            Err(e) => v["commit_warning"] = json!(format!("project.toml not committed: {e}")),
        }
    }
    Ok(v)
}

/// One call for a session start: project, the caller's claims and recent actions, next tasks, what waits, counts.
pub fn resume(p: &Project, a: &Actor) -> ApiResult<Value> {
    let stages = p.load_stages()?;
    let claims = claims(p)?;
    let mine: Vec<&Value> = claims["claims"].as_array().into_iter().flatten().filter(|c| c["agent"] == a.name.as_str()).collect();
    let recent: Vec<LogEntry> = p.read_log(0, None)?.into_iter().filter(|e| e.author == a.name).take(10).collect();
    Ok(json!({
        "project": {"name": p.config.name, "root": p.root.to_string_lossy(), "agent_changes": to_v(&p.config.agent_changes),
                    "require_evidence": p.config.require_evidence, "require_approval": p.config.require_approval},
        "my_claims": mine,
        "my_recent": recent,
        "next": p.next_tasks_for(5, Some(&a.name))?,
        "waiting": p.waiting()?,
        "stages": stage_counts(&stages),
    }))
}

/// With `require_evidence` on, refuse closing these tasks (of `kind: stage` stages) without evidence.
pub fn require_no_evidence_policy(p: &Project, task_ids: &[String]) -> ApiResult<()> {
    if !p.config.require_evidence {
        return Ok(());
    }
    for id in task_ids {
        let st = p.load_stage(&stage_key(id))?;
        if st.kind == pathloom_core::StageKind::Stage {
            return Err(ApiError {
                code: "EVIDENCE_REQUIRED",
                message: format!(
                    "this project requires evidence to close tasks: run the check, then set_task {{task_id: {id}, done: true, evidence: {{command, exit_code: 0}}}}"
                ),
                details: json!({"task_id": id}),
            });
        }
    }
    Ok(())
}

/// `require_approval` is on and the task is not done yet (a done task stays as the owner left it).
fn needs_review(p: &Project, task_id: &str) -> ApiResult<bool> {
    if !p.config.require_approval {
        return Ok(false);
    }
    let s = p.load_stage(&stage_key(task_id))?;
    Ok(s.task_ids().contains(task_id) && !s.done_task_ids().contains(task_id))
}

/// With `require_approval` on, move `tasks_done` of an agent's apply spec out of it and return them: the caller
/// sends them to review after the spec is applied. Tasks that do not exist yet (new in the same spec) stay.
pub fn divert_done_to_review(p: &Project, spec: &mut ApplySpec) -> ApiResult<Vec<String>> {
    let mut out = Vec::new();
    if !p.config.require_approval {
        return Ok(out);
    }
    for st in &mut spec.stages {
        let mut keep = Vec::new();
        for id in std::mem::take(&mut st.tasks_done) {
            let exists = p.load_stage(&stage_key(&id)).is_ok_and(|s| s.task_ids().contains(id.as_str()));
            if exists && needs_review(p, &id)? { out.push(id) } else { keep.push(id) }
        }
        st.tasks_done = keep;
    }
    Ok(out)
}

/// Send `tasks` to review (after an agent's apply); adds `review` to the apply result.
pub fn review_diverted(p: &Project, a: &Actor, tasks: &[String], mut v: Value) -> ApiResult<Value> {
    if tasks.is_empty() || v["mode"] != "applied" {
        return Ok(v);
    }
    for t in tasks {
        let s = p.submit_for_review(t, None, &a.name)?;
        let e = entry("task review", format!("{t} sent to review"), vec![s.key.clone()], vec![t.clone()], vec![stage_file(p, &s.key)]);
        log(p, a, e, Value::Null);
    }
    v["state"] = json!("review");
    v["review"] = json!(tasks);
    Ok(v)
}

fn task_log(p: &Project, a: &Actor, action: &str, summary: String, s: &Stage, task_id: &str, v: Value) -> Value {
    log(p, a, entry(action, summary, vec![s.key.clone()], vec![task_id.into()], vec![stage_file(p, &s.key)]), v)
}

/// Ask the owner to approve a task (it goes to `review`).
pub fn request_approval(p: &Project, a: &Actor, task_id: &str, files: &[String], note: Option<&str>) -> ApiResult<Value> {
    let s = p.request_approval(task_id, files, note, &a.name)?;
    let v = json!({"state": "review", "task_id": task_id, "stage": brief(&s, p)?});
    Ok(task_log(p, a, "approval request", format!("{task_id} sent for approval"), &s, task_id, v))
}

/// The owner approves or rejects a task (CLI / app; not exposed over MCP).
pub fn decide_approval(p: &Project, a: &Actor, task_id: &str, approve: bool, reasons: &[String], comment: Option<&str>) -> ApiResult<Value> {
    let s = p.decide_approval(task_id, approve, reasons, comment, &a.name)?;
    let state = if approve { "approved" } else { "rejected" };
    let v = json!({"state": state, "task_id": task_id, "stage": brief(&s, p)?});
    let action = if approve { "approval approve" } else { "approval reject" };
    Ok(task_log(p, a, action, format!("{state} {task_id}"), &s, task_id, v))
}

pub fn approvals(p: &Project, state: Option<&str>) -> ApiResult<Value> {
    let state = match state {
        None | Some("all") => None,
        Some(x) => Some(
            serde_json::from_value::<pathloom_core::ApprovalState>(json!(x))
                .map_err(|_| ApiError::new("INVALID_SPEC", format!("unknown state `{x}` (pending|approved|rejected|all)")))?,
        ),
    };
    Ok(json!({"approvals": p.approvals(state)?}))
}

pub fn ask_decision(
    p: &Project,
    a: &Actor,
    task_id: &str,
    question: &str,
    options: Vec<pathloom_core::DecisionOption>,
    recommended: Option<usize>,
) -> ApiResult<Value> {
    let s = p.ask_decision(task_id, question, options, recommended, &a.name)?;
    let v = json!({"task_id": task_id, "asked": true, "stage": brief(&s, p)?});
    Ok(task_log(p, a, "decision ask", format!("asked a decision on {task_id}"), &s, task_id, v))
}

pub fn answer_decision(p: &Project, a: &Actor, task_id: &str, choice: &str) -> ApiResult<Value> {
    let s = p.answer_decision(task_id, choice, &a.name)?;
    let v = json!({"task_id": task_id, "choice": choice.trim(), "stage": brief(&s, p)?});
    Ok(task_log(p, a, "decision answer", format!("{task_id} decided: {}", choice.trim().chars().take(60).collect::<String>()), &s, task_id, v))
}

/// Refuse unless the project lets clients relay human answers; returns the author `<agent>:<human>`.
fn client_author(p: &Project, a: &Actor, human: &str) -> ApiResult<String> {
    if !p.config.allow_client_answers {
        return Err(ApiError::new("FORBIDDEN", "client answers are off: set `allow_client_answers = true` in .pathloom/project.toml (the owner decides in the app)"));
    }
    let human = human.trim();
    if !(1..=64).contains(&human.chars().count()) || human.chars().any(char::is_control) {
        return Err(ApiError::new("INVALID_SPEC", "human must be 1-64 characters naming the person who answered"));
    }
    if human.eq_ignore_ascii_case(&a.name) || normalize_agent(human) == a.name {
        return Err(ApiError::new("FORBIDDEN", "an agent cannot answer for itself: `human` must name the person who answered"));
    }
    Ok(format!("{}:{human}", a.name))
}

/// A client relays a human's approval or rejection (`respond_approval`); needs `allow_client_answers`.
pub fn respond_approval(p: &Project, a: &Actor, task_id: &str, approve: bool, reasons: &[String], comment: Option<&str>, human: &str) -> ApiResult<Value> {
    let by = client_author(p, a, human)?;
    let s = p.relay_approval(task_id, approve, reasons, comment, &by)?;
    let state = if approve { "approved" } else { "rejected" };
    let v = json!({"state": state, "task_id": task_id, "by": by, "stage": brief(&s, p)?});
    let action = if approve { "approval approve" } else { "approval reject" };
    Ok(task_log(p, a, action, format!("{state} {task_id} (relayed, answered by {human})", human = human.trim()), &s, task_id, v))
}

/// A client relays a human's answer to a decision (`answer_decision`); needs `allow_client_answers`.
pub fn answer_decision_for(p: &Project, a: &Actor, task_id: &str, choice: &str, human: &str) -> ApiResult<Value> {
    let by = client_author(p, a, human)?;
    let s = p.answer_decision(task_id, choice, &by)?;
    let v = json!({"task_id": task_id, "choice": choice.trim(), "by": by, "stage": brief(&s, p)?});
    Ok(task_log(p, a, "decision answer", format!("{task_id} decided (relayed, answered by {}): {}", human.trim(), choice.trim().chars().take(60).collect::<String>()), &s, task_id, v))
}

/// Publish the live state of a client session on a stage (m10 §Б1). Logs only when the state value changes.
pub fn update_session(p: &Project, a: &Actor, task_id: Option<&str>, stage: Option<&str>) -> ApiResult<Value> {
    let session = a.session.clone().ok_or_else(|| ApiError::new("INVALID_SPEC", "session is required"))?;
    let key = match (task_id, stage) {
        (Some(t), _) => stage_key(t),
        (None, Some(k)) => k.to_string(),
        (None, None) => return Err(ApiError::new("INVALID_SPEC", "give task_id or stage")),
    };
    let changed = p.update_session(&key, session.clone())?;
    let v = json!({"stage": key, "session": session, "changed": changed});
    if changed {
        let what = session.state.map_or(String::new(), |s| serde_json::to_value(s).ok().and_then(|x| x.as_str().map(String::from)).unwrap_or_default());
        let e = entry("update_session", format!("session {} is {what}", session.id), vec![key.clone()], task_id.map(String::from).into_iter().collect(), vec![stage_file(p, &key)]);
        return Ok(log(p, a, e, v));
    }
    p.touch_claims(&a.name);
    Ok(v)
}

pub fn decisions(p: &Project, open_only: bool) -> ApiResult<Value> {
    Ok(json!({"decisions": p.decisions(open_only)?}))
}

/// Answered decisions as Markdown (`pathloom decisions --md`).
pub fn decisions_md(p: &Project) -> ApiResult<String> {
    let blocks: Vec<String> = p
        .decisions(false)?
        .into_iter()
        .filter_map(|v| {
            let d = v.decision;
            let choice = d.choice.as_ref()?;
            let opts: Vec<String> = d
                .options
                .iter()
                .enumerate()
                .map(|(i, o)| if d.recommended == Some(i) { format!("{} (recommended)", o.label) } else { o.label.clone() })
                .collect();
            Some(format!(
                "## {} — {}\n- Decision: {choice}\n- By/when: {}, {}\n- Options: {}\n",
                v.task_id,
                d.question,
                d.by,
                d.at.chars().take(10).collect::<String>(),
                opts.join(", ")
            ))
        })
        .collect();
    Ok(blocks.join("\n"))
}

/// `pathloom://` link to the project, a stage key or a task id (m10 §Б7).
pub fn make_link(p: &Project, id: Option<&str>) -> ApiResult<Value> {
    Ok(json!({"link": pathloom_core::link::make_link(&p.root, id)?}))
}

pub fn inbox(p: &Project) -> ApiResult<Value> {
    let items = p.inbox()?;
    Ok(json!({"count": items.len(), "items": items}))
}

pub fn set_require_approval(p: &mut Project, a: &Actor, on: bool) -> ApiResult<Value> {
    p.set_require_approval(on)?;
    let e = entry("require_approval", format!("require_approval {}", if on { "on" } else { "off" }), vec![], vec![], vec![".pathloom/project.toml".into()]);
    Ok(log(p, a, e, json!({"require_approval": on})))
}

pub fn add_comment(p: &Project, a: &Actor, key: &str, author: &str, text: &str) -> ApiResult<Value> {
    let s = p.add_comment(key, author, text)?;
    let v = json!({"stage": s.key, "comments": s.comments.len(), "author": author});
    let e = entry("add_comment", format!("comment on {key}"), vec![s.key.clone()], vec![], vec![stage_file(p, &s.key)]);
    Ok(log(p, a, e, v))
}

fn brief(s: &Stage, p: &Project) -> ApiResult<Value> {
    let all = p.load_stages()?;
    let v = stage_views(&all).into_iter().find(|v| v.stage.key == s.key);
    Ok(v.map(|v| row(&v)).unwrap_or(Value::Null))
}

pub fn layout(p: &Project, a: &Actor, board: &str, only_new: &[String]) -> ApiResult<Value> {
    let b = p.layout_board(board, only_new)?;
    let cards: Vec<Value> = b
        .elements
        .iter()
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("card"))
        .map(|e| json!({"key": e.get("ref"), "x": e.get("x"), "y": e.get("y")}))
        .collect();
    let file = format!("{}/boards/{board}.board.json", p.config.plan_dir.trim_end_matches('/'));
    let e = entry("layout_board", format!("laid out {} cards on {board}", cards.len()), vec![], vec![], vec![file]);
    Ok(log(p, a, e, json!({"board": board, "cards": cards})))
}

pub fn validate(p: &Project, a: &Actor, fix: bool) -> ApiResult<Value> {
    let fixed = if fix { p.validate_fix()? } else { vec![] };
    let issues = p.validate()?;
    let hints = p.plan_hints().unwrap_or_default();
    let v = json!({"ok": issues.is_empty(), "issues": issues, "fixed": fixed, "hints": hints});
    if fixed.is_empty() {
        return Ok(v);
    }
    Ok(log(p, a, entry("validate --fix", format!("fixed {} problem(s)", fixed.len()), vec![], vec![], vec![]), v))
}

// ---- activity log, claims ----

/// Who performs a mutation and through which door (`cli` | `mcp`); `name` is a normalized agent name.
#[derive(Debug, Clone)]
pub struct Actor {
    pub name: String,
    pub source: &'static str,
    /// External client session the actions are done from; recorded in the log and on claims.
    pub session: Option<SessionRef>,
}

impl Actor {
    pub fn new(author: &str, source: &'static str) -> Self {
        Actor { name: normalize_agent(author), source, session: None }
    }

    /// Attach a (validated) external session.
    pub fn with_session(mut self, session: Option<SessionRef>) -> ApiResult<Actor> {
        self.session = session.map(SessionRef::normalize).transpose()?;
        Ok(self)
    }
}

/// `agent:Claude Code` -> `claude-code`: prefix stripped, lowercase, anything but `[a-z0-9._-]` becomes `-`,
/// at most 32 chars; empty -> `agent`.
pub fn normalize_agent(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("agent:").unwrap_or(s);
    let n: String = s
        .to_lowercase()
        .chars()
        .map(|c| if matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '-') { c } else { '-' })
        .take(32)
        .collect();
    if n.trim_matches('-').is_empty() { "agent".into() } else { n }
}

fn stage_key(task_id: &str) -> String {
    pathloom_core::stage_key_of(task_id).to_string()
}

fn stage_file(p: &Project, key: &str) -> String {
    p.stage_rel_path(key)
}

/// Write a log entry for a successful mutation. A failing log never fails the action:
/// the problem is returned as `log_warning` inside `v`.
pub fn log(p: &Project, a: &Actor, mut e: LogEntry, mut v: Value) -> Value {
    // Any action is a sign of life for the actor's claims.
    p.touch_claims(&a.name);
    e.author.clone_from(&a.name);
    e.source = a.source.into();
    if e.session.is_none() {
        e.session.clone_from(&a.session);
    }
    if let Some(sess) = a.session.as_ref().filter(|s| s.state.is_some()) {
        // Best effort, like the log: the action already succeeded.
        for key in e.stages.iter().filter(|k| e.action != "update_session" && !k.is_empty()) {
            let _ = p.update_session(key, sess.clone());
        }
    }
    if let Err(err) = p.log_action(&e)
        && let Some(o) = v.as_object_mut()
    {
        o.insert("log_warning".into(), json!(format!("activity log not written: {err}")));
    }
    auto_commit(p, &e, &mut v);
    v
}

/// `[git] auto_commit`: commit exactly the files of the logged action (never other changes). The result gets
/// `commit` (sha) on success or `commit_warning`; a failure never fails the action.
fn auto_commit(p: &Project, e: &LogEntry, v: &mut Value) {
    // A proposal only writes preview files (and the owner may be editing the plan): nothing to commit.
    // Paths come from logged, editable data: only files inside the plan folder are ever committed.
    let files: Vec<&str> = e.files.iter().map(String::as_str).filter(|f| p.is_plan_rel(f)).collect();
    if !p.config.git.as_ref().is_some_and(|g| g.auto_commit) || e.action == "propose" || files.is_empty() {
        return;
    }
    let msg = format!("Pathloom: {}", e.summary.replace(['\r', '\n'], " "));
    let (key, val) = match pathloom_core::gitsrc::commit_paths(&p.root, &files, &msg) {
        Ok(Some(sha)) => ("commit", json!(sha)),
        Ok(None) => return,
        Err(err) => ("commit_warning", json!(format!("auto-commit failed: {err}"))),
    };
    if let Some(o) = v.as_object_mut() {
        o.insert(key.into(), val);
    }
}

pub fn entry(action: &str, summary: impl Into<String>, stages: Vec<String>, tasks: Vec<String>, files: Vec<String>) -> LogEntry {
    LogEntry { action: action.into(), summary: summary.into(), stages, tasks, files, ..Default::default() }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// Log the result of [`submit`] (nothing for a dry run; `propose` for review mode, else `action`).
pub fn log_submit(p: &Project, a: &Actor, action: &str, spec: &ApplySpec, v: Value) -> Value {
    let mode = v["mode"].as_str().unwrap_or("");
    if mode == "dry_run" {
        return v;
    }
    let r = &v["report"];
    let (created, updated) = (strings(&r["created"]), strings(&r["updated"]));
    let mut parts = Vec::new();
    if !created.is_empty() {
        parts.push(format!("created {}", created.join(", ")));
    }
    if !updated.is_empty() {
        parts.push(format!("updated {}", updated.join(", ")));
    }
    let tasks: Vec<String> = spec.stages.iter().flat_map(|s| s.tasks_done.iter().cloned()).collect();
    for (n, what) in [
        (tasks.len(), "task(s) done"),
        (spec.links.len(), "link(s)"),
        (spec.unlinks.len(), "unlink(s)"),
        (spec.comments.len(), "comment(s)"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    let mut summary = if parts.is_empty() { "no changes".to_string() } else { parts.join("; ") };
    let action = if mode == "proposed" {
        summary = format!("proposed: {summary}");
        "propose"
    } else {
        action
    };
    let stages = created.into_iter().chain(updated).collect();
    log(p, a, entry(action, summary, stages, tasks, strings(&r["files"])), v)
}

/// Told to agents by `next` (and the MCP server instructions): the claim is what the user sees on the board.
pub const CLAIM_HINT: &str = "Claim the task you pick (claim_task / `pathloom task claim <ID>`) before you start: the user watches the board and sees only claimed tasks as being worked on. set_task done releases the claim.";

/// `who` of a stage that belongs to the owner: `me` or `human:<name>`.
fn is_owner_who(who: &str) -> bool {
    who == "me" || who.starts_with("human:")
}

/// `next` result `{tasks}` plus [`CLAIM_HINT`] when there is work and the agent holds none of it yet.
/// `waiting_for_owner` (count of what waits for the owner) is added when it is more than zero.
pub fn next_result(p: &Project, tasks: Value) -> Value {
    let list = tasks.as_array().map(Vec::as_slice).unwrap_or_default();
    // Tasks of the owner's own stages (`me`, `human:*`) are not claimed: no nudge for them.
    let agent_work = list.iter().any(|t| !is_owner_who(t["who"].as_str().unwrap_or("")));
    let mut v = if !agent_work || list.iter().any(|t| t["claimed_by"].is_string()) {
        json!({"tasks": tasks})
    } else {
        json!({"tasks": tasks, "hint": CLAIM_HINT})
    };
    if let Some(w) = p.waiting().ok().filter(|w| w.total > 0) {
        v["waiting_for_owner"] = json!(w.total);
    }
    v
}

/// Tasks closed by `agent` that it never claimed: the user saw no sign of the work on the board until it was done.
/// A claim on a parent task covers its subtasks (`A-01` covers `A-01a`).
fn unclaimed_hint(p: &Project, agent: &str, task_ids: &[String]) -> Option<String> {
    if agent == "me" {
        return None; // the owner does not claim their own work
    }
    let owner_stages: std::collections::HashSet<String> =
        p.load_stages().unwrap_or_default().into_iter().filter(|s| is_owner_who(s.who.as_str())).map(|s| s.key).collect();
    let claims = p.claims().unwrap_or_default();
    let covered = |t: &str| {
        claims.iter().any(|c| {
            c.agent == agent
                && t.strip_prefix(c.task_id.as_str()).is_some_and(|rest| rest.chars().all(|ch| ch.is_ascii_lowercase()))
        })
    };
    let missed: Vec<&str> =
        task_ids.iter().map(String::as_str).filter(|t| !covered(t) && !owner_stages.contains(pathloom_core::stage_key_of(t))).collect();
    (!missed.is_empty()).then(|| {
        format!(
            "{} closed without a claim, so the user never saw you working on it. Next time claim a task when you start it (claim_task / `pathloom task claim <ID>`), and heartbeat with a note during long steps.",
            missed.join(", ")
        )
    })
}

pub fn claim_task(p: &Project, a: &Actor, task_id: &str, ttl_secs: u64, note: &str, d: &Delegation) -> ApiResult<Value> {
    let c = p.claim_task_full(task_id, &a.name, ttl_secs, note, a.session.as_ref(), d)?;
    let e = entry("claim_task", format!("claimed {task_id}"), vec![stage_key(task_id)], vec![task_id.into()], vec![]);
    let mut v = to_v(&c);
    // The claim stands, but working on a blocked stage is probably a mistake: say what blocks it.
    if let Ok(stages) = p.load_stages() {
        let key = stage_key(task_id);
        let statuses = compute_statuses(&stages);
        if statuses.get(&key) == Some(&Status::Blocked) {
            let by: Vec<String> = stages
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.depends.iter().filter(|d| !d.soft && statuses.get(&d.id) != Some(&Status::Done)).map(|d| d.id.clone()).collect())
                .unwrap_or_default();
            v["warning"] = json!(format!("stage {key} is blocked: waiting for {}. The claim is kept.", by.join(", ")));
        }
    }
    Ok(log(p, a, e, v))
}

pub fn release_task(p: &Project, a: &Actor, task_id: &str, force: bool) -> ApiResult<Value> {
    p.release_task(task_id, &a.name, force)?;
    let e = entry("release_task", format!("released {task_id}"), vec![stage_key(task_id)], vec![task_id.into()], vec![]);
    Ok(log(p, a, e, json!({"released": task_id})))
}

/// Live claims; `silent` = no sign of life for 10 minutes.
pub fn claims(p: &Project) -> ApiResult<Value> {
    let now = pathloom_core::now_secs();
    let list: Vec<Value> = p
        .claims()?
        .iter()
        .map(|c| {
            let mut v = to_v(c);
            v["heartbeat_at"] = json!(c.last_seen());
            v["silent"] = json!(c.is_silent(now));
            v["stale"] = json!(c.is_stale(now));
            v["connected"] = json!(c.is_connected(now));
            v
        })
        .collect();
    Ok(json!({"claims": list}))
}

/// "Still working": refresh the actor's claims (one task or all) and keep them alive. Not logged.
/// With a `task_id` the actor does not hold yet, it claims that task (logged as `claim_task`): an agent saying
/// "I am working on X" should show up on the board even if it skipped claim_task.
pub fn heartbeat(p: &Project, a: &Actor, task_id: Option<&str>, note: Option<&str>) -> ApiResult<Value> {
    match (p.heartbeat(&a.name, task_id, note), task_id) {
        (Err(Error::NotFound(_)), Some(t)) => {
            let c = claim_task(p, a, t, 0, note.unwrap_or(""), &Delegation::default())?;
            Ok(json!({"agent": a.name, "claims": [c], "claimed": t}))
        }
        (r, _) => Ok(json!({"agent": a.name, "claims": r?})),
    }
}

/// Record a gate's check result (`kind: gate`). A failing result reopens the gate; it is still logged.
pub fn set_gate(p: &Project, a: &Actor, key: &str, mut evidence: Evidence) -> ApiResult<Value> {
    if evidence.by.trim().is_empty() {
        evidence.by.clone_from(&a.name);
    }
    let cmd: String = evidence.command.chars().take(60).collect();
    let code = evidence.exit_code;
    let (s, passed) = p.set_gate_result(key, evidence)?;
    let v = json!({"stage": key, "passed": passed, "status": brief(&s, p)?});
    let summary = if passed { format!("gate {key} passed: {cmd}") } else { format!("gate {key} failed ({code}): {cmd}") };
    let e = entry("set_gate", summary, vec![key.into()], vec![], vec![stage_file(p, key)]);
    Ok(log(p, a, e, v))
}

/// Set the delivery status of a task and refresh the actor's claims (via the log call).
pub fn set_task_status(
    p: &Project,
    a: &Actor,
    task_id: &str,
    step: &str,
    branch: Option<&str>,
    sha: Option<&str>,
    evidence: &[String],
) -> ApiResult<Value> {
    let step: pathloom_core::TaskStep = step.parse()?;
    let s = p.set_task_status(task_id, step, branch, sha, evidence, &a.name)?;
    let st = s.task_info.get(task_id).and_then(|i| i.status.clone());
    let e = entry("set_task_status", format!("{task_id} {}", step_name(&st)), vec![s.key.clone()], vec![task_id.into()], vec![stage_file(p, &s.key)]);
    Ok(log(p, a, e, json!({"task_id": task_id, "status": st})))
}

fn step_name(st: &Option<pathloom_core::TaskStatus>) -> String {
    st.as_ref().and_then(|s| serde_json::to_value(s.step).ok()).and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

/// Commits whose subject names a stage or task (`AUTH-02: ...`, `(AUTH-02)`), newest first; `stage` and `task` filter. Read-only.
pub fn commits(p: &Project, stage: Option<&str>, task: Option<&str>, limit: Option<usize>) -> ApiResult<Value> {
    let keys: std::collections::HashSet<String> = p.load_stages()?.into_iter().map(|s| s.key).collect();
    let list: Vec<Value> = pathloom_core::commits::scan(&p.root, limit.unwrap_or(50).clamp(1, 500), &keys)
        .into_iter()
        .filter(|c| stage.is_none_or(|k| c.stages.iter().any(|s| s == k)))
        .filter(|c| task.is_none_or(|t| c.tasks.iter().any(|x| x == t)))
        .map(|c| json!({"sha": c.sha, "subject": c.subject, "author": c.author, "at": c.at, "stages": c.stages, "tasks": c.tasks}))
        .collect();
    Ok(json!({"commits": list}))
}

/// An agent reports the tokens / cost of its work (optionally for a stage or task). Pathloom only stores and sums it.
/// `task_id` adds the task and its stage to the log entry.
pub fn report_usage(
    p: &Project,
    a: &Actor,
    usage: pathloom_core::Usage,
    stage: Option<&str>,
    task_id: Option<&str>,
    note: &str,
) -> ApiResult<Value> {
    usage.validate()?;
    let mut stages: Vec<String> = stage.map(String::from).into_iter().collect();
    if let Some(t) = task_id {
        let key = stage_key(t);
        let st = p.load_stage(&key).map_err(|_| Error::NotFound(format!("task {t}")))?;
        if !st.task_ids().contains(t) {
            return Err(Error::NotFound(format!("task {t}")).into());
        }
        if !stages.contains(&key) {
            stages.push(key);
        }
    }
    for k in &stages {
        p.load_stage(k)?;
    }
    let note = note.replace(['\r', '\n'], " ");
    let mut summary = format!("used {} in / {} out tokens", usage.tokens_in, usage.tokens_out);
    if let Some(c) = usage.cost_usd {
        summary.push_str(&format!(", ${c:.2}"));
    }
    if let Some(m) = &usage.model {
        summary.push_str(&format!(" [{m}]"));
    }
    if let Some(w) = usage.percent_weekly {
        summary.push_str(&format!(", weekly limit {w}%"));
    }
    if !note.trim().is_empty() {
        summary.push_str(&format!(" ({})", note.trim()));
    }
    let mut e = entry("usage", summary, stages, task_id.map(|t| vec![t.to_string()]).unwrap_or_default(), vec![]);
    e.usage = Some(usage);
    Ok(log(p, a, e, json!({"recorded": true})))
}

pub fn usage_summary(p: &Project) -> ApiResult<Value> {
    Ok(to_v(&p.usage_summary()?))
}

/// `export_plan`: the plan as `md`, `csv`, `github` (issues JSON) or `html` text. Read-only.
pub fn export_plan(p: &Project, format: &str) -> ApiResult<Value> {
    let text = p.export(format, &pathloom_core::now_rfc3339())?;
    Ok(json!({"format": format, "text": text}))
}

/// Import `text` in `format` (`spec-kit` | `md` | `csv` | `trello` | `notion`) through the normal apply path.
#[allow(clippy::too_many_arguments)]
pub fn import_as(
    p: &Project,
    a: &Actor,
    format: &str,
    text: &str,
    prefix: Option<&str>,
    board: Option<&str>,
    dry_run: bool,
    direct: bool,
    propose: bool,
) -> ApiResult<Value> {
    let (mut spec, r) = p.import(format, text, prefix)?;
    let mut report = to_v(&r);
    report["format"] = json!(format);
    spec.board = board.map(String::from);
    // Same policy as an agent's `apply`: imported `[x]` tasks need evidence / go to review (`direct` = owner override).
    let enforce = !dry_run && !direct;
    if enforce {
        let done: Vec<String> = spec.stages.iter().flat_map(|s| s.tasks_done.iter().cloned()).collect();
        require_no_evidence_policy(p, &done)?;
    }
    let apply_now = enforce && !propose && p.config.agent_changes == pathloom_core::AgentChanges::Auto;
    let diverted = if apply_now { divert_done_to_review(p, &mut spec)? } else { vec![] };
    let mut v = submit_with(p, &spec, &a.name, dry_run, direct, propose)?;
    v = review_diverted(p, a, &diverted, v)?;
    v["import"] = report;
    Ok(log_submit(p, a, "import", &spec, v))
}

/// Change history, newest first: `{entries: [{id, at, action, files: [path]}]}`. `limit` 0 = 20, max 200.
pub fn history(p: &Project, limit: usize) -> ApiResult<Value> {
    let limit = if limit == 0 { 20 } else { limit.min(200) };
    let entries: Vec<Value> = p
        .history(limit)?
        .into_iter()
        .map(|e| json!({"id": e.id, "at": e.at, "action": e.action, "files": e.files.iter().map(|f| &f.path).collect::<Vec<_>>()}))
        .collect();
    Ok(json!({"entries": entries}))
}

/// Undo one history entry (`CONFLICT` with the paths when files changed since). Logged as `revert`.
/// `agent`: an agent asks (MCP). With `agent_changes = review` agents may not change the plan directly,
/// so the revert is refused (`FORBIDDEN`); the owner reverts in the app or the CLI.
pub fn revert_change(p: &Project, a: &Actor, id: &str, agent: bool) -> ApiResult<Value> {
    if agent && p.config.agent_changes == pathloom_core::AgentChanges::Review {
        return Err(ApiError::new("FORBIDDEN", "review mode: agents cannot revert changes directly; ask the owner to revert it in the app"));
    }
    let e = p.revert(id, &a.name, a.source)?;
    Ok(json!({"reverted": e.id, "action": e.action, "files": e.files.iter().map(|f| &f.path).collect::<Vec<_>>()}))
}

/// Latest log entries, newest first. `limit` 0 = 20, max 200.
pub fn activity(p: &Project, limit: usize, stage: Option<&str>) -> ApiResult<Value> {
    let limit = if limit == 0 { 20 } else { limit.min(200) };
    Ok(json!({"entries": p.read_log(limit, stage)?}))
}

/// `90s`, `30m`, `2h`, or a bare number of minutes -> seconds.
pub fn parse_ttl(s: &str) -> ApiResult<u64> {
    let s = s.trim();
    let (num, mult) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1),
        Some('m') => (&s[..s.len() - 1], 60),
        Some('h') => (&s[..s.len() - 1], 3600),
        _ => (s, 60),
    };
    num.trim()
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .map(|n| n.saturating_mul(mult))
        .ok_or_else(|| ApiError::new("INVALID_SPEC", format!("bad ttl `{s}` (use 90s, 30m or 2h)")))
}

// ---- agent profiles, watch, skill ----

/// Fields of a profile to change; `None` keeps the current value (a new profile starts empty).
#[derive(Default)]
pub struct ProfilePatch {
    pub name: Option<String>,
    pub color: Option<String>,
    pub avatar: Option<String>,
    pub kind: Option<String>,
}

/// Create or update the profile `id`, merging `patch` into the existing one. Logged as `action`.
pub fn set_agent(p: &Project, a: &Actor, action: &str, id: &str, patch: ProfilePatch) -> ApiResult<Value> {
    let mut prof = p.agents()?.into_iter().find(|x| x.id == id).unwrap_or_else(|| AgentProfile { id: id.into(), ..Default::default() });
    if let Some(v) = patch.name {
        prof.name = v;
    }
    if let Some(v) = patch.color {
        prof.color = v;
    }
    if let Some(v) = patch.avatar {
        prof.avatar = v;
    }
    if let Some(v) = patch.kind {
        prof.kind = v;
    }
    let saved = p.upsert_agent(prof)?;
    let file = format!("{}/agents.json", p.config.plan_dir.trim_end_matches('/'));
    let e = entry(action, format!("profile of {}", saved.id), vec![], vec![], vec![file]);
    Ok(log(p, a, e, json!({"agent": saved})))
}

pub fn remove_agent(p: &Project, a: &Actor, id: &str) -> ApiResult<Value> {
    p.remove_agent(id)?;
    let file = format!("{}/agents.json", p.config.plan_dir.trim_end_matches('/'));
    let e = entry("agent remove", format!("removed profile of {id}"), vec![], vec![], vec![file]);
    Ok(log(p, a, e, json!({"removed": id})))
}

pub fn list_agents(p: &Project) -> ApiResult<Value> {
    Ok(json!({"agents": p.agents()?}))
}

/// `--since` value: `YYYY-MM-DDTHH:MM:SSZ` (or `...THH:MMZ`) -> the fixed-width 20-char form.
pub fn parse_since(s: &str) -> ApiResult<String> {
    let t = s.trim();
    // Byte slicing below needs ASCII (a multibyte char at byte 16 would panic).
    let full = match t.len() {
        _ if !t.is_ascii() => String::new(),
        20 => t.to_string(),
        17 => format!("{}:00Z", &t[..16]),
        _ => String::new(),
    };
    let shape = "dddd-dd-ddTdd:dd:ddZ";
    let ok = full.len() == shape.len()
        && full.chars().zip(shape.chars()).all(|(c, m)| if m == 'd' { c.is_ascii_digit() } else { c == m });
    if ok { Ok(full) } else { Err(ApiError::new("INVALID_SPEC", format!("bad --since `{s}` (use 2026-11-05T10:00:00Z)"))) }
}

/// Log entries strictly newer than `since`, oldest first.
pub fn entries_since(p: &Project, since: &str) -> ApiResult<Vec<LogEntry>> {
    let mut v: Vec<LogEntry> = p.read_log(0, None)?.into_iter().filter(|e| e.at.as_str() > since).collect();
    v.reverse();
    Ok(v)
}

const SKILL_MD: &str = include_str!("../../../plugin/skills/pathloom/SKILL.md");

/// Write the Agent Skills file `<root>/<dir>/pathloom/SKILL.md`. An existing file is kept unless `force`.
pub fn install_skill(root: &Path, dir: &Path, force: bool) -> ApiResult<PathBuf> {
    if dir.is_absolute() || dir.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_))) {
        return Err(ApiError::new("OUT_OF_PROJECT", format!("skill dir `{}` is outside the project", dir.display())));
    }
    let path = root.join(dir).join("pathloom").join("SKILL.md");
    if path.exists() && !force {
        return Err(ApiError::new("ALREADY_EXISTS", format!("{} exists (use --force to overwrite)", path.display())));
    }
    pathloom_core::write_file_atomic(&path, SKILL_MD.as_bytes()).map_err(|e| ApiError::new("IO_ERROR", e.to_string()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_formats() {
        assert_eq!(parse_since("2026-11-05T10:00:00Z").unwrap(), "2026-11-05T10:00:00Z");
        assert_eq!(parse_since("2026-11-05T10:00Z").unwrap(), "2026-11-05T10:00:00Z");
        for bad in ["", "yesterday", "2026-11-05T10:0\u{43e}:00Z", "2026-11-05T10:00\u{43e}Z", "\u{43e}\u{43e}\u{43e}\u{43e}\u{43e}\u{43e}\u{43e}\u{43e}\u{43e}", "2026-11-05", "2026-11-05T10:00:00+02:00", "2026-11-05 10:00:00Z"] {
            assert!(parse_since(bad).is_err(), "{bad}");
        }
    }

    fn git_ok() -> bool {
        std::process::Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn demo() -> (tempfile::TempDir, Project) {
        let d = tempfile::tempdir().unwrap();
        let p = Project::init(d.path(), "demo").unwrap();
        let spec = Project::parse_spec("stages: [{id: A, title: Alpha, tasks: [one, two]}]").unwrap();
        p.apply(&spec, &pathloom_core::ApplyOptions::default()).unwrap();
        (d, p)
    }

    #[test]
    fn auto_commit_commits_only_the_action_files() {
        if !git_ok() {
            return;
        }
        let (d, mut p) = demo();
        let r = d.path();
        git(r, &["init", "--quiet"]);
        git(r, &["config", "user.name", "T"]);
        git(r, &["config", "user.email", "t@t"]);
        git(r, &["config", "commit.gpgsign", "false"]);
        std::fs::write(r.join("other.txt"), "1").unwrap();
        set_auto_commit(&mut p, true).unwrap();
        git(r, &["add", "-A"]);
        git(r, &["commit", "--quiet", "-m", "init"]);
        let me = Actor::new("claude", "mcp");
        // off by default behaviour is covered by turning it off first
        set_auto_commit(&mut p, false).unwrap();
        let v = set_task(&p, &me, "task done", "A-01", false, None, true).unwrap();
        assert!(v.get("commit").is_none() && v.get("commit_warning").is_none(), "auto_commit off: no commit");
        git(r, &["add", "-A"]);
        git(r, &["commit", "--quiet", "--allow-empty", "-m", "settle"]);
        set_auto_commit(&mut p, true).unwrap();
        git(r, &["add", "-A"]);
        git(r, &["commit", "--quiet", "--allow-empty", "-m", "settings"]); // set_auto_commit committed project.toml already

        std::fs::write(r.join("other.txt"), "2").unwrap(); // unrelated, modified
        std::fs::write(r.join("staged.txt"), "s").unwrap(); // unrelated, staged
        git(r, &["add", "staged.txt"]);
        let p = Project::open(r).unwrap();
        let v = set_task(&p, &me, "task done", "A-01", true, None, true).unwrap();
        let sha = v["commit"].as_str().expect("commit sha in the result");
        assert_eq!(sha, git(r, &["rev-parse", "HEAD"]));
        assert_eq!(git(r, &["show", "--name-only", "--format=%s", "HEAD"]), "Pathloom: A-01 done

plan/stages/A.md");
        let status = git(r, &["status", "--porcelain"]);
        assert!(status.contains("M other.txt") && status.contains("A  staged.txt"), "unrelated changes stay as they were: {status}");
        // a no-op action (nothing changed in its files) commits nothing
        let again = set_task(&p, &me, "task done", "A-01", true, None, true);
        assert!(again.is_ok_and(|v| v.get("commit").is_none()));
    }

    #[test]
    fn auto_commit_skips_proposals_and_files_outside_the_plan() {
        if !git_ok() {
            return;
        }
        let (d, mut p) = demo();
        let r = d.path();
        git(r, &["init", "--quiet"]);
        git(r, &["config", "user.name", "T"]);
        git(r, &["config", "user.email", "t@t"]);
        git(r, &["config", "commit.gpgsign", "false"]);
        set_auto_commit(&mut p, true).unwrap();
        std::fs::write(r.join("other.txt"), "1").unwrap();
        git(r, &["add", "-A"]);
        git(r, &["commit", "--quiet", "-m", "init"]);
        let head = git(r, &["rev-parse", "HEAD"]);
        let me = Actor::new("claude", "mcp");
        std::fs::write(r.join("plan/stages/A.md"), format!("{}\n", std::fs::read_to_string(r.join("plan/stages/A.md")).unwrap())).unwrap();
        std::fs::write(r.join("other.txt"), "2").unwrap();
        // a proposal is a preview: nothing is committed, even if its files list names plan files
        let e = entry("propose", "proposed: x", vec![], vec![], vec!["plan/stages/A.md".into()]);
        let v = log(&p, &me, e, json!({}));
        assert!(v.get("commit").is_none() && v.get("commit_warning").is_none(), "{v}");
        assert_eq!(git(r, &["rev-parse", "HEAD"]), head);
        // file names come from editable data: only plan files are committed
        let files = ["plan/stages/A.md", "other.txt", "../outside.txt", ".pathloom/project.toml", ":(top)other.txt"];
        let e = entry("x", "edit", vec![], vec![], files.iter().map(|f| f.to_string()).collect());
        let v = log(&p, &me, e, json!({}));
        assert!(v["commit"].is_string(), "{v}");
        assert_eq!(git(r, &["show", "--name-only", "--format=", "HEAD"]), "plan/stages/A.md");
        assert!(git(r, &["status", "--porcelain"]).contains("M other.txt"), "other.txt stays uncommitted");
    }

    #[test]
    fn review_cannot_be_passed_by_the_agent_that_holds_the_claim() {
        let (_d, p) = demo();
        let (me, other) = (Actor::new("claude", "mcp"), Actor::new("reviewer", "mcp"));
        claim_task(&p, &me, "A-01", 0, "", &Delegation::default()).unwrap();
        let f = [pathloom_core::NewFinding { text: "race".into(), severity: pathloom_core::Severity::High }];
        review_task(&p, &me, "A-01", &f, &[], None, false).unwrap(); // annotations stay direct
        let e = review_task(&p, &me, "A-01", &[], &[1], Some(true), false).unwrap_err();
        assert_eq!(e.code, "FORBIDDEN");
        assert_eq!(review_task(&p, &other, "A-01", &[], &[1], Some(true), false).unwrap()["passed"], true);
    }

    #[test]
    fn passing_a_review_with_open_findings_needs_force() {
        let (_d, p) = demo();
        let other = Actor::new("reviewer", "mcp");
        let f = [pathloom_core::NewFinding { text: "race".into(), severity: pathloom_core::Severity::High }];
        review_task(&p, &other, "A-01", &f, &[], None, false).unwrap();
        assert_eq!(review_task(&p, &other, "A-01", &[], &[], Some(true), false).unwrap_err().code, "OPEN_FINDINGS");
        assert_eq!(review_task(&p, &other, "A-01", &[], &[], Some(true), true).unwrap()["passed"], true);
    }

    #[test]
    fn project_info_warns_about_checks_in_the_tracked_config() {
        let (d, p) = demo();
        assert!(project_info(&p, false).unwrap().get("warnings").is_none());
        let toml = std::fs::read_to_string(d.path().join(".pathloom/project.toml")).unwrap();
        std::fs::write(d.path().join(".pathloom/project.toml"), format!("checks = [\"rm -rf x\"]\n{toml}")).unwrap();
        let q = Project::open(d.path()).unwrap();
        assert!(project_info(&q, false).unwrap()["warnings"][0].as_str().unwrap().contains("local.toml"));
    }

    #[test]
    fn report_counts_a_task_once_and_only_while_it_is_done() {
        let (_d, p) = demo();
        let me = Actor::new("claude", "mcp");
        for done in [true, false, true] {
            set_task(&p, &me, "task done", "A-01", done, None, false).unwrap();
        }
        set_task(&p, &me, "task done", "A-02", true, None, false).unwrap();
        set_task(&p, &me, "task undo", "A-02", false, None, false).unwrap();
        let r = crate::agenda::report(&p, 7, Some("en")).unwrap();
        let ids: Vec<&str> = r["done"].as_array().unwrap().iter().filter_map(|d| d["task_id"].as_str()).collect();
        assert_eq!(ids, ["A-01"], "{r}");
        assert_eq!(r["done_count"], 1);
    }

    #[test]
    fn auto_commit_failure_is_a_warning() {
        let (_d, mut p) = demo(); // not a git repo
        set_auto_commit(&mut p, true).unwrap();
        let v = set_task(&p, &Actor::new("claude", "mcp"), "task done", "A-01", true, None, true).unwrap();
        assert!(v["commit_warning"].as_str().unwrap().contains("auto-commit failed"));
        assert_eq!(v["done"], true, "the action itself succeeded");
    }

    #[test]
    fn resume_report_and_task_commit_fill() {
        let (_d, p) = demo();
        let me = Actor::new("claude", "mcp");
        claim_task(&p, &me, "A-01", 0, "working", &Delegation::default()).unwrap();
        let v = resume(&p, &me).unwrap();
        assert_eq!(v["my_claims"].as_array().unwrap().len(), 1);
        assert_eq!(v["my_recent"].as_array().unwrap().len(), 1);
        assert_eq!((v["stages"]["total"].as_u64(), v["waiting"]["total"].as_u64()), (Some(1), Some(0)));
        assert!(v["next"].as_array().is_some_and(|n| !n.is_empty()) && v["project"]["name"] == "demo");
        set_task(&p, &me, "task done", "A-01", true, None, true).unwrap();
        let r = crate::agenda::report(&p, 7, Some("en")).unwrap();
        assert_eq!((r["done_count"].as_u64(), r["days"].as_u64()), (Some(1), Some(7)));
        assert_eq!(r["done"][0]["task_id"], "A-01");
        assert_eq!(r["done"][0]["title"], "one");
        assert_eq!(r["text"], "This week: done 1, risks 0, waiting for you 0.");
        assert_eq!(project_info(&p, false).unwrap()["waiting"]["total"], 0);
        assert!(next_result(&p, json!([]))["waiting_for_owner"].is_null());
        p.request_approval("A-02", &[], None, "claude").unwrap();
        assert_eq!(next_result(&p, json!([]))["waiting_for_owner"], 1);
    }

    #[test]
    fn set_task_fills_commit_from_the_newest_linked_commit() {
        if !git_ok() {
            return;
        }
        let (d, p) = demo();
        let r = d.path();
        git(r, &["init", "--quiet"]);
        git(r, &["config", "user.name", "T"]);
        git(r, &["config", "user.email", "t@t"]);
        git(r, &["config", "commit.gpgsign", "false"]);
        git(r, &["commit", "--quiet", "--allow-empty", "-m", "Fix race (A-01)"]);
        let sha = git(r, &["rev-parse", "HEAD"]);
        git(r, &["commit", "--quiet", "--allow-empty", "-m", "unrelated"]);
        let ev = Evidence { command: "cargo test".into(), ..Default::default() };
        set_task(&p, &Actor::new("claude", "mcp"), "task done", "A-01", true, Some(ev), true).unwrap();
        assert_eq!(p.load_stage("A").unwrap().evidence["A-01"].commit.as_deref(), Some(sha.as_str()));
        let v = commits(&p, None, Some("A-01"), None).unwrap();
        assert_eq!(v["commits"].as_array().unwrap().len(), 1);
        assert!(commits(&p, None, Some("A-02"), None).unwrap()["commits"].as_array().unwrap().is_empty());
    }
}

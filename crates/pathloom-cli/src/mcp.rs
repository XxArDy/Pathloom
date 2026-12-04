//! MCP server (`pathloom mcp`): tools from spec §7.2 plus guide/schema resources. stdio transport.
//!
//! Kept thin: every tool calls `ops` (shared with the CLI). rmcp is pinned to an exact version
//! because its API changed between majors.

use crate::cli::SchemaKind;
use crate::ops::{self, ApiError, ApiResult, StageFilter};
use crate::schema::schema;
use pathloom_core::{Project, SessionRef, hash_bytes};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ListResourcesResult, PaginatedRequestParams,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource, ResourceContents,
    ServerCapabilities, ServerConfig,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::service::{Peer, RequestContext};
use rmcp::transport::stdio;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const GUIDE: &str = include_str!("guide.md");

#[derive(Debug, Deserialize, JsonSchema)]
struct ListStagesParams {
    /// Filter by computed status: done | active | ready | blocked
    status: Option<String>,
    /// Filter by assignee: me | ai | both | ai:<name> | human:<name>
    who: Option<String>,
    /// Only stages that have a card on this board
    board: Option<String>,
    /// Case-insensitive substring of key or title
    query: Option<String>,
    /// Page size (default 50, max 500)
    limit: Option<usize>,
    /// `next_cursor` of the previous page
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct KeyParams {
    /// Stage key, e.g. M0
    key: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct NextParams {
    /// Max tasks (default 10)
    limit: Option<usize>,
    /// Agent name to plan for (default: you). Your claimed tasks come first; tasks claimed by others are hidden.
    agent: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ClaimParams {
    /// Task or subtask id, e.g. AUTH-02 or AUTH-02a
    task_id: String,
    /// How long the claim lasts, in minutes (default 30, max 480). Claim again to renew.
    ttl_minutes: Option<u64>,
    /// Short note about what you are doing
    note: Option<String>,
    /// Who really does the work (model or agent name), up to 64 characters
    by: Option<String>,
    /// Id of the agent that delegated this task to you
    parent: Option<String>,
    /// Git branch of the work
    branch: Option<String>,
    /// Worktree folder of the work
    worktree: Option<String>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct TaskStatusParams {
    /// Task or subtask id
    task_id: String,
    /// claimed | pushed | merged | verified | accepted
    status: String,
    branch: Option<String>,
    /// Commit, 7-40 hex characters
    sha: Option<String>,
    /// Up to 10 project-relative paths or links (screenshots, logs)
    evidence: Option<Vec<String>>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CommitsParams {
    /// Only commits of this stage key
    stage: Option<String>,
    /// Only commits that name this task id (`AUTH-02: ...` or `(AUTH-02)` in the subject)
    task: Option<String>,
    /// Max commits to scan (default 50, max 500)
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ReleaseParams {
    /// Task or subtask id
    task_id: String,
    /// Release a claim held by another agent. Only when the user asked you to.
    force: Option<bool>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ActivityParams {
    /// Max entries (default 20, max 200)
    limit: Option<usize>,
    /// Only entries that touch this stage key
    stage: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AgendaParams {
    /// Window in days from today (default 1, max 366)
    days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct MakeLinkParams {
    /// Stage key (AUTH) or task id (AUTH-01); omit for a link to the project
    id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct QuickAddParams {
    /// Plain words, English or Ukrainian: `add task "Fix login" to stage AUTH by friday`
    text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchParams {
    /// Case-insensitive text to find in keys, titles, descriptions and task titles
    query: String,
    /// Max results (default 20)
    limit: Option<usize>,
}

/// Compact on purpose: the full schema is the resource `pathloom://schema/spec` (keeps `tools/list` small).
fn spec_schema(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({
        "description": "Apply spec: object or YAML/JSON text {board?, stages: [{id, title, description?, kind?, who?, priority?, due?, estimate?, depends?: [KEY | {id, soft}], tasks?: [title], tasks_done?, tasks_undone?, task_notes?, task_files_add?, check?, place?: {after} | {x, y}}], links?: [{from, to, soft?}], unlinks?, frames?: [{name, members}], comments?: [{stage, text}], expected?: {KEY: hash}}. Full schema: pathloom://schema/spec.",
        "type": ["object", "string"]
    })
}

/// Compact `session` parameter (client, id, url?, title?, state?).
fn session_schema(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({"description": "Client session you act from: {client, id, url?, title?, state?: working|waiting|blocked|error|done}", "type": ["object", "null"]})
}

/// Compact `evidence` parameter.
fn evidence_schema(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({"description": "Proof: {command, exit_code: 0, duration_ms?, summary?, log?, commit?, reruns?: [{test, result: pass|fail, attempts?}]} or {link} (http(s) or project path).", "type": ["object", "null"]})
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ApplyParams {
    #[schemars(schema_with = "spec_schema")]
    spec: Value,
    /// Validate and report only; write nothing
    dry_run: Option<bool>,
    /// true = store a proposal for the user to approve instead of writing (the plan stays unchanged until then)
    propose: Option<bool>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListProposalsParams {
    /// pending (default) | approved | rejected | conflict | all
    state: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DecideProposalParams {
    /// Proposal id (from list_proposals or the apply result)
    id: String,
    /// true = apply it, false = reject it
    approve: bool,
    comment: Option<String>,
    /// The person who decided, 1-64 characters. Never your own name: you only relay what a human said.
    human: String,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SetTaskParams {
    /// Task id, e.g. AUTH-02 or AUTH-02a
    task_id: String,
    /// true = done, false = not done
    done: bool,
    /// Proof for done=true: the check you ran (command, exit_code 0, duration_ms?, summary?, log?, commit?,
    /// reruns? [{test, result, attempts?}]) or a `link` (http(s) or project path, e.g. a screenshot) instead of a command.
    /// The task shows as verified. Required when the project has require_evidence on.
    #[schemars(schema_with = "evidence_schema")]
    evidence: Option<pathloom_core::Evidence>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RequestApprovalParams {
    /// Task id, e.g. DESIGN-03
    task_id: String,
    /// Files to show the owner (screenshots, mockups): project-relative paths or http(s) links
    files: Option<Vec<String>>,
    /// What to look at (replaces the task note)
    note: Option<String>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct UpdateSessionParams {
    #[schemars(schema_with = "session_schema")]
    session: SessionRef,
    /// Task the session works on (its stage gets the session)
    task_id: Option<String>,
    /// Stage key, when there is no task
    stage: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RespondApprovalParams {
    /// Task in review
    task_id: String,
    /// true = approve, false = reject
    approve: bool,
    /// Rejection reasons (up to 10 short ones)
    reasons: Option<Vec<String>>,
    comment: Option<String>,
    /// The person who answered, 1-64 characters. Never your own name: you only relay what a human said.
    human: String,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AnswerDecisionParams {
    /// Task with an open decision
    task_id: String,
    /// An option label or free text
    choice: String,
    /// The person who answered, 1-64 characters. Never your own name.
    human: String,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetApprovalsParams {
    /// pending | approved | rejected | all (default all)
    state: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AskDecisionParams {
    /// Task id, e.g. DECIDE-01
    task_id: String,
    /// The question for the owner (up to 500 characters)
    question: String,
    /// 1-8 options: {label (up to 80), description? (up to 500)}
    options: Vec<pathloom_core::DecisionOption>,
    /// Index of the option you recommend
    recommended: Option<usize>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListDecisionsParams {
    /// true = only unanswered decisions
    open: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct InitParams {
    /// Project name (default: folder name)
    name: Option<String>,
    /// Also write .agents/skills/pathloom/SKILL.md for other agents (Codex, Gemini CLI, Cursor)
    agents_skill: Option<bool>,
    /// Start from a plan template (ids from list_templates)
    template: Option<String>,
    /// Template language: en | uk (default: system language)
    lang: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ApplyTemplateParams {
    /// Template id (from list_templates)
    id: String,
    /// en | uk (default: system language)
    lang: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct HeartbeatParams {
    /// Only this task (default: all your claims); claims it when you do not hold it yet
    task_id: Option<String>,
    /// What you are doing now, e.g. "running tests" (replaces the claim note)
    note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GateParams {
    /// Gate stage key (kind: gate)
    key: String,
    /// Result of running the gate's `check` command: command, exit_code, duration_ms?, summary?, log?
    evidence: pathloom_core::Evidence,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct UsageParams {
    /// Default 0 (e.g. when you only report the weekly limit)
    tokens_in: Option<u64>,
    tokens_out: Option<u64>,
    /// US dollars, if known
    cost_usd: Option<f64>,
    /// Stage the work was for
    stage: Option<String>,
    /// Task the work was for (its stage is added too)
    task_id: Option<String>,
    /// Model that did the work, e.g. opus
    model: Option<String>,
    /// Share of your weekly limit used so far, 0-100
    percent_weekly: Option<f64>,
    /// When the weekly limit resets (RFC3339)
    resets_at: Option<String>,
    /// Short note, e.g. "planning session"
    note: Option<String>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ImportParams {
    /// Format of `text`: spec-kit (GitHub Spec Kit tasks.md)
    format: String,
    /// File contents
    text: String,
    /// Stage key prefix, 1-5 letters (default: initials of the feature name)
    prefix: Option<String>,
    /// Board for new cards (default roadmap)
    board: Option<String>,
    /// Report only; write nothing
    dry_run: Option<bool>,
    /// Store a proposal for the user instead of writing
    propose: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ExportParams {
    /// md | csv | github (JSON array of issues {title, body, labels}) | html (self-contained page)
    format: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct HistoryParams {
    /// Entries to return (default 20, max 200)
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RevertParams {
    /// Entry id from list_history
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CommentParams {
    /// Stage key
    stage: String,
    /// One-line comment text
    text: String,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LayoutParams {
    /// Board name (default roadmap)
    board: Option<String>,
    /// Move only the cards of these stage keys; omit to lay out every card
    only_new: Option<Vec<String>>,
    #[schemars(schema_with = "session_schema")]
    session: Option<SessionRef>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RegisterParams {
    /// Display name, up to 40 characters
    name: Option<String>,
    /// #rgb or #rrggbb
    color: Option<String>,
    /// One emoji (up to 2 characters) or assets/<file>.png|jpg|webp|svg
    avatar: Option<String>,
    /// Free label: agent (default), orchestrator, reviewer, ...
    kind: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RunCheckParams {
    /// A command from the owner's allow-list (project.toml `checks`), exactly as written there
    command: String,
    /// Task to close when the check passes
    task_id: Option<String>,
    /// Close the task on exit code 0 (default true)
    done: Option<bool>,
    /// Kill the command after this many minutes (default 30, max 180)
    timeout_minutes: Option<u64>,
    /// When the check fails, add a `Fix: ...` task to this stage
    fail_stage: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ReviewParams {
    /// Task under review
    task_id: String,
    /// New findings {text (one line, up to 500), severity? high | med | low}: they open the next round
    findings: Option<Vec<pathloom_core::NewFinding>>,
    /// Ids of findings that are fixed now
    fixed: Option<Vec<u32>>,
    /// true = close the review as passed; refused while findings are open unless `force`
    passed: Option<bool>,
    /// Pass although findings are open (only when the owner said so)
    force: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ArtifactParams {
    /// Task the screenshot belongs to
    task_id: String,
    /// Image file (png, jpg, jpeg, webp, gif; up to 10 MiB): project-relative or absolute path
    path: String,
    /// before | after
    label: Option<String>,
    /// dark | light
    theme: Option<String>,
    caption: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ReportParams {
    /// Look back this many days (default 7, max 366)
    days: Option<u32>,
    /// en | uk (default: system language)
    lang: Option<String>,
}

/// The `--tools core` list: enough for a normal work loop, a fraction of the schema tokens.
pub const CORE_TOOLS: [&str; 14] = [
    "resume", "next", "get_stage", "search", "claim_task", "heartbeat", "set_task", "run_check", "review_task",
    "add_artifact", "add_comment", "apply", "request_approval", "ask_decision",
];

#[derive(Clone)]
pub struct PathloomServer {
    root: PathBuf,
    /// Folder the server was launched in (a git worktree may differ from `root`).
    cwd: PathBuf,
    read_only: bool,
    author: Option<String>,
    /// Random id of this server process: claims made through it carry it, and only it keeps them alive.
    conn: String,
    /// Launch dir when it is a linked git worktree outside the project root (else `None`).
    worktree: Option<String>,
    /// One `run_check` at a time per server.
    run_lock: Arc<std::sync::Mutex<()>>,
    tool_router: ToolRouter<PathloomServer>,
}

/// The launch dir `cwd` when it is a linked git worktree that lies outside the project `root`.
fn worktree_of(root: &Path, cwd: &Path) -> Option<String> {
    pathloom_core::gitsrc::main_checkout(cwd)?;
    let (c, r) = (std::fs::canonicalize(cwd).ok()?, std::fs::canonicalize(root).ok()?);
    (!c.starts_with(r)).then(|| cwd.to_string_lossy().into_owned())
}

fn new_conn_id() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    hash_bytes(format!("conn-{nanos}-{}", std::process::id()).as_bytes())[..12].to_string()
}

/// Normalized agent name used by claims and the log: `--author`, else the client name, else `agent`.
fn agent_name(author: &Option<String>, peer: &Peer<RoleServer>) -> String {
    if let Some(a) = author {
        return a.clone();
    }
    match peer.peer_info() {
        Some(info) if !info.client_info.name.trim().is_empty() => format!("agent:{}", info.client_info.name.trim()),
        _ => "agent".into(),
    }
}

fn finish(r: ApiResult<Value>) -> CallToolResult {
    match r {
        Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
        Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_json().to_string())]),
    }
}

impl PathloomServer {
    fn project(&self) -> ApiResult<Project> {
        ops::open_project(&self.root).map_err(|mut e| {
            if e.code == "NOT_FOUND" {
                e.message = format!("{} in {}: call init_project to create one here", e.message, self.root.display());
            }
            e
        })
    }

    fn guard(&self) -> ApiResult<()> {
        if self.read_only { Err(ApiError::read_only()) } else { Ok(()) }
    }

    /// Placeholder actor for read-only tools (never logs).
    fn actor_anon(&self) -> ops::Actor {
        ops::Actor::new("agent", "mcp")
    }

    /// Identity for claims and the log: normalized client name (or `--author`), with the optional session.
    fn actor(&self, ctx: &RequestContext<RoleServer>, session: Option<SessionRef>) -> ApiResult<ops::Actor> {
        ops::Actor::new(&self.author(ctx), "mcp").with_session(session)
    }

    fn author(&self, ctx: &RequestContext<RoleServer>) -> String {
        agent_name(&self.author, &ctx.peer)
    }

    /// Server with the tools of `tools` (`all`, `core` or a comma-separated list); unknown names are an error.
    fn new(root: PathBuf, cwd: PathBuf, read_only: bool, author: Option<String>, tools: &str) -> Result<Self, String> {
        let mut router = Self::tool_router();
        if read_only {
            // A read-only server lists (and runs) read tools only: writers would only answer READ_ONLY.
            let writers: Vec<String> = router
                .map
                .iter()
                .filter(|(_, r)| r.attr.annotations.as_ref().and_then(|a| a.read_only_hint) != Some(true))
                .map(|(k, _)| k.to_string())
                .collect();
            writers.iter().for_each(|k| router.remove_route(k));
        }
        let build = |tool_router| PathloomServer {
            worktree: worktree_of(&root, &cwd),
            root: root.clone(),
            cwd: cwd.clone(),
            read_only,
            author: author.clone(),
            conn: new_conn_id(),
            run_lock: Arc::default(),
            tool_router,
        };
        let keep: Vec<String> = match tools.trim() {
            "" | "all" => return Ok(build(router)),
            "core" => CORE_TOOLS.iter().map(|t| t.to_string()).collect(),
            list => list.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect(),
        };
        if let Some(bad) = keep.iter().find(|t| !router.has_route(t)) {
            return Err(format!("unknown tool `{bad}` in --tools (use core, all or names from the tool list)"));
        }
        let drop: Vec<String> = router.map.keys().map(|k| k.to_string()).filter(|k| !keep.contains(k)).collect();
        drop.iter().for_each(|k| router.remove_route(k));
        Ok(build(router))
    }
}

#[tool_router]
impl PathloomServer {
    #[tool(
        description = "Create a Pathloom project (.pathloom/ and plan/) in the folder this server runs in. Only when project_info says there is none and the user wants a plan here.",
        annotations(title = "Create project", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn init_project(&self, Parameters(a): Parameters<InitParams>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let name = a.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
                self.root.file_name().map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned())
            });
            if let Some(t) = &a.template {
                crate::tpl::check(t, a.lang.as_deref())?;
            }
            let p = Project::init(&self.root, name.trim())?;
            let mut v = json!({"name": name.trim(), "root": p.root.to_string_lossy(), "plan_dir": p.config.plan_dir});
            if let Some(t) = &a.template {
                v["template"] = crate::tpl::apply(&p, t, a.lang.as_deref(), true)?["report"].clone();
            }
            if a.agents_skill.unwrap_or(false) {
                let path = ops::install_skill(&p.root, std::path::Path::new(".agents/skills"), false)?;
                v["skill"] = json!(path.to_string_lossy());
            }
            Ok(v)
        })())
    }

    #[tool(
        description = "Plan templates: built-in (product-launch, book, renovation, course, content-plan, research, test-plan, design-sprint, client-project, software-feature) and the user's own. Each has id, title, description, builtin, langs.",
        annotations(title = "List plan templates", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn list_templates(&self) -> CallToolResult {
        finish(Ok(crate::tpl::list(None)))
    }

    #[tool(
        description = "Add a template's stages, tasks, dependencies and frames to the plan (new keys; existing stages are untouched). In review mode it stores a proposal the user approves instead of writing.",
        annotations(title = "Apply plan template", read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn apply_template(&self, Parameters(a): Parameters<ApplyTemplateParams>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            crate::tpl::apply(&self.project()?, &a.id, a.lang.as_deref(), false)
        })())
    }

    #[tool(
        description = "Project summary: boards, stage counts per status, top 5 next tasks, review mode. Call this first.",
        annotations(title = "Project summary", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn project_info(&self) -> CallToolResult {
        finish(self.project().and_then(|p| {
            let mut v = ops::project_info(&p, self.read_only)?;
            // A server started in a git worktree works on the main checkout's plan: tell where it runs.
            if let Some(w) = &self.worktree {
                v["worktree"] = json!(w);
            }
            Ok(v)
        }))
    }

    #[tool(
        description = "List stages (key, title, status, progress, who, priority, due). Filters: status, who, board, query. Paginated.",
        annotations(title = "List stages", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn list_stages(&self, Parameters(a): Parameters<ListStagesParams>) -> CallToolResult {
        finish((|| {
            let f = StageFilter {
                status: a.status.as_deref().map(ops::parse_status).transpose()?,
                who: a.who.as_deref().map(ops::parse_who).transpose()?,
                board: a.board,
                query: a.query,
            };
            ops::list_stages(&self.project()?, &f, a.limit.unwrap_or(0), a.cursor.as_deref())
        })())
    }

    #[tool(
        description = "One stage in full (tasks, comments, depends, status, live `claims`) plus `hash`. Pass the hash in apply.expected to detect concurrent edits.",
        annotations(title = "Get stage", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn get_stage(&self, Parameters(a): Parameters<KeyParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::get_stage(&p, &a.key)))
    }

    #[tool(
        description = "Open tasks you can work on now (stages that are ready or active), sorted by priority, due date, file order. Tasks you claimed come first (`claimed_by`); tasks claimed by other agents are hidden.",
        annotations(title = "Next tasks", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn next(&self, Parameters(a): Parameters<NextParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            let agent = match a.agent.as_deref() {
                Some(x) => ops::normalize_agent(x),
                None => self.actor(&ctx, None)?.name,
            };
            let p = self.project()?;
            let tasks = p.next_tasks_for(a.limit.unwrap_or(10), Some(&agent))?;
            Ok(ops::next_result(&p, json!(tasks)))
        })())
    }

    #[tool(
        description = "Call when you START a task, before the work: the user sees your name on its card, other agents skip it. Claiming again renews; CLAIMED when someone else holds it. Done releases it.",
        annotations(title = "Claim task", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn claim_task(&self, Parameters(a): Parameters<ClaimParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let secs = a.ttl_minutes.unwrap_or(0).saturating_mul(60);
            // A worktree launch dir is the natural answer to "where is the work" when the caller gave none.
            let worktree = a.worktree.or_else(|| self.worktree.clone());
            let d = pathloom_core::Delegation { by: a.by, parent: a.parent, branch: a.branch, worktree, conn: Some(self.conn.clone()) };
            ops::claim_task(&self.project()?, &self.actor(&ctx, a.session)?, &a.task_id, secs, a.note.as_deref().unwrap_or(""), &d)
        })())
    }

    #[tool(
        description = "Report where a task is in delivery: claimed, pushed, merged, verified or accepted, with branch, commit sha (7-40 hex) and evidence files (screenshots). The user sees the pipeline on the task card. Also counts as a heartbeat.",
        annotations(title = "Set task delivery status", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn set_task_status(&self, Parameters(a): Parameters<TaskStatusParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let ev = a.evidence.unwrap_or_default();
            ops::set_task_status(&self.project()?, &self.actor(&ctx, a.session)?, &a.task_id, &a.status, a.branch.as_deref(), a.sha.as_deref(), &ev)
        })())
    }

    #[tool(
        description = "Git commits whose subject starts with a stage or task id (`AUTH-02: message`, `AUTH-02, 03: ...`, `AUTH: ...`), newest first. Empty without git.",
        annotations(title = "List linked commits", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn list_commits(&self, Parameters(a): Parameters<CommitsParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::commits(&p, a.stage.as_deref(), a.task.as_deref(), a.limit)))
    }

    #[tool(
        description = "Release your claim on a task without finishing it. force=true takes over another agent's claim: only when the user asks.",
        annotations(title = "Release task claim", read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn release_task(&self, Parameters(a): Parameters<ReleaseParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            ops::release_task(&self.project()?, &self.actor(&ctx, a.session)?, &a.task_id, a.force.unwrap_or(false))
        })())
    }

    #[tool(
        description = "Recent actions of agents and humans on this plan (who did what, newest first). Check it to see what others changed. Optional stage filter.",
        annotations(title = "Recent activity", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn activity(&self, Parameters(a): Parameters<ActivityParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::activity(&p, a.limit.unwrap_or(0), a.stage.as_deref())))
    }

    #[tool(
        description = "Parse a quick-add sentence (en/uk) into a draft {title, stage, due, who, unmatched} against this plan's stages. Read-only: nothing is created; use `apply` to add the task.",
        annotations(title = "Parse quick-add text", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn parse_quick_add(&self, Parameters(a): Parameters<QuickAddParams>) -> CallToolResult {
        finish(self.project().and_then(|p| crate::people::parse(&p, &a.text)))
    }

    #[tool(
        description = "Schedule from today over hard dependencies: start, finish, slack against `due`, float and critical path per stage (stage `estimate` in days, default 1; done stages take 0).",
        annotations(title = "Schedule and critical path", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn schedule(&self) -> CallToolResult {
        finish(self.project().and_then(|p| crate::people::schedule(&p)))
    }

    #[tool(
        description = "Deep link that opens the project, a stage key or a task id in the Pathloom app. Put it in messages and PRs.",
        annotations(title = "Make deep link", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn make_link(&self, Parameters(a): Parameters<MakeLinkParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::make_link(&p, a.id.as_deref())))
    }

    #[tool(
        description = "Agenda for the owner: overdue stages, stages due within `days` (default 1 = today), blocked stages, and what waits for the owner (inbox). Done stages are left out.",
        annotations(title = "Owner agenda", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn agenda(&self, Parameters(a): Parameters<AgendaParams>) -> CallToolResult {
        finish(self.project().and_then(|p| crate::agenda::agenda(&p, a.days.unwrap_or(1))))
    }

    #[tool(
        description = "Case-insensitive text search over stage keys/titles/descriptions and task titles.",
        annotations(title = "Search plan", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn search(&self, Parameters(a): Parameters<SearchParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::search(&p, &a.query, a.limit.unwrap_or(0))))
    }

    #[tool(
        description = "Batch create/update stages, tasks, links, frames, comments from a spec; all or nothing. Use dry_run first. In review mode or with propose=true it stores a proposal for the user instead of writing.",
        annotations(title = "Apply plan changes", read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn apply(&self, Parameters(a): Parameters<ApplyParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            let dry = a.dry_run.unwrap_or(false);
            if !dry {
                self.guard()?;
            }
            let mut spec = ops::parse_spec_value(&a.spec)?;
            let p = self.project()?;
            let done: Vec<String> = spec.stages.iter().flat_map(|s| s.tasks_done.iter().cloned()).collect();
            ops::require_no_evidence_policy(&p, &done)?;
            let (propose, actor) = (a.propose.unwrap_or(false), self.actor(&ctx, a.session)?);
            // require_approval: an agent's direct changes do not close tasks, they send them to review.
            let direct = !dry && !propose && p.config.agent_changes == pathloom_core::AgentChanges::Auto;
            let diverted = if direct { ops::divert_done_to_review(&p, &mut spec)? } else { vec![] };
            let v = ops::submit_with(&p, &spec, &self.author(&ctx), dry, false, propose)?;
            let v = ops::review_diverted(&p, &actor, &diverted, v)?;
            Ok(ops::log_submit(&p, &actor, "apply", &spec, v))
        })())
    }

    #[tool(
        description = "Proposals made with apply (state: pending | approved | rejected | conflict | all) with `changes` and the owner's `decision`. conflict = nothing applied: re-read and propose again.",
        annotations(title = "List proposals", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn list_proposals(&self, Parameters(a): Parameters<ListProposalsParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::list_proposals(&p, a.state.as_deref())))
    }

    #[tool(
        description = "Relay a human's decision on a proposal; needs allow_client_answers, `human` must not be you, never your own proposal.",
        annotations(title = "Relay proposal decision", read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn decide_proposal(&self, Parameters(a): Parameters<DecideProposalParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, a.session)?;
            ops::decide_proposal_for(&self.project()?, &actor, &a.id, a.approve, a.comment.as_deref(), &a.human)
        })())
    }

    #[tool(
        description = "Mark a task or subtask done (true) or not done (false). Attach `evidence` so it shows as verified. With require_approval on the result is state review.",
        annotations(title = "Mark task done or open", read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn set_task(&self, Parameters(a): Parameters<SetTaskParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            // Only Pathloom itself (run_check) may claim it ran the command.
            let evidence = a.evidence.map(|mut e| {
                e.run_by_pathloom = false;
                e
            });
            ops::set_task(&self.project()?, &self.actor(&ctx, a.session)?, if a.done { "task done" } else { "task undo" }, &a.task_id, a.done, evidence, true)
        })())
    }

    #[tool(
        description = "Ask the owner to approve your work on a task (`files`, `note`); the task waits in review. Read the outcome with get_approvals.",
        annotations(title = "Request approval", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn request_approval(&self, Parameters(a): Parameters<RequestApprovalParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, a.session)?;
            ops::request_approval(&self.project()?, &actor, &a.task_id, &a.files.unwrap_or_default(), a.note.as_deref())
        })())
    }

    #[tool(
        description = "Publish your session's live state (working | waiting | blocked | error | done) on a task or stage card. Call at every change.",
        annotations(title = "Update session state", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn update_session(&self, Parameters(a): Parameters<UpdateSessionParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            ops::update_session(&self.project()?, &self.actor(&ctx, Some(a.session))?, a.task_id.as_deref(), a.stage.as_deref())
        })())
    }

    #[tool(
        description = "Relay a human's approve/reject of a task in review; needs allow_client_answers, `human` must not be you. The first answer wins.",
        annotations(title = "Relay approval answer", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn respond_approval(&self, Parameters(a): Parameters<RespondApprovalParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, a.session)?;
            ops::respond_approval(&self.project()?, &actor, &a.task_id, a.approve, &a.reasons.unwrap_or_default(), a.comment.as_deref(), &a.human)
        })())
    }

    #[tool(
        description = "Relay a human's answer to an open decision (option label or free text); needs allow_client_answers, `human` must not be you. The first answer wins.",
        annotations(title = "Relay decision answer", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn answer_decision(&self, Parameters(a): Parameters<AnswerDecisionParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, a.session)?;
            ops::answer_decision_for(&self.project()?, &actor, &a.task_id, &a.choice, &a.human)
        })())
    }

    #[tool(
        description = "Approvals of all stages with state (pending | approved | rejected), files, note, reasons, comment. Filter by state. Only the owner decides.",
        annotations(title = "List approvals", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn get_approvals(&self, Parameters(a): Parameters<GetApprovalsParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::approvals(&p, a.state.as_deref())))
    }

    #[tool(
        description = "Ask the owner a question with 1-8 options on a task; it stays open until answered. Read the answer with list_decisions or get_stage.",
        annotations(title = "Ask owner a decision", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn ask_decision(&self, Parameters(a): Parameters<AskDecisionParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, a.session)?;
            ops::ask_decision(&self.project()?, &actor, &a.task_id, &a.question, a.options, a.recommended)
        })())
    }

    #[tool(
        description = "Decisions of all stages: task_id, stage, title, question, options, recommended, choice (the owner's answer, absent while open), at, by, asked_by. open=true lists only unanswered ones.",
        annotations(title = "List decisions", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn list_decisions(&self, Parameters(a): Parameters<ListDecisionsParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::decisions(&p, a.open.unwrap_or(false))))
    }

    #[tool(
        description = "Still working: refreshes your claims so they do not show as silent or expire; `note` says what you do. Call every few minutes in long steps.",
        annotations(title = "Heartbeat", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn heartbeat(&self, Parameters(a): Parameters<HeartbeatParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            ops::heartbeat(&self.project()?, &self.actor(&ctx, None)?, a.task_id.as_deref(), a.note.as_deref())
        })())
    }

    #[tool(
        description = "Import another tool's task list (spec-kit, md, csv, notion, trello) as stages. Use dry_run first; propose=true stores a proposal.",
        annotations(title = "Import tasks", read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn import_tasks(&self, Parameters(a): Parameters<ImportParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            let dry = a.dry_run.unwrap_or(false);
            if !dry {
                self.guard()?;
            }
            let (p, actor) = (self.project()?, self.actor(&ctx, None)?);
            ops::import_as(&p, &actor, &a.format, &a.text, a.prefix.as_deref(), a.board.as_deref(), dry, false, a.propose.unwrap_or(false))
        })())
    }

    #[tool(
        description = "The plan as text: format md (Markdown checklist), csv, github (JSON array of {title, body, labels}, one per open task; no network) or html (one self-contained read-only page). Returns {format, text}.",
        annotations(title = "Export plan", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn export_plan(&self, Parameters(a): Parameters<ExportParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::export_plan(&p, &a.format)))
    }

    #[tool(
        description = "Change history, newest first: {entries: [{id, at, action, files}]}. Every logged action that changed plan files is an entry; revert_change undoes one.",
        annotations(title = "List change history", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn list_history(&self, Parameters(a): Parameters<HistoryParams>) -> CallToolResult {
        finish(self.project().and_then(|p| ops::history(&p, a.limit.unwrap_or(0))))
    }

    #[tool(
        description = "Undo one history entry by id; CONFLICT when its files changed since. FORBIDDEN in review mode.",
        annotations(title = "Revert change", read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn revert_change(&self, Parameters(a): Parameters<RevertParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            ops::revert_change(&self.project()?, &self.actor(&ctx, None)?, &a.id, true)
        })())
    }

    #[tool(
        description = "Record the result of a gate stage's check (kind: gate, its `check` command, e.g. npm test). Run the command yourself first. exit_code 0 makes the gate done; non-zero reopens it.",
        annotations(title = "Record gate result", read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn set_gate(&self, Parameters(a): Parameters<GateParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let mut evidence = a.evidence;
            evidence.run_by_pathloom = false;
            ops::set_gate(&self.project()?, &self.actor(&ctx, a.session)?, &a.key, evidence)
        })())
    }

    #[tool(
        description = "Optional: report tokens/cost of your work (for a stage or task_id, with the model) so the user sees spending per stage and model; percent_weekly (0-100) + resets_at report your weekly limit. Pathloom only stores what you report.",
        annotations(title = "Report usage", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn report_usage(&self, Parameters(a): Parameters<UsageParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let u = pathloom_core::Usage {
                tokens_in: a.tokens_in.unwrap_or(0),
                tokens_out: a.tokens_out.unwrap_or(0),
                cost_usd: a.cost_usd,
                model: a.model,
                percent_weekly: a.percent_weekly,
                resets_at: a.resets_at,
            };
            ops::report_usage(&self.project()?, &self.actor(&ctx, a.session)?, u, a.stage.as_deref(), a.task_id.as_deref(), a.note.as_deref().unwrap_or(""))
        })())
    }

    #[tool(
        description = "Add a one-line comment to a stage, authored as the connected agent.",
        annotations(title = "Add comment", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn add_comment(&self, Parameters(a): Parameters<CommentParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            ops::add_comment(&self.project()?, &self.actor(&ctx, a.session)?, &a.stage, &self.author(&ctx), &a.text)
        })())
    }

    #[tool(
        description = "Auto-layout cards on a board, left to right by dependencies. only_new limits which cards move.",
        annotations(title = "Lay out board", read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn layout_board(&self, Parameters(a): Parameters<LayoutParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            ops::layout(&self.project()?, &self.actor(&ctx, a.session)?, a.board.as_deref().unwrap_or("roadmap"), &a.only_new.unwrap_or_default())
        })())
    }

    #[tool(
        description = "Register or update your own display profile (name, color, avatar, kind) shown in the app and in logs. Your id is your caller identity. Call once at session start.",
        annotations(title = "Register agent profile", read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn register_agent(&self, Parameters(a): Parameters<RegisterParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, None)?;
            let patch = ops::ProfilePatch { name: a.name, color: a.color, avatar: a.avatar, kind: a.kind };
            ops::set_agent(&self.project()?, &actor, "register_agent", &actor.name, patch)
        })())
    }

    #[tool(
        description = "All agent profiles (id, name, color, avatar, kind).",
        annotations(title = "List agents", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn list_agents(&self) -> CallToolResult {
        finish(self.project().and_then(|p| ops::list_agents(&p)))
    }

    #[tool(
        description = "Run a command from the owner's allow-list (`pathloom checks add`) in the server's folder; the result is stored as evidence. With task_id and exit 0 the task is done; fail_stage adds a `Fix:` task on failure. Others: FORBIDDEN.",
        annotations(title = "Run allowed check", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
    )]
    async fn run_check(&self, Parameters(a): Parameters<RunCheckParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        let prep = (|| {
            self.guard()?;
            Ok::<_, ApiError>((self.project()?, self.actor(&ctx, None)?))
        })();
        let (p, actor) = match prep {
            Ok(x) => x,
            Err(e) => return finish(Err(e)),
        };
        let cwd = self.cwd.clone();
        let args = crate::checks::RunCheck { command: a.command, task_id: a.task_id, done: a.done, timeout_minutes: a.timeout_minutes, fail_stage: a.fail_stage };
        // A check can run for hours: keep the async workers (and the keep-alive task) free.
        let lock = self.run_lock.clone();
        let r = tokio::task::spawn_blocking(move || {
            let _one_at_a_time = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            crate::checks::run_check(&p, &actor, &cwd, &args)
        })
        .await;
        finish(r.unwrap_or_else(|e| Err(ApiError::new("INTERNAL", e.to_string()))))
    }

    #[tool(
        description = "Record review work on a task: `findings` open the next round, `fixed` lists fixed ids, `passed: true` closes it (refused while findings are open unless force=true; not for your own claim).",
        annotations(title = "Record code review", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn review_task(&self, Parameters(a): Parameters<ReviewParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, None)?;
            ops::review_task(&self.project()?, &actor, &a.task_id, &a.findings.unwrap_or_default(), &a.fixed.unwrap_or_default(), a.passed, a.force.unwrap_or(false))
        })())
    }

    #[tool(
        description = "Attach a screenshot (png, jpg, webp, gif, up to 10 MiB) to a task, optional label before|after, theme, caption. Its stored path works as evidence {link}.",
        annotations(title = "Attach screenshot", read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn add_artifact(&self, Parameters(a): Parameters<ArtifactParams>, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| {
            self.guard()?;
            let actor = self.actor(&ctx, None)?;
            ops::add_shot(&self.project()?, &actor, &a.task_id, &a.path, a.label.as_deref(), a.theme.as_deref(), a.caption.as_deref())
        })())
    }

    #[tool(
        description = "Call this once at session start: project, your claims, your last 10 actions, the next 5 tasks, what waits for the owner and stage counts, in one result.",
        annotations(title = "Resume session", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn resume(&self, ctx: RequestContext<RoleServer>) -> CallToolResult {
        finish((|| ops::resume(&self.project()?, &self.actor(&ctx, None)?))())
    }

    #[tool(
        description = "Progress in plain words for the owner or a stand-up: tasks done in the last `days` (default 7), risks (overdue and blocked stages), what waits for the owner, and a one-line `text`.",
        annotations(title = "Progress report", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn report(&self, Parameters(a): Parameters<ReportParams>) -> CallToolResult {
        finish(self.project().and_then(|p| crate::agenda::report(&p, a.days.unwrap_or(7), a.lang.as_deref())))
    }

    #[tool(
        description = "Check project integrity: broken depends, cycles, bad task ids, cards of missing stages. `hints` lists readability fixes (redundant links, oversized stages, missing descriptions): apply them.",
        annotations(title = "Validate project", read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn validate(&self) -> CallToolResult {
        finish(self.project().and_then(|p| ops::validate(&p, &self.actor_anon(), false)))
    }
}

fn resources() -> Vec<(&'static str, &'static str, &'static str, String)> {
    let js = |k| serde_json::to_string_pretty(&schema(k)).unwrap_or_default();
    vec![
        ("pathloom://guide/workflow", "Workflow guide", "text/markdown", GUIDE.to_string()),
        ("pathloom://schema/stage", "Stage JSON Schema", "application/json", js(SchemaKind::Stage)),
        ("pathloom://schema/board", "Board JSON Schema", "application/json", js(SchemaKind::Board)),
        ("pathloom://schema/spec", "Apply spec JSON Schema", "application/json", js(SchemaKind::Spec)),
    ]
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for PathloomServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
            .with_server_info(Implementation::new("pathloom", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Pathloom project plan. Start with resume (or project_info), then next. When you start a task, call claim_task first: the user watches the board and sees what you are doing only through your claim. set_task done releases it. Read pathloom://guide/workflow for the rules."
                    .to_string(),
            )
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let items = resources()
            .into_iter()
            .map(|(uri, name, mime, _)| Resource::new(uri, name).with_mime_type(mime))
            .collect();
        Ok(ListResourcesResult::with_all_items(items))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let Some((uri, _, mime, text)) = resources().into_iter().find(|r| r.0 == request.uri) else {
            return Err(ErrorData::resource_not_found(format!("unknown resource {}", request.uri), None));
        };
        let contents = ResourceContents::TextResourceContents {
            uri: uri.to_string(),
            mime_type: Some(mime.to_string()),
            text,
            meta: None,
        };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

/// How often the connection tells the claims of its agent that it is still open.
const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(60);

/// While the transport is open, mark the claims made through this connection alive every minute
/// (`Project::keep_alive`). No project (yet) is a no-op; the file work runs off the async workers.
async fn keep_alive_loop(root: PathBuf, conn: String) {
    let mut tick = tokio::time::interval(KEEP_ALIVE_EVERY);
    tick.tick().await; // the first tick is immediate: claims made right now are fresh anyway
    loop {
        tick.tick().await;
        let (root, conn) = (root.clone(), conn.clone());
        let _ = tokio::task::spawn_blocking(move || ops::open_project(&root).map(|p| p.keep_alive(&conn))).await;
    }
}

/// Serve MCP on stdio until the client disconnects. Nothing else may write to stdout.
/// `tools`: `all`, `core` or a comma-separated list of tool names (unknown names are an error at start).
pub fn run(root: PathBuf, read_only: bool, author: Option<String>, tools: &str) -> Result<(), String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| root.clone());
    let server = PathloomServer::new(root.clone(), cwd, read_only, author, tools)?;
    let conn = server.conn.clone();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let service = server.serve(stdio()).await.map_err(|e| e.to_string())?;
        // A read-only server makes no claims and must not write to the project at all.
        let keep_alive = (!read_only).then(|| tokio::spawn(keep_alive_loop(root, conn)));
        let quit = service.waiting().await.map_err(|e| e.to_string());
        if let Some(k) = keep_alive {
            k.abort();
        }
        quit.map(drop)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(tools: &str) -> Result<PathloomServer, String> {
        PathloomServer::new(PathBuf::from("."), PathBuf::from("."), false, None, tools)
    }

    #[test]
    fn every_tool_declares_title_and_all_four_hints() {
        let tools = server("all").unwrap().tool_router.list_all();
        assert_eq!(tools.len(), 45, "tool count changed: update the contract and this test");
        for t in &tools {
            let a = t.annotations.as_ref().unwrap_or_else(|| panic!("{} has no annotations", t.name));
            assert!(a.title.as_deref().is_some_and(|x| !x.is_empty()), "{} has no title", t.name);
            assert!(
                a.read_only_hint.is_some() && a.destructive_hint.is_some() && a.idempotent_hint.is_some() && a.open_world_hint.is_some(),
                "{} lacks one of the four hints",
                t.name
            );
            // A read-only tool is never destructive.
            assert!(a.read_only_hint != Some(true) || a.destructive_hint == Some(false), "{}", t.name);
        }
        let names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
        for want in [
            "init_project", "list_templates", "apply_template", "project_info", "list_stages", "get_stage", "next", "claim_task",
            "set_task_status", "list_commits", "release_task", "activity", "parse_quick_add", "schedule", "make_link", "agenda",
            "search", "apply", "list_proposals", "decide_proposal", "set_task", "request_approval", "update_session",
            "respond_approval", "answer_decision", "get_approvals", "ask_decision", "list_decisions", "heartbeat", "import_tasks",
            "export_plan", "list_history", "revert_change", "set_gate", "report_usage", "add_comment", "layout_board",
            "register_agent", "list_agents", "validate", "run_check", "review_task", "add_artifact", "resume", "report",
        ] {
            assert!(names.iter().any(|n| n == want), "missing tool {want}");
        }
        let by = |n: &str| tools.iter().find(|t| t.name == n).and_then(|t| t.annotations.clone()).unwrap();
        assert_eq!(by("run_check").open_world_hint, Some(true));
        assert_eq!((by("project_info").read_only_hint, by("project_info").idempotent_hint), (Some(true), Some(true)));
        for n in ["apply", "apply_template", "import_tasks", "revert_change", "decide_proposal", "layout_board", "set_task", "set_gate", "release_task"] {
            assert_eq!(by(n).destructive_hint, Some(true), "{n}");
        }
        for n in ["add_comment", "claim_task", "add_artifact"] {
            assert_eq!(by(n).destructive_hint, Some(false), "{n}");
        }
    }

    #[test]
    fn tool_profiles() {
        let count = |t: &str| server(t).unwrap().tool_router.list_all().len();
        assert_eq!((count("all"), count("")), (45, 45));
        assert_eq!(count("core"), CORE_TOOLS.len());
        let names: Vec<String> = server("core").unwrap().tool_router.list_all().iter().map(|t| t.name.to_string()).collect();
        assert!(CORE_TOOLS.iter().all(|c| names.iter().any(|n| n == c)), "every core tool exists");
        assert_eq!(count("next, search"), 2);
        let err = server("next,nope").err().unwrap();
        assert!(err.contains("unknown tool `nope`"), "{err}");
    }
}

//! `pathloom`: CLI and MCP server for Pathloom projects.

mod agenda;
mod checks;
mod cli;
mod mcp;
mod people;
mod ops;
mod schema;
mod telegram;
mod tpl;

use clap::Parser;
use cli::{ChecksCmd, ExportCmd, AgentCmd, ApprovalCmd, BoardCmd, DecisionCmd, Cli, Cmd, GateCmd, GitCmd, ProposalCmd, SessionCmd, SkillCmd, StageCmd, TaskCmd, TemplateCmd};
use ops::{ApiError, ApiResult};
use pathloom_core::events::{Event, EventFilter, EventWatcher, passes};
use pathloom_core::{ApplySpec, DepSpec, Place, Project, SessionRef, StageSpec};
use serde_json::{Value, json};
use std::io::Read;
use std::process::ExitCode;

/// `run` is one big match whose stack frame grows with every command; the 1 MiB main-thread stack on Windows
/// is not enough, so the CLI runs on its own thread with a roomy stack.
const STACK_BYTES: usize = 32 * 1024 * 1024;

fn main() -> ExitCode {
    match std::thread::Builder::new().stack_size(STACK_BYTES).spawn(real_main).map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        _ => {
            eprintln!("error [INTERNAL]: the command panicked or could not start");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => code,
        Err(e) => {
            if cli.json {
                eprintln!("{}", e.to_json());
            } else {
                eprintln!("error [{}]: {}", e.code, e.message);
            }
            ExitCode::FAILURE
        }
    }
}

/// Run `cmd` through the system shell in the current folder and record it as evidence. Pathloom writes the log
/// and reads commit and branch from git itself (nothing is self-reported); the log tail goes to stderr.
fn run_check(p: &Project, actor: &ops::Actor, cmd: &str, summary: &Option<String>) -> ApiResult<pathloom_core::Evidence> {
    let cwd = std::env::current_dir().map_err(|e| ApiError::new("IO_ERROR", e.to_string()))?;
    let timeout = std::time::Duration::from_secs(checks::DEFAULT_TIMEOUT_MIN * 60);
    let (mut e, log) = checks::run_recorded(p, actor, &cwd, cmd, timeout)?;
    eprintln!("{}\nlog: {log}", checks::tail(&p.root.join(&log), 40));
    e.summary = e.summary.or_else(|| summary.clone());
    Ok(e)
}

fn open(cli: &Cli) -> ApiResult<Project> {
    ops::open_project(&ops::locate_root(cli.project.as_deref())?)
}

/// Print `json` (with --json) or the human text. A failed activity-log write is a warning on stderr.
fn emit(cli: &Cli, json: &Value, human: impl FnOnce() -> String) {
    if let Some(w) = json["log_warning"].as_str() {
        eprintln!("warning: {w}");
    }
    if cli.json {
        println!("{json}");
    } else {
        println!("{}", human());
        // agents driving the CLI read stdout: keep the nudge to claim visible there too
        if let Some(h) = json["hint"].as_str() {
            println!("hint: {h}");
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn list(v: &Value, k: &str) -> Vec<String> {
    v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// Human summary of a `submit` result.
fn fmt_submit(v: &Value) -> String {
    let r = &v["report"];
    let mut out = match s(v, "mode") {
        "dry_run" => "dry run (nothing written)".to_string(),
        "proposed" => format!("proposal {} saved; waiting for human review", s(v, "proposal_id")),
        _ => "applied".to_string(),
    };
    for (label, key) in [("created", "created"), ("updated", "updated"), ("frames", "frames_added"), ("warnings", "warnings")] {
        let l = list(r, key);
        if !l.is_empty() {
            out.push_str(&format!("\n  {label}: {}", l.join(", ")));
        }
    }
    if let Some(cards) = r["cards_added"].as_array().filter(|c| !c.is_empty()) {
        let c: Vec<String> = cards.iter().map(|c| format!("{} ({}, {})", s(c, "key"), c["x"].as_f64().unwrap_or(0.0), c["y"].as_f64().unwrap_or(0.0))).collect();
        out.push_str(&format!("\n  cards on {}: {}", s(r, "board"), c.join(", ")));
    }
    let files = list(r, "files");
    if !files.is_empty() {
        out.push_str(&format!("\n  files: {}", files.join(", ")));
    }
    out
}

fn fmt_task(t: &Value) -> String {
    let mut meta = vec![s(t, "stage_key").to_string(), s(t, "priority").to_string()];
    if let Some(d) = t["due"].as_str() {
        meta.push(format!("due {d}"));
    }
    let soft: Vec<String> = list(t, "soft_pending").iter().map(|k| format!("{k} (soft)")).collect();
    if !soft.is_empty() {
        meta.push(format!("after: {}", soft.join(", ")));
    }
    if let Some(by) = t["claimed_by"].as_str() {
        meta.push(format!("claimed by {by}"));
    }
    format!("{:<9} {}  ({})", s(t, "task_id"), s(t, "title"), meta.join(" · "))
}

/// Text of `task show`.
fn fmt_task_show(v: &Value) -> String {
    let mut o = format!(
        "[{}] {} {}
stage: {} {} ({})",
        if v["done"] == true { "x" } else { " " },
        s(v, "task_id"),
        s(v, "title"),
        s(v, "stage"),
        s(v, "stage_title"),
        s(v, "stage_status")
    );
    let mut line = |k: &str, x: String| {
        if !x.is_empty() {
            o.push_str(&format!("
{k}: {x}"));
        }
    };
    line("note", s(v, "note").to_string());
    line("files", list(v, "files").join(", "));
    if let Some(c) = v.get("claim") {
        line("claimed by", format!("{} until {}", s(c, "agent"), s(c, "expires_at")));
    }
    if let Some(e) = v.get("evidence") {
        let cmd = if s(e, "command").is_empty() { s(e, "link").to_string() } else { format!("{} (exit {})", s(e, "command"), e["exit_code"]) };
        line("proof", format!("{cmd} by {}", s(e, "by")));
    }
    if let Some(r) = v.get("run_stats") {
        line("check runs", format!("{} passed{}", s(r, "pass_rate"), if r["flaky"] == true { " · flaky" } else { "" }));
    }
    if let Some(r) = v.get("review") {
        let open = r["findings"].as_array().map_or(0, |f| f.iter().filter(|x| x["fixed"] != true).count());
        line("review", format!("round {} {}, {open} open finding(s)", r["round"], if r["passed"] == true { "passed" } else { "open" }));
    }
    let shots = v["shots"].as_array().map_or(0, Vec::len);
    line("screenshots", if shots > 0 { shots.to_string() } else { String::new() });
    o
}

fn spec_for_stage(key: &str, f: impl FnOnce(&mut StageSpec)) -> ApplySpec {
    let mut st = StageSpec { id: Some(key.into()), ..Default::default() };
    f(&mut st);
    ApplySpec { stages: vec![st], ..Default::default() }
}

fn read_spec_text(file: &str) -> ApiResult<String> {
    let io = |e: std::io::Error| ApiError::new("IO_ERROR", format!("cannot read {file}: {e}"));
    if file == "-" {
        let mut t = String::new();
        std::io::stdin().read_to_string(&mut t).map_err(io)?;
        Ok(t)
    } else {
        std::fs::read_to_string(file).map_err(io)
    }
}

/// Language of `template list` titles: the system language.
fn lang_hint() -> Option<String> {
    Some(pathloom_core::system_lang().into())
}

#[allow(clippy::too_many_lines)]
fn run(cli: &Cli) -> ApiResult<ExitCode> {
    let actor = ops::Actor::new(&cli.author, "cli");
    match &cli.command {
        Cmd::Init { plan_dir, name, agents_skill, template, lang } => {
            let root = match &cli.project {
                Some(p) => std::path::absolute(p),
                None => std::env::current_dir(),
            }
            .map_err(|e| ApiError::new("IO_ERROR", e.to_string()))?;
            let name = name.clone().unwrap_or_else(|| {
                root.file_name().map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned())
            });
            if let Some(t) = template {
                tpl::check(t, lang.as_deref())?;
            }
            let p = Project::init_with(&root, &name, plan_dir)?;
            let mut j = json!({"name": name, "root": p.root.to_string_lossy(), "plan_dir": plan_dir});
            if let Some(t) = template {
                j["template"] = tpl::apply(&p, t, lang.as_deref(), true)?["report"].clone();
            }
            if *agents_skill {
                let path = ops::install_skill(&p.root, std::path::Path::new(".agents/skills"), false)?;
                j["skill"] = json!(path.to_string_lossy());
            }
            emit(cli, &j, || format!("Initialized Pathloom project `{name}` in {}", p.root.display()));
        }
        Cmd::Template(c) => {
            let (j, human) = match c {
                TemplateCmd::List => {
                    let j = tpl::list(lang_hint().as_deref());
                    let lines = j["templates"].as_array().map(|a| {
                        a.iter().map(|t| format!("{}{}	{}", t["id"].as_str().unwrap_or(""), if t["builtin"] == true { "" } else { " (yours)" }, t["title"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("
")
                    });
                    (j, lines.unwrap_or_default())
                }
                TemplateCmd::Save { name, title } => (tpl::save(&open(cli)?, name, title.as_deref())?, format!("Saved template {name}")),
                TemplateCmd::Apply { id, lang } => {
                    let j = tpl::apply(&open(cli)?, id, lang.as_deref(), true)?;
                    let n = j["report"]["created"].as_array().map_or(0, Vec::len);
                    (j, format!("Applied template {id}: {n} stages"))
                }
            };
            emit(cli, &j, || human);
        }
        Cmd::Board(BoardCmd::Create { name, title }) => {
            let p = open(cli)?;
            p.create_board(name, title.as_deref().unwrap_or(name))?;
            emit(cli, &json!({"board": name}), || format!("Created board {name}"));
        }
        Cmd::Board(BoardCmd::List) => {
            let boards = open(cli)?.list_boards()?;
            emit(cli, &json!({"boards": boards}), || boards.join("\n"));
        }
        Cmd::Stage(StageCmd::Add { key, title, after, who, board, direct }) => {
            let p = open(cli)?;
            if p.load_stages()?.iter().any(|s| &s.key == key) {
                return Err(pathloom_core::Error::DuplicateKey(key.clone()).into());
            }
            let who = ops::parse_who(who)?;
            let mut spec = spec_for_stage(key, |st| {
                st.title = Some(title.clone());
                st.who = Some(who);
                if let Some(a) = after {
                    st.depends = Some(vec![DepSpec::Key(a.clone())]);
                    st.place = Some(Place { after: Some(a.clone()), ..Default::default() });
                }
            });
            spec.board = Some(board.clone());
            let v = ops::submit(&p, &spec, &cli.author, false, *direct)?;
            let v = ops::log_submit(&p, &actor, "stage add", &spec, v);
            emit(cli, &v, || fmt_submit(&v));
        }
        Cmd::Stage(StageCmd::RenameKey { key, new_key }) => {
            let p = open(cli)?;
            let (s, files) = p.rename_stage_key_files(key, new_key)?;
            let e = ops::entry("rename_key", format!("{key} renamed to {new_key}"), vec![s.key.clone()], vec![], files);
            let v = ops::log(&p, &actor, e, json!({"from": key, "to": s.key}));
            emit(cli, &v, || format!("Renamed {key} to {new_key}"));
        }
        Cmd::Stage(StageCmd::Show { key }) => {
            let v = ops::get_stage(&open(cli)?, key)?;
            emit(cli, &v, || {
                let mut o = format!(
                    "{} · {}  [{} · {}/{}]\nwho: {} · priority: {}",
                    s(&v, "key"),
                    s(&v, "title"),
                    s(&v, "status"),
                    v["progress"]["done"],
                    v["progress"]["total"],
                    s(&v, "who"),
                    s(&v, "priority")
                );
                if let Some(d) = v["due"].as_str() {
                    o.push_str(&format!(" · due {d}"));
                }
                let deps: Vec<String> = v["depends"]
                    .as_array()
                    .map(|a| a.iter().map(|d| format!("{}{}", s(d, "id"), if d["soft"] == true { " (soft)" } else { "" })).collect())
                    .unwrap_or_default();
                if !deps.is_empty() {
                    o.push_str(&format!("\ndepends: {}", deps.join(", ")));
                }
                for t in v["tasks"].as_array().into_iter().flatten() {
                    o.push_str(&format!("\n[{}] {} {}", if t["done"] == true { "x" } else { " " }, s(t, "id"), s(t, "title")));
                    for sub in t["sub"].as_array().into_iter().flatten() {
                        o.push_str(&format!("\n    [{}] {} {}", if sub["done"] == true { "x" } else { " " }, s(sub, "id"), s(sub, "title")));
                    }
                }
                o.push_str(&format!("\nhash: {}", s(&v, "hash")));
                o
            });
        }
        Cmd::Stage(StageCmd::List { status, who, board, query }) => {
            let p = open(cli)?;
            let f = ops::StageFilter {
                status: status.as_deref().map(ops::parse_status).transpose()?,
                who: who.as_deref().map(ops::parse_who).transpose()?,
                board: board.clone(),
                query: query.clone(),
            };
            let v = ops::list_stages(&p, &f, 500, None)?;
            emit(cli, &v, || {
                v["stages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| {
                        format!(
                            "{:<8} {:<8} {}/{}  {}",
                            s(r, "key"),
                            s(r, "status"),
                            r["progress"]["done"],
                            r["progress"]["total"],
                            s(r, "title")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        }
        Cmd::Task(TaskCmd::Add { key, title, direct }) => {
            let p = open(cli)?;
            let spec = spec_for_stage(key, |st| st.tasks = vec![title.clone()]);
            if p.load_stages()?.iter().all(|s| &s.key != key) {
                return Err(pathloom_core::Error::NotFound(format!("stage {key}")).into());
            }
            let mut v = ops::submit(&p, &spec, &cli.author, false, *direct)?;
            v = ops::log_submit(&p, &actor, "task add", &spec, v);
            if s(&v, "mode") == "applied"
                && let Some(t) = p.load_stage(key)?.tasks.iter().rev().find(|t| &t.title == title)
            {
                v["task_id"] = json!(t.id);
            }
            emit(cli, &v, || {
                let id = s(&v, "task_id");
                if id.is_empty() { fmt_submit(&v) } else { format!("Added {id} {title}") }
            });
        }
        Cmd::Task(TaskCmd::Done { task_id, .. }) | Cmd::Task(TaskCmd::Undo { task_id }) => {
            let done = matches!(cli.command, Cmd::Task(TaskCmd::Done { .. }));
            let p = open(cli)?;
            let evidence = match &cli.command {
                Cmd::Task(TaskCmd::Done { run: Some(cmd), summary, link, .. }) => {
                    let mut e = run_check(&p, &actor, cmd, summary)?;
                    checks::record_run(&p, task_id, &e);
                    e.link.clone_from(link);
                    Some(e)
                }
                Cmd::Task(TaskCmd::Done { link: Some(l), summary, .. }) => {
                    Some(pathloom_core::Evidence { link: Some(l.clone()), summary: summary.clone(), ..Default::default() })
                }
                Cmd::Task(TaskCmd::Done { summary: Some(_), .. }) => {
                    return Err(ApiError::new("INVALID_SPEC", "--summary needs --run or --link"));
                }
                _ => None,
            };
            if let Some(e) = evidence.as_ref().filter(|e| !e.passed()) {
                return Err(ApiError::new(
                    "CHECK_FAILED",
                    format!("`{}` exited with {}: {task_id} stays open", e.command, e.exit_code),
                ));
            }
            let verified = evidence.is_some();
            let v = ops::set_task(&p, &actor, if done { "task done" } else { "task undo" }, task_id, done, evidence, false)?;
            emit(cli, &v, || {
                let st = &v["stage"];
                format!(
                    "{task_id} {} · {} is {} ({}/{})",
                    match (done, verified) {
                        (true, true) => "done (verified)",
                        (true, false) => "done",
                        _ => "reopened",
                    },
                    s(st, "key"),
                    s(st, "status"),
                    st["progress"]["done"],
                    st["progress"]["total"]
                )
            });
        }
        Cmd::Task(TaskCmd::Show { task_id }) => {
            let v = ops::task_show(&open(cli)?, task_id)?;
            emit(cli, &v, || fmt_task_show(&v));
        }
        Cmd::Task(TaskCmd::Shot { task_id, path, label, theme, caption }) => {
            let v = ops::add_shot(&open(cli)?, &actor, task_id, path, label.as_deref(), theme.as_deref(), caption.as_deref())?;
            emit(cli, &v, || format!("Screenshot added to {task_id}: {}", v["shot"]["path"].as_str().unwrap_or("")));
        }
        Cmd::Task(TaskCmd::Status { task_id, step, branch, sha, evidence }) => {
            let v = ops::set_task_status(&open(cli)?, &actor, task_id, step, branch.as_deref(), sha.as_deref(), evidence)?;
            emit(cli, &v, || format!("{task_id} status: {step}"));
        }
        Cmd::Commits { stage, task, limit } => {
            let v = ops::commits(&open(cli)?, stage.as_deref(), task.as_deref(), *limit)?;
            emit(cli, &v, || {
                let rows: Vec<String> = v["commits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| format!("{} {}", s(c, "sha").chars().take(7).collect::<String>(), s(c, "subject")))
                    .collect();
                if rows.is_empty() { "No commits linked to stages.".into() } else { rows.join("\n") }
            });
        }
        Cmd::Task(TaskCmd::Claim { task_id, ttl, note, by, parent, branch, worktree, session_client, session_id, session_url, session_title }) => {
            let session = session_client.as_ref().zip(session_id.as_ref()).map(|(c, i)| SessionRef {
                client: c.clone(),
                id: i.clone(),
                url: session_url.clone(),
                title: session_title.clone(),
                state: None,
                state_at: None,
            });
            let actor = actor.clone().with_session(session)?;
            let d = pathloom_core::Delegation { by: by.clone(), parent: parent.clone(), branch: branch.clone(), worktree: worktree.clone(), conn: None };
            let v = ops::claim_task(&open(cli)?, &actor, task_id, ops::parse_ttl(ttl)?, note, &d)?;
            emit(cli, &v, || format!("Claimed {task_id} for {} until {}", actor.name, s(&v, "expires_at")));
        }
        Cmd::Task(TaskCmd::Heartbeat { task_id, note }) => {
            let v = ops::heartbeat(&open(cli)?, &actor, task_id.as_deref(), note.as_deref())?;
            emit(cli, &v, || {
                let n = v["claims"].as_array().map_or(0, Vec::len);
                if let Some(t) = v["claimed"].as_str() {
                    format!("Claimed {t} for {}", actor.name)
                } else if n == 0 {
                    "No claims to refresh.".into()
                } else {
                    format!("Refreshed {n} claim(s) of {}", actor.name)
                }
            });
        }
        Cmd::Gate(GateCmd::Run { key }) => {
            let p = open(cli)?;
            let st = p.load_stage(key)?;
            let check = st.check.clone().ok_or_else(|| ApiError::new("INVALID_SPEC", format!("{key} has no `check` command")))?;
            // An agent can set a gate's `check`: only the owner's allow-list may run it.
            if !p.checks().iter().any(|c| c.trim() == check.trim()) {
                return Err(ApiError::new(
                    "FORBIDDEN",
                    format!("gate {key} runs `{check}`, which is not on the owner's allow-list: review it, then run: pathloom checks add \"{check}\""),
                ));
            }
            let ev = run_check(&p, &actor, &check, &None)?;
            let v = ops::set_gate(&p, &actor, key, ev)?;
            emit(cli, &v, || {
                if v["passed"] == true { format!("Gate {key} passed") } else { format!("Gate {key} FAILED: `{check}`") }
            });
            if v["passed"] != true {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::Usage { tokens_in, tokens_out, cost, stage, task, model, percent_weekly, resets_at, note } => {
            let p = open(cli)?;
            let v = if tokens_in.is_some() || tokens_out.is_some() || cost.is_some() || percent_weekly.is_some() {
                let u = pathloom_core::Usage {
                    tokens_in: tokens_in.unwrap_or(0),
                    tokens_out: tokens_out.unwrap_or(0),
                    cost_usd: *cost,
                    model: model.clone(),
                    percent_weekly: *percent_weekly,
                    resets_at: resets_at.clone(),
                };
                ops::report_usage(&p, &actor, u, stage.as_deref(), task.as_deref(), note)?
            } else {
                ops::usage_summary(&p)?
            };
            emit(cli, &v, || {
                if v["recorded"] == true {
                    return "Usage recorded.".into();
                }
                let row = |name: &str, u: &Value| {
                    let cost = u["cost_usd"].as_f64().map_or(String::new(), |c| format!("  ${c:.2}"));
                    format!("{name:<16} {:>10} in {:>10} out{cost}", u["tokens_in"], u["tokens_out"])
                };
                let mut out = vec![row("total", &v["total"])];
                for (title, k) in [("by agent:", "by_agent"), ("by stage:", "by_stage")] {
                    if let Some(m) = v[k].as_object().filter(|m| !m.is_empty()) {
                        out.push(title.into());
                        out.extend(m.iter().map(|(n, u)| row(&format!("  {n}"), u)));
                    }
                }
                if let Some(m) = v["by_stage_model"].as_object().filter(|m| !m.is_empty()) {
                    out.push("by stage and model:".into());
                    for (st, models) in m {
                        out.extend(models.as_object().into_iter().flatten().map(|(n, u)| row(&format!("  {st}/{n}"), u)));
                    }
                }
                if let Some(m) = v["quota"].as_object().filter(|m| !m.is_empty()) {
                    out.push("weekly limit:".into());
                    out.extend(m.iter().map(|(n, q)| format!("  {n:<16} {}%  resets {}", q["percent_weekly"], s(q, "resets_at"))));
                }
                out.join("\n")
            });
        }
        Cmd::Import { format, file, prefix, board, dry_run, direct, propose } => {
            let p = open(cli)?;
            let v = ops::import_as(&p, &actor, format.name(), &read_spec_text(file)?, prefix.as_deref(), board.as_deref(), *dry_run, *direct, *propose)?;
            emit(cli, &v, || {
                let i = &v["import"];
                let what = if s(i, "feature").is_empty() { s(i, "format").to_string() } else { format!("Spec Kit \"{}\"", s(i, "feature")) };
                format!("{what}: {} stage(s) {}, {} task(s)
{}", list(i, "stages").len(), list(i, "stages").join(", "), i["tasks"], fmt_submit(&v))
            });
        }
        Cmd::Export(args) => {
            let (fmt, out) = match (&args.cmd, &args.format) {
                (Some(ExportCmd::Md(o)), _) => ("md", o),
                (Some(ExportCmd::Csv(o)), _) => ("csv", o),
                (Some(ExportCmd::Github(o)), _) => ("github", o),
                (Some(ExportCmd::Html(o)), _) => ("html", o),
                (None, Some(f)) => (f.as_str(), &args.out),
                (None, None) => return Err(ApiError::new("INVALID_SPEC", "say the format: `export md|csv|github|html` or `export --format md`")),
            };
            let v = ops::export_plan(&open(cli)?, fmt)?;
            let text = s(&v, "text");
            match &out.output {
                Some(path) => {
                    pathloom_core::write_file_atomic(path, text.as_bytes())
                        .map_err(|e| ApiError::new("IO_ERROR", format!("cannot write {}: {e}", path.display())))?;
                    emit(cli, &json!({"format": fmt, "path": path.to_string_lossy()}), || format!("Wrote {}", path.display()));
                }
                None => print!("{text}"),
            }
        }
        Cmd::History { limit } => {
            let v = ops::history(&open(cli)?, *limit)?;
            emit(cli, &v, || {
                let rows: Vec<String> = v["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| format!("{}  {}  {:<10} {}", s(e, "id"), s(e, "at"), s(e, "action"), list(e, "files").join(", ")))
                    .collect();
                if rows.is_empty() { "No history yet.".into() } else { rows.join("
") }
            });
        }
        Cmd::Revert { id } => {
            let p = open(cli)?;
            let v = ops::revert_change(&p, &actor, id, false)?;
            emit(cli, &v, || format!("Reverted {id} ({})", s(&v, "action")));
        }
        Cmd::Task(TaskCmd::Release { task_id, force }) => {
            let v = ops::release_task(&open(cli)?, &actor, task_id, *force)?;
            emit(cli, &v, || format!("Released {task_id}"));
        }
        Cmd::Claims => {
            let v = ops::claims(&open(cli)?)?;
            emit(cli, &v, || {
                let rows: Vec<String> = v["claims"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| {
                        let silent = if c["silent"] == true { format!("  [silent since {}]", s(c, "heartbeat_at")) } else { String::new() };
                        format!("{:<9} {:<16} until {}  {}{silent}", s(c, "task_id"), s(c, "agent"), s(c, "expires_at"), s(c, "note"))
                    })
                    .collect();
                if rows.is_empty() { "No active claims.".into() } else { rows.join("\n") }
            });
        }
        Cmd::Log { limit, stage } => {
            let v = ops::activity(&open(cli)?, *limit, stage.as_deref())?;
            emit(cli, &v, || {
                let rows: Vec<String> = v["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| format!("{}  {:<14} {:<4} {:<14} {}", s(e, "at"), s(e, "author"), s(e, "source"), s(e, "action"), s(e, "summary")))
                    .collect();
                if rows.is_empty() { "No activity yet.".into() } else { rows.join("\n") }
            });
        }
        Cmd::Link { from, to, soft, direct } => {
            let spec = ApplySpec { links: vec![pathloom_core::LinkSpec { from: from.clone(), to: to.clone(), soft: *soft }], ..Default::default() };
            let p = open(cli)?;
            let v = ops::submit(&p, &spec, &cli.author, false, *direct)?;
            let v = ops::log_submit(&p, &actor, "link", &spec, v);
            emit(cli, &v, || fmt_submit(&v));
        }
        Cmd::Unlink { from, to, direct } => {
            let spec = ApplySpec { unlinks: vec![pathloom_core::UnlinkSpec { from: from.clone(), to: to.clone() }], ..Default::default() };
            let p = open(cli)?;
            let v = ops::submit(&p, &spec, &cli.author, false, *direct)?;
            let v = ops::log_submit(&p, &actor, "unlink", &spec, v);
            emit(cli, &v, || fmt_submit(&v));
        }
        Cmd::Comment { key, text } => {
            let v = ops::add_comment(&open(cli)?, &actor, key, &cli.author, text)?;
            emit(cli, &v, || format!("Comment added to {key}"));
        }
        Cmd::Next { limit } => {
            let p = open(cli)?;
            let tasks = p.next_tasks_for(*limit, Some(&actor.name))?;
            let v = ops::next_result(&p, json!(tasks));
            emit(cli, &v, || {
                if tasks.is_empty() {
                    return "Nothing to do right now.".into();
                }
                v["tasks"].as_array().into_iter().flatten().map(fmt_task).collect::<Vec<_>>().join("\n")
            });
        }
        Cmd::Apply { file, dry_run, direct, propose } => {
            let p = open(cli)?;
            let spec = Project::parse_spec(&read_spec_text(file)?)?;
            let v = ops::submit_with(&p, &spec, &cli.author, *dry_run, *direct, *propose)?;
            let v = ops::log_submit(&p, &actor, "apply", &spec, v);
            emit(cli, &v, || fmt_submit(&v));
        }
        Cmd::Layout { board, only_new } => {
            let v = ops::layout(&open(cli)?, &actor, board, only_new)?;
            emit(cli, &v, || format!("Laid out {} cards on board {board}", v["cards"].as_array().map_or(0, Vec::len)));
        }
        Cmd::Validate { fix } => {
            let v = ops::validate(&open(cli)?, &actor, *fix)?;
            emit(cli, &v, || {
                let mut o: Vec<String> = list(&v, "fixed").into_iter().map(|f| format!("fixed: {f}")).collect();
                for i in v["issues"].as_array().into_iter().flatten() {
                    o.push(format!("{}: {} ({})", s(i, "code"), s(i, "message"), s(i, "path")));
                }
                let mut out = if o.is_empty() { "OK: no problems found".to_string() } else { o.join("\n") };
                for h in v["hints"].as_array().into_iter().flatten() {
                    out.push_str(&format!("\nhint {}: {}", s(h, "code"), s(h, "message")));
                }
                out
            });
            if v["ok"] != true {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::Schema { what } => {
            println!("{}", serde_json::to_string_pretty(&schema::schema(*what)).unwrap_or_default());
        }
        Cmd::Proposals(c) => {
            let p = open(cli)?;
            // Deciding is the owner's job: `me` unless --author says otherwise (an author never decides their own).
            let owner = if cli.author == "agent" { ops::Actor::new("me", "cli") } else { actor.clone() };
            match c {
                ProposalCmd::List { state } => {
                    let v = ops::list_proposals(&p, state.as_deref())?;
                    emit(cli, &v, || {
                        let list = v["proposals"].as_array().map_or(&[][..], Vec::as_slice);
                        if list.is_empty() {
                            return "No proposals.".into();
                        }
                        list.iter()
                            .map(|x| {
                                let st = x["decision"]["state"].as_str().unwrap_or("pending");
                                format!(
                                    "{}  {}  {}  {st}  +{} ~{} stages",
                                    s(x, "id"),
                                    s(x, "created_at"),
                                    s(x, "author"),
                                    x["preview"]["created"].as_array().map_or(0, Vec::len),
                                    x["preview"]["updated"].as_array().map_or(0, Vec::len)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                }
                ProposalCmd::Approve { id, comment } => {
                    let v = ops::decide_proposal(&p, &owner, "proposal approve", id, true, comment.as_deref())?;
                    emit(cli, &v, || {
                        if v["state"] == "conflict" {
                            format!("Conflict: a stage changed since proposal {id} was made; nothing applied")
                        } else {
                            fmt_submit(&json!({"mode": "applied", "report": v["report"]}))
                        }
                    });
                    if v["state"] == "conflict" {
                        return Ok(ExitCode::FAILURE);
                    }
                }
                ProposalCmd::Reject { id, comment } => {
                    let v = ops::decide_proposal(&p, &owner, "proposal reject", id, false, comment.as_deref())?;
                    emit(cli, &v, || format!("Rejected proposal {id}"));
                }
            }
        }
        Cmd::Approval(c) => {
            let mut p = open(cli)?;
            // The owner acts through the CLI too: `me` unless --author says otherwise.
            let owner = if cli.author == "agent" { ops::Actor::new("me", "cli") } else { actor.clone() };
            match c {
                ApprovalCmd::Request { task_id, files, note } => {
                    let v = ops::request_approval(&p, &actor, task_id, files, note.as_deref())?;
                    emit(cli, &v, || format!("{task_id} sent for approval (review)"));
                }
                ApprovalCmd::Approve { task_id, comment } => {
                    let v = ops::decide_approval(&p, &owner, task_id, true, &[], comment.as_deref())?;
                    emit(cli, &v, || format!("Approved {task_id}"));
                }
                ApprovalCmd::Reject { task_id, reasons, comment } => {
                    let v = ops::decide_approval(&p, &owner, task_id, false, reasons, comment.as_deref())?;
                    emit(cli, &v, || format!("Rejected {task_id}"));
                }
                ApprovalCmd::List { state } => {
                    let v = ops::approvals(&p, state.as_deref())?;
                    emit(cli, &v, || {
                        let rows: Vec<String> = v["approvals"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|a| {
                                let why = list(a, "reasons");
                                let why = if why.is_empty() { String::new() } else { format!(" [{}]", why.join(", ")) };
                                format!("{:<10} {:<9}{why} {} {}", s(a, "task_id"), s(a, "state"), s(a, "title"), s(a, "comment"))
                            })
                            .collect();
                        if rows.is_empty() { "No approvals.".into() } else { rows.join("\n") }
                    });
                }
                ApprovalCmd::Require { value } => {
                    let on = matches!(value, cli::OnOff::On);
                    let v = ops::set_require_approval(&mut p, &actor, on)?;
                    emit(cli, &v, || format!("require_approval {}", if on { "on" } else { "off" }));
                }
            }
        }
        Cmd::Decision(c) => {
            let p = open(cli)?;
            match c {
                DecisionCmd::Ask { task_id, question, options, recommended } => {
                    let opts = options
                        .iter()
                        .map(|o| {
                            let (label, description) = o.split_once('|').unwrap_or((o, ""));
                            pathloom_core::DecisionOption { label: label.into(), description: description.into() }
                        })
                        .collect();
                    let v = ops::ask_decision(&p, &actor, task_id, question, opts, *recommended)?;
                    emit(cli, &v, || format!("Asked a decision on {task_id}"));
                }
                DecisionCmd::Answer { task_id, text } => {
                    let owner = if cli.author == "agent" { ops::Actor::new("me", "cli") } else { actor.clone() };
                    let v = ops::answer_decision(&p, &owner, task_id, text)?;
                    emit(cli, &v, || format!("{task_id} decided: {text}"));
                }
            }
        }
        Cmd::Decisions { md } => {
            let p = open(cli)?;
            if *md && !cli.json {
                println!("{}", ops::decisions_md(&p)?);
            } else {
                let v = ops::decisions(&p, false)?;
                emit(cli, &v, || {
                    let rows: Vec<String> = v["decisions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|d| format!("{:<10} {}  -> {}", s(d, "task_id"), s(d, "question"), d["choice"].as_str().unwrap_or("(open)")))
                        .collect();
                    if rows.is_empty() { "No decisions.".into() } else { rows.join("\n") }
                });
            }
        }
        Cmd::Add { text, yes } => {
            let v = people::add(&open(cli)?, text, *yes, &cli.author)?;
            emit(cli, &v, || {
                let f = |k: &str| v[k].as_str().unwrap_or("-").to_string();
                let who = v["who"].as_str().unwrap_or("-");
                let mut t = format!("title: {}
stage: {}
due:   {}
who:   {who}", f("title"), f("stage"), f("due"));
                if let Some(u) = v["unmatched"].as_array().filter(|u| !u.is_empty()) {
                    t += &format!("
not understood: {}", u.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
                }
                if let Some(n) = v["note"].as_str() {
                    t += &format!("
note: {n}");
                }
                t + if v["applied"] == true { "
added." } else if *yes { "
not applied (see result)." } else { "
(draft only; add --yes to apply)" }
            });
        }
        Cmd::Deeplink { id } => {
            let v = ops::make_link(&open(cli)?, id.as_deref())?;
            emit(cli, &v, || s(&v, "link").to_string());
        }
        Cmd::Schedule => {
            let v = people::schedule(&open(cli)?)?;
            emit(cli, &v, || people::schedule_table(&v));
        }
        Cmd::Today { week } => {
            let v = agenda::agenda(&open(cli)?, if *week { 7 } else { 1 })?;
            emit(cli, &v, || s(&v, "markdown").to_string());
        }
        Cmd::Digest { since, md } => {
            let v = agenda::digest(&open(cli)?, since.as_deref())?;
            if *md { println!("{}", s(&v, "markdown")) } else { emit(cli, &v, || s(&v, "markdown").to_string()) }
        }
        Cmd::Telegram => telegram::run(&open(cli)?)?,
        Cmd::Inbox => {
            let v = ops::inbox(&open(cli)?)?;
            emit(cli, &v, || {
                let rows: Vec<String> = v["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|i| format!("{:<9} {:<10} {}", s(i, "kind"), s(i, "task_id"), s(i, "title")))
                    .collect();
                if rows.is_empty() { "Nothing waits for you.".into() } else { rows.join("\n") }
            });
        }
        Cmd::Info => {
            let v = ops::project_info(&open(cli)?, false)?;
            emit(cli, &v, || {
                let counts = &v["stages"];
                format!(
                    "{} ({})\nprotocol: {} · pathloom {}\ncapabilities: {}\nagent_changes: {}\nstages: {} total · {} done · {} active · {} ready · {} blocked\nagents: {}",
                    s(&v, "name"),
                    s(&v, "root"),
                    s(&v, "protocol"),
                    s(&v, "version"),
                    list(&v, "capabilities").join(", "),
                    s(&v, "agent_changes"),
                    counts["total"],
                    counts["done"],
                    counts["active"],
                    counts["ready"],
                    counts["blocked"],
                    v["agents"].as_array().map_or(0, Vec::len),
                )
            });
        }
        Cmd::Agent(AgentCmd::Set { id, name, color, avatar, kind }) => {
            let patch = ops::ProfilePatch { name: name.clone(), color: color.clone(), avatar: avatar.clone(), kind: kind.clone() };
            let v = ops::set_agent(&open(cli)?, &actor, "agent set", id, patch)?;
            emit(cli, &v, || format!("Saved profile {id}"));
        }
        Cmd::Agent(AgentCmd::List) => {
            let v = ops::list_agents(&open(cli)?)?;
            emit(cli, &v, || {
                let rows: Vec<String> = v["agents"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| format!("{:<16} {:<20} {:<8} {:<4} {}", s(a, "id"), s(a, "name"), s(a, "color"), s(a, "avatar"), s(a, "kind")))
                    .collect();
                if rows.is_empty() { "No agent profiles.".into() } else { rows.join("\n") }
            });
        }
        Cmd::Agent(AgentCmd::Remove { id }) => {
            let v = ops::remove_agent(&open(cli)?, &actor, id)?;
            emit(cli, &v, || format!("Removed profile {id}"));
        }
        Cmd::Watch { since, stages, types } => {
            let p = open(cli)?;
            let since = since.as_deref().map(ops::parse_since).transpose()?;
            let filter = EventFilter { stages: stages.clone(), types: types.iter().map(|t| t.trim().to_lowercase()).collect() };
            filter.validate().map_err(|m| ApiError::new("INVALID_SPEC", m))?;
            watch(&p, cli.json, since.as_deref(), &filter)?;
        }
        Cmd::Session(SessionCmd::Set { client, id, url, title, state, task, stage }) => {
            let state = state.as_deref().map(str::parse::<pathloom_core::SessionState>).transpose()?;
            let session = SessionRef { client: client.clone(), id: id.clone(), url: url.clone(), title: title.clone(), state, state_at: None };
            let actor = actor.clone().with_session(Some(session))?;
            let v = ops::update_session(&open(cli)?, &actor, task.as_deref(), stage.as_deref())?;
            emit(cli, &v, || format!("Session {id} on {}: {}", s(&v, "stage"), if v["changed"] == true { "state updated" } else { "no state change" }));
        }
        Cmd::Skill(SkillCmd::Install { dir, force }) => {
            let root = ops::locate_root(cli.project.as_deref())?;
            let path = ops::install_skill(&root, dir, *force)?;
            emit(cli, &json!({"path": path.to_string_lossy()}), || format!("Wrote {}", path.display()));
        }
        Cmd::Git(GitCmd::AutoCommit { value }) => {
            let on = matches!(value, cli::OnOff::On);
            let v = ops::set_auto_commit(&mut open(cli)?, on)?;
            emit(cli, &v, || format!("auto_commit {}", if on { "on" } else { "off" }));
        }
        Cmd::Checks(c) => {
            let p = open(cli)?;
            let v = match c {
                ChecksCmd::List => checks::list(&p),
                ChecksCmd::Add { command } => checks::change(&p, command, true)?,
                ChecksCmd::Remove { command } => checks::change(&p, command, false)?,
            };
            emit(cli, &v, || {
                let l = list(&v, "checks");
                let mut out = if l.is_empty() { "No checks allowed. Add one: pathloom checks add \"cargo test\"".into() } else { l.join("\n") };
                if matches!(c, ChecksCmd::Add { .. }) {
                    out.push_str("\nNote: agents can now run this command, and anything it starts (npm and cargo scripts they can edit): that is code execution on this machine.");
                }
                out
            });
        }
        Cmd::Review { task_id, findings, severity, fixed, pass, force } => {
            let sev: pathloom_core::Severity = match severity.as_deref() {
                None => pathloom_core::Severity::default(),
                Some(x) => serde_json::from_value(json!(x)).map_err(|_| ApiError::new("INVALID_SPEC", format!("unknown severity `{x}` (high|med|low)")))?,
            };
            let new: Vec<pathloom_core::NewFinding> = findings.iter().map(|t| pathloom_core::NewFinding { text: t.clone(), severity: sev }).collect();
            let v = ops::review_task(&open(cli)?, &actor, task_id, &new, fixed, pass.then_some(true), *force)?;
            emit(cli, &v, || {
                let open_n = v["open"].as_array().map_or(0, Vec::len);
                format!("Review of {task_id}: round {} {}, {open_n} open finding(s)", v["round"], if v["passed"] == true { "passed" } else { "open" })
            });
        }
        Cmd::Resume => {
            let v = ops::resume(&open(cli)?, &actor)?;
            emit(cli, &v, || {
                format!(
                    "{}\nclaims: {} · recent: {} · next: {} · waiting for you: {}",
                    s(&v["project"], "name"),
                    v["my_claims"].as_array().map_or(0, Vec::len),
                    v["my_recent"].as_array().map_or(0, Vec::len),
                    v["next"].as_array().map_or(0, Vec::len),
                    v["waiting"]["total"]
                )
            });
        }
        Cmd::Report { days, lang, md } => {
            let v = agenda::report(&open(cli)?, *days, lang.as_deref())?;
            emit(cli, &v, || s(&v, if *md { "markdown" } else { "text" }).to_string());
        }
        Cmd::Mcp { read_only, tools } => {
            // Start even without a project (e.g. a user-wide MCP config in a fresh folder): tools report
            // NOT_FOUND until `init_project` creates one in this folder.
            let root = match ops::locate_root(cli.project.as_deref()) {
                Ok(r) => r,
                Err(_) => match cli.project.as_deref() {
                    Some(p) => std::path::absolute(p),
                    None => std::env::current_dir(),
                }
                .map_err(|e| ApiError::new("IO_ERROR", e.to_string()))?,
            };
            if root.join(".pathloom/project.toml").is_file() {
                ops::open_project(&root)?;
            }
            let author = (cli.author != "agent").then(|| cli.author.clone());
            mcp::run(root, *read_only, author, tools).map_err(|e| ApiError::new("IO_ERROR", e))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Print one event (JSON line or human text) and flush; `false` when stdout is gone.
fn print_event(e: &Event, json: bool) -> bool {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let line = if json { e.to_json_line() } else { e.to_string() };
    writeln!(out, "{line}").and_then(|()| out.flush()).is_ok()
}

/// `pathloom watch`: `hello`, the log backlog since `since`, then live events until killed.
fn watch(p: &Project, json: bool, since: Option<&str>, filter: &EventFilter) -> ApiResult<()> {
    // Start first so nothing that happens while we print the backlog is lost.
    let w = EventWatcher::start(p)?;
    if !print_event(&Event::hello(), json) {
        return Ok(());
    }
    if let Some(since) = since {
        for entry in ops::entries_since(p, since)? {
            let e = Event::Activity { entry };
            if passes(&e, filter) && !print_event(&e, json) {
                return Ok(());
            }
        }
    }
    loop {
        if let Some(e) = w.recv_timeout(std::time::Duration::from_secs(1))
            && passes(&e, filter)
            && !print_event(&e, json)
        {
            return Ok(());
        }
    }
}

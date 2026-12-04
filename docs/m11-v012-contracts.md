# M11 — v0.1.2 contracts

Feedback from an orchestrator client (agents in git worktrees, long tasks, reviews) and from non-developer roles.
JSON shapes below are the API; Rust structs follow them. All new optional fields are omitted when empty/false/None
(`skip_serializing_if`), so old stage files stay byte-identical.

## 1. Clean working tree

- **Line endings.** `fsutil::write_atomic` keeps the line endings of the file it replaces; a new file takes those of a
  sibling with the same extension (CRLF after a Windows git checkout). Done in core, covers every Pathloom write.
  Only text is converted: extension `md json jsonl toml txt csv yaml yml` AND valid UTF-8. Everything else (a PNG header
  contains CRLF) is written byte for byte.
- **Auto-commit.** `project.toml`:
  ```toml
  [git]
  auto_commit = true   # default false
  ```
  `GitConfig.auto_commit: bool` (`#[serde(default, skip_serializing_if = Not::not)]`). A `[git]` table with only
  `auto_commit` must not switch on read-from-ref mode (that stays `read_ref.is_some()`).
  After every logged CLI/MCP action (`ops::log`) with non-empty `files`, Pathloom runs
  `git add -- <files>` and `git commit --quiet --only -m "Pathloom: <summary>" -- <files>` in the project root
  (`gitsrc::commit_paths(root, &[&str], msg) -> Result<Option<String>>`, returns the new sha; "nothing to commit" is
  `Ok(None)`). Other staged or modified files are never committed.
  Which files: the `files` of the log entry filtered through `Project::is_plan_rel` (only files inside the plan folder;
  the list comes from editable data), and a path that is gone and was never tracked is skipped. No auto-commit for
  the `propose` action (a proposal only writes preview files and the owner may be editing the plan). A stage rename logs
  (and so commits) every file it touched: the new stage file, the old (deleted) one, other stages whose `depends`
  changed and boards with its card (`Project::rename_stage_key_files`).
  Every git call runs with `GIT_TERMINAL_PROMPT=0`, stdin closed and `GIT_LITERAL_PATHSPECS=1` (a file name is never a
  pattern). The commit runs the repository's hooks and signing like any commit: a hook or a pinentry that needs
  input fails the commit (a `commit_warning`) instead of blocking the tool call. Failure never fails the action: the result gets
  `commit_warning`; success adds `"commit": "<sha>"`. CLI: `pathloom git auto-commit on|off`.
  The desktop app's own edits are not auto-committed (its git mode already queues owner changes).

## 2. Git worktrees

`Project::find(start)` first asks `gitsrc::linked_worktree(start) -> Option<(worktree top, main checkout)>`: `start` is in
a linked worktree when `--git-dir` differs from `--git-common-dir` (whose last component is `.git`) AND the worktree top
is listed in `git worktree list --porcelain` of the main checkout. A crafted `.git` file that points into another repo
is therefore never followed. In that case the project is searched in the main checkout at the same repo-relative
prefix (ancestors of `main/<start relative to the worktree top>`, up to the main checkout); this also wins when the
worktree has its own copy of a committed `.pathloom/` (every worktree has one then). Otherwise: the nearest ancestor
with `.pathloom/project.toml`. So `pathloom` / `pathloom mcp` started in `git worktree add ../wt-x` work on the main
checkout's plan.
The MCP server remembers its launch dir (`cwd`): `run_check` runs there. `worktree` (set in `claim_task` when the caller
gave none, and `"worktree": "<cwd>"` in `project_info`) exists only when `cwd` is a linked worktree
(`main_checkout(cwd)` is `Some`) and the canonical `cwd` is not under the project root: not in a subfolder of the
project and not with `--project` elsewhere.

## 3. `run_check` — Pathloom runs the check itself

Owner-controlled allow-list in the machine-local, git-ignored `.pathloom/local.toml`:
`checks = ["cargo test --workspace", "npm test"]` (`Project::checks()`, `add_check`, `remove_check`; `local.toml` is in
`IGNORED`, so `ensure_gitignore` also migrates old projects). It is not in the tracked `project.toml`: a commit must not be
able to grant code execution. A `checks` key still present in `project.toml` is ignored (`ProjectConfig.checks` is read
only to report it, never written): `validate` gives the hint `IGNORED_CHECKS` and `project_info.warnings` carries the text.
Agents cannot edit the list over MCP. CLI for the owner: `pathloom checks list|add "<cmd>"|remove "<cmd>"`; `add` prints
that it grants code execution (also through npm/cargo scripts an agent can edit).

MCP tool `run_check`:
```json
{"command": "cargo test --workspace", "task_id": "WIRE-04", "done": true, "timeout_minutes": 30, "fail_stage": "BUGS"}
```
- `command` must equal an allow-list entry (after trim); otherwise `FORBIDDEN` with
  `ask the owner to allow it: pathloom checks add "<cmd>"`. Read-only server: `READ_ONLY`.
- Runs through the system shell in the server's `cwd`, stdout+stderr captured to
  `.pathloom/checks/<UTC yyyymmdd-hhmmss>-<6 hex>.log` (`checks/` is in `.pathloom/.gitignore`).
  `timeout_minutes` default 30, max 180: the process is killed, `exit_code` -1, summary `timed out`. A log over 50 MiB
  kills it the same way (summary `log too large`). On Unix the shell is its own process group and the whole group is
  killed (`taskkill /T` on Windows). One `run_check` at a time per server (the next waits).
  Windows runs `cmd /D /S /C "<cmd>"` with the line passed as one raw argument, so quoted arguments survive (in every
  place that runs a check through `cmd`: core `check.rs`, used by CLI, MCP and app).
- If closing the task or creating the fix task fails after the run, the call still returns the run's result
  (`exit_code`, `log`, `tail`) with `task_error` / `created_task_error`.
- Evidence: `command, exit_code, duration_ms, log, commit` (HEAD of cwd), `branch` (current branch of cwd),
  `run_by_pathloom: true`.
- With `task_id` and exit 0 and `done` (default true): marks the task done through `ops::set_task` (policies apply:
  require_approval sends it to review). Non-zero: the task stays open.
- Non-zero and `fail_stage` given: adds a task `Fix: <command> failed (exit N)` to that stage with the note
  `Command: <cmd>\nLog: <path>\nCommit: <sha>` and returns `created_task`.
- Result: `{"exit_code", "passed", "duration_ms", "log", "tail": "<last 40 lines>", "task": {...}?, "created_task"?}`.
- Core: `check::run_check_logged(cmd, cwd, log_path, timeout) -> Result<Evidence>`; existing `run_check` stays.
- `pathloom task done ID --run "<cmd>"` also runs through `checks::run_recorded`: Pathloom writes the log
  (`.pathloom/checks/`) and reads `commit` and `branch` from git; `--commit`, `--branch` and `--log` do not exist
  (only `--summary`). The app's re-check also sets `run_by_pathloom: true`. Hand-edited stage files can still say `true`:
  this is a documented limit (signing the evidence is in `docs/ideas.md`).
- Evidence that agents send (`set_task`, `set_gate`, `apply`) always has `run_by_pathloom` forced to `false`.

## 4. Evidence: reruns and proof without a command

```json
"evidence": {"WIRE-04": {
  "command": "cargo test --workspace", "exit_code": 0, "duration_ms": 81234,
  "run_by_pathloom": true,
  "reruns": [{"test": "claims::expiry", "result": "pass", "attempts": 2}],
  "link": "https://example.com/post/42",
  "at": "...", "by": "..."}}
```
- `reruns`: up to 20; `test` 1-200 chars one line; `result` `pass|fail`; `attempts` optional ≥1. Board: "green, with rerun".
- `link`: proof that is not a command: an http(s) link (published post, Figma, PR) or a project-relative path
  (a screenshot). Same rules as task files (`check_artifact`). With `link` set, `command` may be empty and
  `exit_code` defaults to 0. Without `link`, `command` stays required (1-500) and so does `exit_code`: a missing one is
  an error, never a pass (serde reads it as a marker value, `Evidence::normalize` decides).
- `require_evidence` accepts link evidence.

## 5. Claims live while the client is connected

`Claim.alive_at: Option<String>` — last keep-alive from a live MCP connection. Each MCP server process has a random
connection id; claims made through it (`claim_task`) store `Claim.conn` (via `Delegation.conn`). `Project::keep_alive(conn)`
sets `alive_at = now` and extends `expires_at` to at least now + 30 min on the live claims with that `conn` only;
`heartbeat_at` is not touched (silence stays visible). Claims of other connections, of the CLI or the app, and the claims
of a crashed session that used the same agent name are never kept alive: they run out. `is_stale` = no heartbeat and no
keep-alive for 30 min. `ClaimView.connected: bool` = `alive_at` within the last 3 minutes (a field of the view, not drawn by
the UI: `stale` already accounts for keep-alive).
The MCP server runs a background task every 60 s while the transport is open, calling `keep_alive(conn)`. No project =
no-op. A `--read-only` server starts no task (it writes nothing).
Subagents of one Claude Code session share its MCP connection, so their claims stay held.

## 6. Review rounds

`task_info.<ID>.review`:
```json
{"round": 2, "passed": false, "by": "agent:reviewer", "at": "...",
 "findings": [{"id": 1, "round": 1, "text": "Race in claims write", "severity": "high",
               "fixed": true, "fixed_by": "claude-code", "fixed_at": "..."}]}
```
- Core `Project::review_task(task_id, new: &[NewFinding{text, severity}], fixed: &[u32], passed: Option<bool>, by)`.
  New findings open the next round (`round += 1`, first is 1) and set `passed = false`; `fixed` marks ids;
  `passed: Some(true)` closes the review (allowed with open findings; the result lists them as `open`).
  Limits: 100 findings, text 1-500 one line, severity `high|med|low`.
- Who may pass: `ops::review_task` refuses `passed: true` (`FORBIDDEN`) from the agent that holds the task's claim; another
  agent or the owner passes it. Findings, `fixed` and `add_artifact` stay direct (annotations, like comments).
- Computed: in code review = `review.is_some() && !passed`. Does not block `set_task`.
- MCP `review_task {task_id, findings?, fixed?, passed?}`; CLI `pathloom review <ID> [--finding TEXT]... [--severity S]
  [--fixed 1,2] [--pass]`. Logged as `review_task`.

## 7. Commits link to tasks by themselves

`commits::parse_prefix` also reads ids in parentheses anywhere in the subject: `Fix race (WIRE-04)`,
`(WIRE-04, 05)`, `(AUTH)`. A group that does not parse fully is ignored. `list_commits` gets a `task` filter.
`set_task` with evidence and no `commit` fills `commit` from the newest commit linked to that task (scan of 200).

## 8. Soft dependencies in `next`

The format exists: `depends: [CORE, {id: WIRE, soft: true}]`. `NextTask.soft_pending: Vec<String>` = soft
dependencies not done yet. `next` sorts by priority, then tasks without pending soft deps first, then due date.

## 9. What waits for the owner

`Project::waiting() -> Waiting {total, approvals, decisions, proposals, owner_tasks}` (approvals in review, open
decisions, pending proposals, open tasks of `me`/`owner` stages — same rules as `inbox`).
`project_info.waiting` = that object; `next` result gets `"waiting_for_owner": N` when N > 0.
Event stream: `{"type":"waiting","total":3,"approvals":1,"decisions":1,"proposals":1,"owner_tasks":0,"at":"..."}`
sent by `pathloom watch` when any count changes (after stage/proposal changes). `waiting` is in `EVENT_TYPES`.
App: **Waiting for me** lists pending proposals too (approve / reject / open diff), one page for every role.

## 10. Screenshots on tasks

`task_info.<ID>.shots`: up to 20 of
`{"path": ".pathloom/artifacts/UI-03/20261203-101500-after-dark.png", "label": "before|after", "theme": "dark|light",
"caption": "...", "at": "...", "by": "..."}`.
MCP `add_artifact {task_id, path, label?, theme?, caption?}`; CLI `pathloom task shot <ID> <PATH> [--label] [--theme]
[--caption]`. `path`: project-relative or absolute. Only images (`png jpg jpeg webp gif`) up to 10 MiB, and the first
bytes must be a PNG, JPEG, GIF or WebP header (an extension alone is not enough). The task id must be a plain id
(letters, digits, `-`) and exist. Refused: UNC / device paths (`\\host\x`, `//host/x`, `\\.\pipe\x`, on every OS) and
symbolic links. A file outside the project is opened once and copied through that handle with a `take(10 MiB + 1)` limit
(a file that grew meanwhile is refused) to `.pathloom/artifacts/<TASK_ID>/<UTC yyyymmdd-hhmmss>[-label][-theme].<ext>`
(git-ignored); the canonical destination must stay under `.pathloom/artifacts`. The 20-shot limit and the duplicate
check (same path = one shot) are repeated inside the plan-locked edit; a copied file is removed when the edit fails.
A screenshot can be the task's proof: `set_task` evidence `{"link": "<shot path>"}`.

## 11. MCP tool annotations

Every tool declares all four hints (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) as explicit
booleans and a `title`. Read tools: `true,false,true,false`. `run_check`: `openWorldHint: true` (runs a command).
Writes that only add (comments, claims, artifacts): `destructive false`. `apply`, `apply_template`, `import_tasks`,
`revert_change`, `decide_proposal`, `layout_board`, `set_task`, `set_gate`, `release_task`: `destructive true`.

## 12. Fewer tokens

- `pathloom mcp --tools core|all|<comma list>` (default `all`). `core`: `resume, next, get_stage, search, claim_task,
  heartbeat, set_task, run_check, review_task, add_artifact, add_comment, apply, request_approval, ask_decision`.
  Unknown names: error at start.
- `resume` (MCP) / `pathloom resume`: one call for a session start: `{project, my_claims, my_recent (last 10 log
  entries of the caller), next (5), waiting, stages {total, done, active, ready, blocked}}`.
- `report {days}` (MCP) / `pathloom report --days N`: progress in plain words for owners and stand-ups:
  `{"days", "done": [{task_id, title, at}], "done_count", "risks": {"overdue": [...], "blocked": [...]}, "waiting",
  "text": "This week: done 12, risks 2, waiting for you 3."}` (text in English; the app localizes). `done` has one row
  per task that is done now (done, undone, done again counts once; the latest time wins).
- Agents that have a shell can use the CLI (`pathloom --json ...`) instead of MCP: no tool schemas in context.
- Plugin: `plugin/commands/pathloom.md` (`/pathloom`): calls `resume` and summarizes where work stopped.

## 14. Persona fixes (second pass)

- **Gate checks.** `pathloom gate run` runs the gate's `check` only when it is on the allow-list (`FORBIDDEN`, message names
  `pathloom checks add "<cmd>"`). Desktop `gate_run(key, confirmed, command?)`: not allow-listed and `!confirmed` ->
  error `NOT_ALLOWED:<command>`; confirmed needs `command` equal to the stage's `check` re-read from the file, else
  `CHANGED:<current command>`; only then it is added to the allow-list and run.
  Other desktop commands: `checks_list() -> [String]`, `checks_add(command)`, `checks_remove(command)`,
  `report_text(days, lang) -> String` (Markdown from `Project::report`, `en|uk`).
- **Read-only MCP** lists only tools with `readOnlyHint = true`; others are not callable (protocol error).
- `task done --link URL [--summary]` stores `evidence {link}` without `--run` (`--summary` alone is `INVALID_SPEC`).
- `review_task passed: true` (`--pass`) is refused with `OPEN_FINDINGS` while findings are open (after the call's own `fixed`
  and new findings), unless `force: true` (`--force`). Replaces "allowed with open findings" in section 6.
- No claim hint for stages of `me` / `human:*` or author `me`. `claim_task` on a blocked stage succeeds with `warning`.
- `stage list` and the tie-break of `next` use plan order (`plan_sorted`: dependency layer, then key).
- `pathloom task show <ID> [--json]`; `report --md --lang`; `export --format X` = `export X`.
- Check history: `.pathloom/runs.jsonl` lines `{task, at, exit, ms}`, last 50 per task, git-ignored. `run_stats`
  `{runs, passed, pass_rate: "3/5", flaky}` in `task show` and `get_stage` (`flaky` = pass and fail in the last 10).
- `depends` parse errors say: use `KEY` or `{id: KEY, soft: true}`. Text `next` shows `after: API (soft)`.
- `pathloom git auto-commit on|off` commits `.pathloom/project.toml` (in a git repo; `commit` / `commit_warning`).
- New text file with no sibling: CRLF when `git config core.autocrlf` is true in a work tree (asked once per folder), else LF.
- Default language of `init`, `template apply`, `report`: `LC_ALL`/`LANG` starting with `uk`, on Windows the user locale
  (`HKCU\Control Panel\International\LocaleName`) starting with `uk`; else `en`. Report text and Markdown exist in `uk`.
- `--tools core` `tools/list` <= 18 KB (about 13 KB): short descriptions; `spec`, `evidence`, `session` parameters use compact
  schemas (full spec schema: resource `pathloom://schema/spec`).

## 13. Templates for other roles

Built-in: `content-plan`, `research`, `test-plan`, `design-sprint`, `client-project`, `software-feature` (en, uk),
next to `product-launch`, `book`, `renovation`, `course`.

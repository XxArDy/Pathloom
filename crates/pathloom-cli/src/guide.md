# Working with Pathloom (guide for agents)

Pathloom keeps a project plan in plain files. You change it through these tools; the desktop app shows
your changes live. Files are the source of truth, so every change is a normal file edit a human can review.

## Concepts
- **Stage** = one card of the roadmap: file `plan/stages/<KEY>.md`. Key: `[A-Z][A-Z0-9]{0,7}` (`M0`, `AUTH`).
  Fields: `title`, `kind` (`stage` | `milestone`), `who` (`me` | `ai` | `both` | `ai:<name>` | `human:<name>`), `priority` (`low` | `med` | `high`),
  `due`, `branch`, `depends`.
- **Task** = a checkbox in a stage. IDs are `<KEY>-<NN>` (`AUTH-02`); a subtask adds a letter (`AUTH-02a`).
  A task with subtasks is done when all of them are. Milestones have no tasks.
- **depends** = prerequisites. A hard dependency blocks until that stage is done; a soft one only draws a dashed line.
  Cycles are rejected (`CYCLE`).
- **Status is computed, never written**: `done` (all tasks done; milestone: all hard deps done), `blocked`
  (a hard dep is not done), `active` (not blocked, some task done), `ready` (not blocked, nothing done).
  A stage with no tasks is never done.
- **Board** = a canvas (`plan/boards/<name>.board.json`) with cards (one per stage), frames (phases) and drawings.

## Who and claims
- `who: ai:<name>` assigns a stage to one named agent (`ai:claude`, `ai:codex`); plain `ai` means any agent.
  Your name is your MCP client name (shown in `claimed_by` and in `activity`). Prefer stages that are `ai` or `ai:<your name>`.
- **Claim before you work**, always, even for one small task and through the CLI (`pathloom task claim <ID>`): the user
  watches the board, and a claim is the only way they see which task you are on right now. `set_task` done on a task
  you never claimed returns a `hint`. Several agents may share the plan: `claim_task {task_id}` (default 30 min,
  `ttl_minutes` up to 480; claim again to renew). `next` hides tasks claimed by others and lists yours first.
- When the work is finished, `set_task` done: that releases the claim by itself. If you stop without finishing,
  call `release_task`. A claim on a task with subtasks covers its subtasks.
- `CLAIMED` (details: `task_id`, `by`, `expires_at`) means someone else holds the task: pick another one from `next`.
  **Never steal a claim** (`release_task` with `force`) unless the user explicitly asked you to.
- Use `activity` (optionally `stage`) to see what others did lately before you touch a stage; every change of
  yours is logged there automatically.

## Make the board readable (rules)

The user reads the plan as a picture, left to right. Follow these rules whenever you create or restructure it:

- **Frames are phases in time order**, not status buckets. Name them with a number and the goal: `1 · Foundation`, `2 · MVP (Dec)`, `3 · Release`. Never make frames like "Done", "Now", "Next", "Later" or "Bugs": status is computed and shown by colour, and the app has Active/Done filters. Put bug and debt stages into the phase where they will be fixed.
- **Every stage says what it is for**: a short outcome title (up to ~40 characters, e.g. "Login with Google") and a one-sentence `description` in `apply` (why it exists, what is done when it is done).
- **3-8 tasks per stage.** More than 12: split the stage.
- **Only direct prerequisites in `depends`.** If C needs B and B needs A, C depends on B only, never also on A. Use `soft: true` for "better after, but not blocked".
- **A milestone depends on the last stages of its phase**, not on every stage of the project.
- After a bigger change run `validate` and fix every `hints` entry (`REDUNDANT_DEP`, `BIG_STAGE`, `NO_DESCRIPTION`).
- Positions: if the board has auto-layout on, the app re-arranges it after your change; otherwise call `layout_board` after restructuring many cards. Never move cards the user placed by hand.
- Finish with a 3-5 line summary for the user: the phases and what comes next.

## Proof, liveness, hand-offs
- Close tasks with proof: `set_task {task_id, done: true, evidence: {command, exit_code: 0, duration_ms?, summary?, log?}}`.
  Run the real check first. Non-zero exit codes are refused. With `require_evidence: true` (in `project_info`) closing
  a task of a normal stage without evidence fails with `EVIDENCE_REQUIRED` (also for `tasks_done` in `apply`).
- `heartbeat {task_id?, note?}` keeps your claims alive and tells the user you are still working (the note is shown
  next to your name). With a `task_id` you do not hold yet it claims that task. Any logged action
  counts as a sign of life; after 10 minutes without one the app shows your claim as silent.
- `stages[].task_notes: {TASK-ID: text}` and `stages[].task_files_add: {TASK-ID: [paths or links]}` in `apply` attach a note
  and files to one task (shown when the user opens the task).
- `stages[].artifacts_add` in `apply` lists hand-off files (project-relative paths or http(s) links) on a stage;
  `get_stage` returns them as `artifacts`.
- `kind: gate` stages have `check` (a command). Run it yourself and report with `set_gate {key, evidence}`:
  exit code 0 makes the gate done, anything else reopens it.
- Optional `report_usage {tokens_in, tokens_out, cost_usd?, stage?, note?}`: the app sums it per agent and stage.
- Approvals: when the user must look at your work (a screenshot, a design), call `request_approval {task_id, files?, note?}`;
  the task waits in review (not done). Read the outcome with `get_approvals {state?}`: `state` is `pending`, `approved` or
  `rejected` with `reasons` and `comment` (also a comment on the stage): fix it and request again. Only the user approves or
  rejects; there is no tool for that. With `require_approval` on, `set_task done` (and `tasks_done` in `apply`) does not close
  a task either: the result is `{"state": "review"}` and your evidence is kept.
- The user can write to you about a task from the app without deciding: a stage comment by `me` that starts with the task id
  (`APPR-01: rename the file`); an approval can also carry a comment (`approved APPR-01: ...`). Read the stage comments
  (`get_stage`) while a task waits in review, and follow them.
- Decisions: `ask_decision {task_id, question, options: [{label, description?}], recommended?}` asks the user; the task stays
  open until they answer. Read the answer with `list_decisions {open?}` (`choice`) or `get_stage` (`taskInfo.<ID>.decision.choice`).
- Optional `report_usage {tokens_in?, tokens_out?, cost_usd?, stage?, task_id?, model?, percent_weekly?, resets_at?, note?}`:
  the app sums it per agent, stage and model (`task_id` adds the task and its stage); `percent_weekly` (0-100) and
  `resets_at` report your weekly limit (tokens may then be 0).
- Delegated work: `claim_task {task_id, by?, parent?, branch?, worktree?}` says who really works (model), who delegated,
  and where. A claim with no heartbeat for 30 minutes is shown as stale.
- `set_task_status {task_id, status, branch?, sha?, evidence?}` (status: claimed|pushed|merged|verified|accepted; sha 7-40
  hex; evidence = up to 10 paths/links) shows the delivery pipeline on the task card and counts as a heartbeat.
- `evidence.commit` (7-40 hex sha) ties a check to the commit it ran on. `list_commits {stage?, limit?}` returns git
  commits whose subject starts with a stage or task id (`AUTH-02: ...`, `AUTH-02, 03: ...`, `AUTH: ...`).
- `import_tasks {format: "spec-kit", text}` turns a Spec Kit `tasks.md` into stages (phases), tasks and dependencies. Other formats: `md`, `csv`, `notion`, `trello`; `dry_run` / `propose` as for `apply`.
- `export_plan {format: "md"|"csv"|"github"|"html"}` returns the plan as text. `list_history` / `revert_change {id}` list and undo one logged change (CONFLICT when its files changed since; FORBIDDEN in review mode, where the owner reverts).
- `decide_proposal {id, approve, human, comment?}` only relays a decision a human made in your client: it needs the `allow_client_answers` setting, names that human, and is FORBIDDEN on a proposal you wrote yourself.

## v0.1.2 additions
- **Session start:** call `resume` once: project, your claims, your last 10 actions, next 5 tasks, what waits for the owner
  (`waiting`) and stage counts. `report {days?}` gives progress in plain words (`text`, `done`, `risks`, `waiting`) for owners.
  `project_info.waiting` and `next.waiting_for_owner` say how much waits for the owner.
- **Run checks through Pathloom:** `run_check {command, task_id?, done?, timeout_minutes?, fail_stage?}`. The command must be
  on the owner's allow-list (machine-local `.pathloom/local.toml`, set with `pathloom checks add "<cmd>"`, never editable over MCP): otherwise `FORBIDDEN`. Pathloom runs it
  (one run at a time) in the folder the server started in, stores the output in `.pathloom/checks/*.log` (stopped at 50 MiB) and the result as evidence with
  `run_by_pathloom: true` (you cannot set that flag yourself: it is forced to false on evidence you send). Exit 0 with a
  `task_id` closes the task (`done: false` keeps it open); a failure leaves it open and, with `fail_stage`, adds a
  `Fix: <command> failed (exit N)` task. Result: `exit_code, passed, duration_ms, log, tail` (last 40 lines), `task?`, `created_task?`.
- **Evidence extras:** `evidence.reruns: [{test, result: pass|fail, attempts?}]` (up to 20; the board shows "green, with rerun")
  and `evidence.link` (http(s) link or project path, e.g. a screenshot) as proof that is not a command: `command` may then
  be empty and `exit_code` defaults to 0. Without `link`, `exit_code` is required: a missing one is an error, never a pass. Without `commit`, `set_task` fills it from the newest commit that names the task.
- **Review rounds:** `review_task {task_id, findings?: [{text, severity?: high|med|low}], fixed?: [ids], passed?}`. New findings
  open the next round and set `passed` false; `passed: true` closes it (open findings are listed as `open`). The board shows
  the task in code review while it has not passed; this never blocks `set_task`. You cannot pass a review of a task you hold the
  claim on (`FORBIDDEN`): another agent or the owner does that. Findings and `fixed` stay direct, like comments.
- **Screenshots:** `add_artifact {task_id, path, label?: before|after, theme?: dark|light, caption?}` (png, jpg, jpeg, webp, gif by content,
  up to 10 MiB, up to 20 per task; no symbolic links, network or device paths). A file outside the project is copied to `.pathloom/artifacts/<TASK>/`. The stored path works as
  `evidence: {link}`.
- **Commits link by themselves:** ids in parentheses anywhere in the subject count too: `Fix race (WIRE-04)`, `(WIRE-04, 05)`,
  `(AUTH)`. `list_commits {task?}` filters by task.
- **Soft dependencies:** `next` tasks carry `soft_pending` (soft dependencies not done yet); tasks without pending soft
  dependencies come first within a priority.
- **Alive while connected:** the server marks the claims made through its own connection alive every minute while it is open (a
  read-only server does not; claims made from the CLI are not kept alive; `heartbeat_at` is untouched, so silence stays visible).
  Subagents of one session share the connection.
- **Worktrees and git:** `pathloom mcp` started in a linked `git worktree` (listed by `git worktree list` of the main checkout)
  works on the main checkout's plan, even when the worktree has its own committed `.pathloom/`; `claim_task` fills
  `worktree` with that folder and `project_info.worktree` shows it (only there, not in a subfolder or with `--project`). With
  `[git] auto_commit = true` every logged action commits only its own plan files (never proposals) and the result carries `commit`
  (or `commit_warning`); the repo's git hooks and signing run.
- **Fewer tokens:** `pathloom mcp --tools core` exposes only the work-loop tools (`resume, next, get_stage, search, claim_task,
  heartbeat, set_task, run_check, review_task, add_artifact, add_comment, apply, request_approval, ask_decision`); `--tools a,b`
  picks names. With a shell you can use the CLI instead (`pathloom --json ...`), which needs no tool schemas in context.

## Details moved out of tool descriptions
- **Claims:** claim before you start; the claim shows your name on the card. Claiming again renews; `CLAIMED` (details: task_id, by, expires_at) when someone else holds it; done releases it. Claiming a task on a blocked stage works but returns `warning`. Tasks of the owner's own stages (`me`, `human:*`) are not claimed.
- **`set_task`:** `evidence` is the check you ran or a `link`; with `require_approval` on the result is `{"state": "review"}`.
- **`run_check`:** result `{exit_code, passed, duration_ms, log, tail, task?, created_task?}`; each run is recorded per task (`task show` / `get_stage.run_stats`: `pass_rate`, `flaky`). A gate's `check` is also run only from the owner's allow-list (`pathloom gate run` refuses others).
- **`review_task`:** `passed: true` is refused with `OPEN_FINDINGS` while findings are open, unless `force: true` (only when the owner said so).
- **`apply`:** `depends` entries are `KEY` or `{id: KEY, soft: true}`. The full spec schema is the resource `pathloom://schema/spec`; `tools/list` carries a short form.
- **`--read-only`:** the server lists read tools only.
- **Language:** `init_project`, `apply_template` and `report` default to the system language (`en`/`uk`); pass `lang` to choose.
- **Relays** (`decide_proposal`, `respond_approval`, `answer_decision`): need `allow_client_answers`; `human` names the person and is never you; the first answer wins (`ALREADY_DECIDED`).

## Identity and sessions
- `register_agent {name?, color?, avatar?, kind?}` sets your own display profile (id = your caller name; `name` up to 40 chars, `color` `#rgb`/`#rrggbb`,
  `avatar` one emoji or `assets/<file>.png`). The app shows it instead of a generated color. You can only register yourself; `list_agents` shows all profiles.
- If you run inside an external client (an orchestrator, an IDE), pass `session: {client, id, url?, title?}` to `claim_task` and to any other mutating tool.
  A claim with a session also adds it to the stage's `sessions` history, and every log entry keeps it, so humans can jump back to that session.
  In `apply`, `stages[].sessions_add: [{client, id, url?, title?}]` records sessions on a stage (deduplicated by client+id, newest 20 kept).

## Session state, human answers, returned tasks (orchestrators)
- Publish what your session is doing: `update_session {session: {client, id, url?, title?, state}, task_id}` with `state` one of
  `working | waiting | blocked | error | done` (CLI: `pathloom session set --client C --id I --state S --task ID`). The card shows the state and
  a link to open your session. It is logged only when the state value changes, so call it at every change. Any other mutating call that
  carries `session` with a `state` updates it too.
- Relaying a human's answer: only when the project has `allow_client_answers = true` (otherwise `FORBIDDEN`). Then
  `respond_approval {task_id, approve, reasons?, comment?, human}` and `answer_decision {task_id, choice, human}` record the answer as
  `<you>:<human>`. `human` names the person who answered (1-64 characters) and must not be you: never answer for the user yourself.
  The first answer wins: a second one fails with `ALREADY_DECIDED` (details: `by`, `at`, `state` for approvals, `choice` for decisions); tell the human it was already decided.
- Reacting to answers without polling: `pathloom watch --json --type approval,decision,task --stage KEY`. `{"type":"task","change":"returned",...}`
  means an approval was rejected (anyone): continue in the same session with its `comment` and `reasons`, then `request_approval` again.
  `approval` events say `requested` / `decided`; `decision` events say `asked` / `answered`.
- `evidence.branch` (up to 200 characters) records the branch the check ran on, next to `commit`. CLI `pathloom task done ID --run CMD`
  runs the check itself: Pathloom writes the log and reads commit and branch from git (no `--commit/--branch/--log`).

## Recommended workflow
1. `project_info` first: `protocol` (`pathloom/1`), `version`, `capabilities` (what this server supports; a `--read-only` server has no mutating ones), boards, counts per status,
   the top 5 next tasks, `agent_changes` (review mode) and the `agents` profiles. Then `register_agent` once per session (see Identity and sessions).
2. `next` to find what to do, `claim_task` it, do the work, then `set_task` (done=true; releases the claim)
   and `add_comment` with a short note (what changed, where, what is left).
3. To plan or restructure, use `apply` with a spec (see `pathloom://schema/spec`). Try `dry_run: true` first.
   Re-applying the same spec is safe: existing tasks (same title), links, cards and frames are not duplicated.
4. Before editing a stage someone else may touch, call `get_stage` and pass its `hash` in `expected`
   (`{"AUTH": "<hash>"}`). A changed file gives `CONFLICT`: re-read and retry.
5. `layout_board` only when asked or after adding many cards; it moves cards. Use `only_new` to keep the rest still.
6. `validate` after bigger changes.
8. Capabilities `schedule` / `export_html` (read-only): `schedule` (MCP) or `pathloom schedule` gives start, finish, slack against `due` and the critical path from the stage `estimate` (days, default 1; set it with `apply` `stages[].estimate`, 0 clears). `parse_quick_add {text}` turns a sentence into a draft (title, stage, due, who) without writing; add the task with `apply`. `pathloom export html -o plan.html` writes a read-only page.
7. Capabilities `agenda` / `digest` (read-only): `agenda {days?}` (MCP) or `pathloom today [--week]` lists overdue stages, stages due in the window, blocked stages and what waits for the owner; `pathloom digest [--since 24h] [--md]` adds what was done since and which agents went silent.
9. Capability `links` (read-only): `make_link {id?}` (MCP) or `pathloom deeplink [ID]` returns `pathloom://open?project=...&stage=KEY&task=ID`; ID is a stage key or task id, omit it for the project. Put it in PRs and messages: a click opens the card in the Pathloom app.

## Spec example (`apply`)
```yaml
board: roadmap
stages:
  - id: AUTH
    title: Authentication
    who: ai
    priority: high
    depends: [M0, {id: M2, soft: true}]   # replaces the whole list when present
    tasks: [Login, Sign up]                # appended; a task with the same title is skipped
    place: {after: M0}                     # or {x: 100, y: 200}; omit for auto-layout
  - id: M0
    tasks_done: [M0-04]
links: [{from: AUTH, to: RELEASE, soft: false}]
frames: [{name: "Phase 2", members: [AUTH, M1]}]
comments: [{stage: AUTH, text: "Started with OAuth"}]
expected: {M0: "<hash from get_stage>"}
```

## Templates

For a new kind of project, start from a template instead of an empty plan: `list_templates`, then `apply_template {id, lang?}` (or `init_project {template}`). Built-in: `product-launch`, `book`, `renovation`, `course`, `content-plan`, `research`, `test-plan`, `design-sprint`, `client-project`, `software-feature`. Stages get new keys, so applying never overwrites existing stages; adapt the result with `apply` afterwards. In review mode the template becomes a proposal.

## Rules
- **Never delete or rewrite stages you did not create** and never clear their tasks. There is no delete in `apply` on purpose.
- Do not invent task IDs: add tasks by title and read the IDs back with `get_stage`.
- Keep titles short; put detail in the stage description (edit the file) or in comments.
- Comments are authored as you (`agent:<client>`); keep them factual.
- `agent_changes = review`, or `apply` with `propose: true`: returns `mode: proposed` and changes nothing until a human approves. That is normal; do not retry. Read the outcome with `list_proposals {state: "all"}`: `decision.state` is `approved`, `rejected` (see `decision.comment`) or `conflict` (a stage changed meanwhile, nothing applied: re-read with `get_stage` and propose again). `watch --json` emits `proposal ... decided`.
- Errors are `{code, message, details}`: `NOT_FOUND`, `CYCLE`, `DUPLICATE_KEY`, `CONFLICT`, `CLAIMED`, `INVALID_SPEC`, `READ_ONLY`, `OUT_OF_PROJECT`.
  A failed `apply` writes nothing.

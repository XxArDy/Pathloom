# Changelog

All notable changes to Pathloom. Versions follow [Semantic Versioning](https://semver.org/); the file and MCP formats are versioned
separately as `pathloom/1`.

## 0.1.2 (beta) - 2026-12-03

### Added
- Agents in git worktrees: `pathloom` and `pathloom mcp` started in a `git worktree` open the main checkout's plan. A claim made there records the worktree path, and `project_info` shows it.
- `run_check`: Pathloom runs the check itself and records the result as evidence (exit code, duration, log in `.pathloom/checks/`, commit, branch), marked as run by Pathloom instead of reported by the agent. Only commands the owner allowed can run: the list is machine-local (`.pathloom/local.toml`, git-ignored, managed with `pathloom checks list|add|remove`), so a commit cannot add a command. A `checks` key in `project.toml` is ignored and reported by `validate` and `project_info`. A passing check closes the task; a failing one can open a `Fix: ...` task in a stage you name.
- Reruns in evidence: tests that passed after a rerun are listed, and the board shows "green, with rerun".
- Proof without a command: a link (published post, Figma, PR) or a screenshot path is enough for non-code work, and `require_evidence` accepts it.
- Review rounds: `review_task` (and `pathloom review`) records findings with severity, which were fixed, and when the review passed. A task with open findings shows as in code review.
- Screenshots on tasks (`add_artifact`, `pathloom task shot`): up to 20 per task, marked before/after and dark/light, with a caption; a screenshot can be the task's proof.
- Commits link to tasks by themselves: `Fix race (WIRE-04)` and `(WIRE-04, 05)` count, `list_commits` can filter by task, and evidence takes the task's newest commit when you give none.
- `next` marks tasks whose soft dependencies are not done yet and lists them after tasks that are fully ready.
- Waiting for me: one counter (approvals, decisions, proposals, tasks of the owner) in `project_info` and `next`, a `waiting` event in `pathloom watch`, and one **Waiting for me** page that now also lists proposals (approve, reject, open the diff).
- `[git] auto_commit = true` in `project.toml` (`pathloom git auto-commit on|off`): after each CLI or MCP action Pathloom commits only the plan files it changed, with the message `Pathloom: <summary>` (not for proposals; a stage rename commits every file it touched). It runs the repository's git hooks and signing, never waits for a terminal prompt, and a failed commit never fails the action.
- Fewer tokens: `pathloom mcp --tools core` serves 14 tools instead of all of them (or pass a comma list); `resume` replaces three calls at session start; `report` summarizes progress in plain words (`pathloom report --days 7`).
- Plugin command `/pathloom`: shows where work stopped and what is next.
- Every MCP tool has a title and all four hints (read-only, destructive, idempotent, open-world).
- Six templates for other roles, in English and Ukrainian: content plan, research, test plan, design sprint, client project, software feature.

- `pathloom task show <ID>` (text and `--json`), `pathloom report --md --lang en|uk`, `export --format X` as an alias of `export X`, `task done --link URL` (proof without `--run`).
- Check run history: each `run_check` / `task done --run` is recorded in git-ignored `.pathloom/runs.jsonl` (last 50 per task); `task show` and `get_stage` (`run_stats`) show the pass rate and a `flaky` mark (pass and fail among the last 10).
- Desktop commands for the UI: `checks_list`, `checks_add`, `checks_remove`, `report_text`.
- Docs: [Data and network](docs/data-and-network.md).

### Changed
- `review --pass` / `review_task passed: true` is refused (`OPEN_FINDINGS`) while findings are open, unless `--force` / `force: true`.
- `pathloom mcp --read-only` lists only read tools. `--tools core` `tools/list` is about 13 KB (was 27 KB): shorter descriptions, compact `spec`, `evidence` and `session` schemas (the full spec schema is the resource `pathloom://schema/spec`).
- `stage list` and `next` use plan order (prerequisites first); claiming a task on a blocked stage works and returns a `warning`.
- No "claim it first" hint for the owner's own tasks (`who: me` / `human:*`, or author `me`).
- `init`, `template apply` and `report` default to the system language (`LC_ALL`/`LANG`, on Windows the user locale; `uk` or else `en`). Reports have Ukrainian text.
- `pathloom git auto-commit on|off` commits the changed `project.toml` itself. Text `next` shows soft dependencies ("after: API (soft)"). A bad `depends` entry says the accepted forms.
- A new file with no sibling to copy line endings from gets CRLF when git has `core.autocrlf=true`.
- A new file takes the line endings of a sibling file with the same extension, so a Windows checkout with CRLF stays free of whole-file diffs.
- A claim stays alive while its agent's MCP connection is open (a keep-alive every minute, subagents of one Claude Code session share it). Claims are not shown as stale while connected; a silent agent is still visible by its missing heartbeat. Only claims made through that connection are kept alive (not those of a crashed session, and not on a read-only server).

### Security
- A gate's `check` set by an agent no longer runs by itself: `pathloom gate run` refuses a command that is not on the allow-list (and names `pathloom checks add`); the app asks to confirm the exact command, and runs it only if it is still the stage's `check`.
- The command allow-list is owner-only: agents cannot edit it over MCP, and any other command gets `FORBIDDEN`.
- Evidence sent by agents can never claim to be run by Pathloom, and `pathloom task done --run` takes commit, branch and log from Pathloom itself instead of from flags. A missing `exit_code` is an error, not a pass.
- An agent cannot pass the review of a task it holds the claim on.
- The worktree plan is used only when the folder is a worktree listed by the main checkout (a crafted `.git` file is not followed).
- The desktop app opens only documents and images with one click from a task link; any other file type is revealed in the file manager.
- `run_check` kills everything the command started (process group on Unix), stops a log at 50 MiB and runs one check at a time per server.
- Screenshots: only png, jpg, gif or webp (checked by content) up to 10 MiB; no symbolic links, network shares or device paths; the task id is validated before it is used in a path; a file from outside the project is copied into `.pathloom/artifacts/` (git-ignored).

### Fixed
- Rewriting a stage or board file no longer turns CRLF into LF (or the reverse): Pathloom keeps the line endings of the file it replaces. Only text files are converted: images and other binary files are written byte for byte.
- A worktree with its own committed `.pathloom/` now uses the main checkout's plan.
- `report` counts a task once, and only while it is done.
- Check commands with quoted arguments run correctly on Windows.
- `run_check` keeps its result when closing the task fails; screenshot limits are checked under the plan lock.

## 0.1.1 (beta) - 2026-11-20

### Added
- Proposals with a diff: approve or reject each one; a proposal made on an older version of a stage is flagged as a conflict. `apply` with `propose: true` sends a single change for review.
- Approvals and decisions: agents request approval of a task (with files) or ask you to choose between options; rejections carry reasons and a comment and return the task to the agent. **Waiting for me** inbox (`pathloom inbox`). `pathloom approval require on` (`require_approval`) sends agent-closed tasks to review.
- Telegram bridge `pathloom telegram` for approvals and the daily digest (token from `PATHLOOM_TELEGRAM_TOKEN`, chat id in `project.toml`).
- Delivery status per task (`pathloom task status`, `set_task_status`), evidence with commit and branch, `pathloom commits`.
- Usage per task and model, weekly-limit meter (`pathloom usage`, `report_usage`).
- Read the board from a git ref; owner actions are committed or queued.
- Today / Week view and `pathloom today`; reminders and `pathloom digest` (off by default).
- Plan templates: built-in (product launch, book, renovation, course) and your own; `pathloom init --template`, `pathloom template list|apply|save`.
- Quick add in plain words (`pathloom add`, `Ctrl+N`).
- Timeline with critical path; stage `estimate` (days); `pathloom schedule`.
- Export to Markdown, CSV, GitHub issues and read-only HTML (`pathloom export`); import from Markdown, CSV, Trello, Notion and Spec Kit (`pathloom import`).
- Change history with revert of one change (`pathloom history`, `pathloom revert`).
- For orchestrators: session state (`pathloom session set`, `update_session`), shared approval queue for clients (`respond_approval`, `answer_decision`, only with `allow_client_answers = true`), `approval`, `decision` and `task` events, `pathloom watch --json --stage --type`, `pathloom://open?...` deep links (`pathloom deeplink`, `make_link`).

- Message to the agent in **Waiting for me**: approvals and decisions unfold in place; write what is wrong and send it without deciding (a stage comment `<ID>: text`), or attach it to Approve / Reject. A mic button dictates the text (falls back to a Win+H / Fn Fn hint where the WebView has no speech recognizer).

### Changed
- A second answer to an already decided approval or decision now fails with `ALREADY_DECIDED` (details: who, when, and the state or choice) instead of overwriting the first answer. The first answer wins, in the app, CLI, MCP and Telegram.

### Security
- History revert refuses entries whose paths point outside `plan/` (a tampered history file could overwrite any file).
- Agents cannot approve their own proposals, mark a task `accepted`, overwrite an answered decision, or revert changes in review mode. `decide_proposal` over MCP only relays a named human's answer when client answers are allowed.
- Telegram and client relays can only answer a pending approval request.
- `pathloom://` links: UNC and `\\?\` project paths are refused, and opening a project you never opened asks first.
- More dangerous link schemes and executable file types are blocked; exported HTML carries a strict Content-Security-Policy.
- Git: branch names can no longer be read as options, and untracked files no longer block the owner queue.
- Read-only MCP capabilities list only tools that a read-only server serves.

### Fixed
- File locks use OS locks: a crashed process no longer leaves a lock that blocks for minutes.
- The desktop app logs its own edits (tasks, stages, links, files, images, boards), so reverting an agent's change keeps the owner's earlier edits, and approvals made in the app count in the digest.
- Importing a Trello board with a non-ASCII due date no longer crashes.
- Telegram: long cards are shortened, a card Telegram refuses no longer blocks the others, and image previews go out only after their card.
- A repeated session state no longer rewrites the stage file.
- `.pathloom/.gitignore` of older projects gets the newer machine-state files.
- The desktop app can import Spec Kit `tasks.md`; app, CLI and MCP share one import/export path.
- `pathloom decisions --md` is in English.

## 0.1.0 (beta) - 2026-11-05

First public release.

### Board and roadmap
- Infinite canvas with shapes, arrows that stick to shapes, pencil, text, sticky notes, images, frames, groups, alignment, snapping, minimap; clean and hand-drawn styles.
- Stage cards with task checklists and subtasks, hard and soft dependencies, milestones, gate stages, computed statuses (ready, in progress, blocked, done).
- Cards size to their content: wider (up to 400 px) for long task titles, taller for more tasks; auto-arrange uses the real sizes, and a card that grows pushes its neighbours aside.
- Phases (frames) with progress, Focus mode (`E`), List and Overview views.
- Auto-arrange: phases as column blocks, fewer crossing arrows, cards you move by hand stay pinned. Hovering a card highlights its chain; implied arrows are hidden and arrows between phases grouped.

### Agents
- `pathloom` CLI and `pathloom mcp` server: read the plan, apply batch changes, tick tasks, comment, validate.
- The board shows what an agent is doing: a claimed task gets a half-filled circle in the agent's colour, the card says "working", and a single claimed task shows the agent's name and heartbeat note ("Claude · running tests") in the room the title leaves; several claimed tasks show only colour dots, so titles stay readable.
- Agents are nudged to claim: `next` asks them to, closing a task that was never claimed returns a hint, and `heartbeat <ID>` claims the task.
- Several agents at once: task claims with heartbeat, named assignees, agent profiles, activity log, links to client sessions, `pathloom watch --json` event stream.
- Proof of done: tasks closed with the check that ran (`--run`), optional rule that agents must attach it.
- Review mode: agent changes become proposals you accept or reject. Live reload with highlights and one-click undo.
- Spec Kit `tasks.md` import, artifacts on stages, usage reporting.
- Claude Code plugin and an Agent Skills file for other agents.

### App
- Open a task to see its full title, note, attached files and history; the side panel resizes by dragging its edge.
- Theme and language pickers with live preview, like VS Code (project menu or Ctrl+K).
- Rename a stage key from the panel; task ids, links and cards follow.
- Windows, macOS and Linux builds (Tauri 2). Only Windows is tested so far.
- Graphite, Light and Warm paper themes, custom themes, English and Ukrainian, rebindable shortcuts.
- Windows installers put the Pathloom folder on PATH (removed on uninstall), so AI clients start the MCP server as plain `pathloom mcp`.
- Installer in English and Ukrainian; updates keep running agent sessions alive; uninstall can keep or delete app data (your project files are never touched).

### Known limitations
- Installers are not code-signed: Windows SmartScreen and macOS Gatekeeper show a warning.
- macOS and Linux builds have not been tried on real machines yet.
- No automatic updates yet: download the new installer from Releases.

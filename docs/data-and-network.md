# Data and network

What Pathloom stores, where, and what leaves your machine.

## Where things live

| What | Where | In git? |
|---|---|---|
| Stages, tasks, comments, boards | `plan/` (folder name set at `init`) | yes: your files, the source of truth |
| Project settings | `.pathloom/project.toml` | yes |
| Allow-list of check commands (`checks`) | `.pathloom/local.toml` | no, machine-local |
| Activity log, history, claims, proposals | `.pathloom/log/`, `history/`, `claims.json`, `proposals/` | no |
| Check output | `.pathloom/checks/*.log` | no |
| Check run history (time, exit code, duration per task, last 50) | `.pathloom/runs.jsonl` | no |
| Screenshots attached to tasks | `.pathloom/artifacts/<TASK>/` | no |
| Your own templates | `~/.pathloom/templates` (or `PATHLOOM_TEMPLATES_DIR`) | no |

Files are written atomically. Text that Pathloom does not manage is not rewritten. A new text file takes the line
endings of a sibling file, or CRLF when git has `core.autocrlf=true`, else LF.

## Network

Pathloom sends nothing over the network by itself: no telemetry, no update checks, no accounts.
Traffic exists only in these cases:

- **git**, when you turn on git mode or `auto_commit`: Pathloom runs your `git` (fetch, commit). Your hooks and
  signing apply. It never pushes.
- **Your agents**: `pathloom mcp` talks to the client that started it (stdio, no port). What an agent does with the
  plan is up to that agent and its provider.
- **Telegram**, only if you configure `[telegram]` and run `pathloom telegram`: approval requests go to your chat.
- **Links** you open from the app go to your browser.

## Commands that run on your machine

Gate checks and `run_check` run through the system shell: `cmd /D /S /C "<command>"` on Windows, `sh -c` elsewhere,
in the project folder. Only commands on your allow-list (`pathloom checks add "<cmd>"`, or the confirm dialog in the
app) run. An agent can write a gate's `check` text but cannot add it to the list. Anything you allow can also start
scripts an agent edits (npm, cargo): allow commands you trust.

# Ettin

Coordinates coding agents across local projects on one Windows PC. Named after the two-headed giant: one body, several heads that work on their own.

A **controller** (you, Claude, Codex or a script) submits handoffs. A **worker** (a fresh agent process) runs each task. Neither role is tied to a vendor. The scheduler sits between them and decides what may run, holds the locks, checks the evidence and writes the report.

## Status

The scheduler, the command line and the dashboard work, proven with simulated agents. With the real agents, Claude Code has fixed a one-line bug and Codex has reviewed the fix. **Edits by Codex, reviews that send work back and usage limits are only proven with simulated agents.**

## Try it

```
powershell -ExecutionPolicy RemoteSigned -File scripts/demo.ps1
```

This opens the dashboard with two simulated runs that wait for approval. Everything stays in `target/demo`. Press "Stop after current work" before you close the window, or the demo scheduler keeps running.

## Dashboard

`ettin-ui.exe` shows the runs, what each task is waiting for, its attempts, checks and output, and the morning report. It can start the scheduler, approve, pause, resume, retry and stop. Closing it changes nothing for the scheduler.

**Only the dashboard can approve a run.** The scheduler checks which program sends the approval and refuses all others, so an agent can't approve its own work by calling the command line or the pipe. Approval covers exactly the plan that was on the screen. A program under your Windows account could still click in the window or edit the database, so this prevents accidents, not attacks.

## Commands

```
ettin start                    # start the scheduler in the background
ettin status
ettin submit handoff.toml      # add a handoff, which then waits for approval
ettin list
ettin show <run>               # tasks, and what each one is waiting for
ettin report <run>             # the morning report
ettin attempt <run>/<task>/<n>
ettin pause <run>              # current attempts finish, nothing new starts
ettin resume <run>
ettin retry <run> <task>
ettin resume-provider <name>   # after a sign-in problem or too many usage limits
ettin drain                    # finish current attempts, then end the scheduler
```

`--json` prints one line of JSON. `--home <folder>` or `ETTIN_HOME` replaces the default folder `%LOCALAPPDATA%\Ettin`. Reading works without a running scheduler.

| Exit code | Meaning |
|---|---|
| 0 | Done |
| 1 | Unexpected error |
| 2 | Wrong command line |
| 3 | The handoff was refused |
| 4 | Not found |
| 5 | Doesn't fit the current state |
| 6 | The scheduler isn't running |
| 7 | Only the dashboard may do this |

## Files

`config.toml` in the home folder lists the providers. The adapters are `claude`, `codex` and `fake`.

```toml
[providers.claude]
adapter = "claude"
program = 'C:\Users\You\.local\bin\claude.exe'
model = "opus"               # optional, like effort

[providers.codex]
adapter = "codex"
program = 'C:\Tools\codex.exe' # the executable itself, not the codex.cmd that npm creates

[limits]
attempt_minutes = 210
stall_minutes = 30           # no output and no processor use for this long ends an attempt

[machine]
heavy_programs = ["UnrealEditor.exe", "UnrealEditor-Cmd.exe"] # heavy and quiet tasks wait while one runs
```

`projects/<id>.toml` lists what handoffs may use. A handoff can only name these things, never define them.

```toml
ignore = ["Binaries", "Intermediate", "Saved"]

[workspaces]
code = 'C:\Projects\Example'

[checks.build]
program = 'C:\Tools\build.exe'
args = ["--release"]
workspace = "code"
```

A handoff:

```toml
id = "example-001"
project = "example"
title = "Fix the loader"
window_hours = 10            # optional, counted from the approval

[[task]]
id = "fix"
provider = "claude"
brief = "What to do."
write = ["code"]             # or read = [...]
machine = "heavy"            # light, heavy or quiet
criteria = ["loads-old-files"]
checks = ["build"]

[[task]]
id = "review"
provider = "codex"
brief = "Review the fix."
depends_on = ["fix"]
reviews = "fix"              # blocking technical findings reopen the task once
read = ["code"]
```

Submitting the same handoff twice finds the same run. A changed plan needs a new ID.

## How it works

| Module | Purpose |
|---|---|
| `engine` | The rules. Pure functions of the state and the time |
| `scheduler` | Saves each decision, then acts on it |
| `store` | SQLite, written only by the scheduler |
| `claim`, `host` | One small process owns each attempt and ends everything it started |
| `evidence` | Compares claims with checks that ran on the final files |
| `adapter` | What differs between providers |
| `tools` | The tool server that lets an agent ask for the checks of its task |
| `handoff`, `config` | What people and controllers write |
| `ipc`, `report`, `main` | Clients |
| `dashboard` | The window. It reads the database and sends requests like any other client |

- **No duplicate writer.** The reservation is saved before a host starts. The host must create a claim file before it starts the agent, and the scheduler must create the same file before it gives up on a host. Only one can succeed.
- **Locks can't go stale.** There is no lock table. An attempt that isn't finished holds its workspaces, its provider and its share of the machine.
- **Your programs come first.** While a program from `heavy_programs` is open, heavy and quiet tasks wait and say which one it is.
- **Evidence belongs to one attempt.** Each check records a fingerprint of the files it saw. If they changed afterwards, the check no longer counts. The fingerprint uses sizes and write times, not content.

## What agents can do

| | Claude Code | Codex |
|---|---|---|
| Reading | Its workspaces | Whatever its sandbox allows, which can be the whole disk |
| Editing | Only `write` workspaces, by permission rules | Only `write` workspaces and the temporary folder, by its Windows sandbox |
| Shell | None | Inside the sandbox, without network |
| Checks | Through `run_check` | Through `run_check` |

- **Checks run outside the agent.** Agents call the tool `run_check`, which passes the request to Ettin and only knows the commands of the approved plan. Agents can't write evidence themselves, and a workspace that contains Ettin's own folder is refused.
- **Only subscriptions pay.** Before each session Ettin asks the agent program about its account, without using a model. It refuses API keys and signed-out accounts, and removes variables that could switch the account.
- **Claude Code** reports paid usage while it works. Ettin ends the session at the first such report, so one request may already have been charged if extra usage is on.
- **Codex** never reports it and spends existing credits on its own after the plan limit. So Ettin refuses to start Codex while the account has any credits.
- **Output is cleaned** of credentials and email addresses before it is saved. The logs of checks are saved as they are.

## Tests

```
cargo test
cargo test morning_report -- --nocapture    # read a simulated report
```

Set `ETTIN_SCREENSHOTS` to an existing folder to keep pictures from the dashboard tests.

## Known gaps

- Checks run without a sandbox, and a build or a test runs code that the agent just wrote. Only a check that runs no project code avoids that.
- Codex needs a Windows version with its `mxc` sandbox. The other kinds need an administrator or protect less.
- Ending an attempt ends every process it started, except one that asks Windows to leave the job, like Unreal's shared Zen server. An agent with a shell could start such a process too. It stays inside the agent's sandbox.
- Ettin looks for `heavy_programs` only before it starts a heavy or quiet task. If you open an editor while one runs, both compete for the machine.
- Ettin doesn't see the locks of the PowerShell coordinator. Don't run both coordinators at once.

# Ettin

Coordinates coding agents across local projects on one Windows PC. Named after the two-headed giant: one body, several heads that work on their own.

A **controller** (you, Claude, Codex or a script) submits handoffs. A **worker** (a fresh agent process) runs each task. Neither role is tied to a vendor. The scheduler sits between them and decides what may run, holds the locks, checks the evidence and writes the report.

## Status

Milestones 1 and 2: the scheduler, the command line and the dashboard, proven with simulated agents. There is **no adapter for a real agent** yet, so Ettin can't spend anything.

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
| 7 | A check ran and failed |
| 8 | Only the dashboard may do this |

## Files

`config.toml` in the home folder lists the providers. The only adapter so far is `fake`.

```toml
[providers.claude]
adapter = "fake"
program = 'C:\Projects\ettin\target\debug\ettin-fake-agent.exe'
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
| `handoff`, `config` | What people and controllers write |
| `ipc`, `report`, `main` | Clients |
| `dashboard` | The window. It reads the database and sends requests like any other client |

- **No duplicate writer.** The reservation is saved before a host starts. The host must create a claim file before it starts the agent, and the scheduler must create the same file before it gives up on a host. Only one can succeed.
- **Locks can't go stale.** There is no lock table. An attempt that isn't finished holds its workspaces, its provider and its share of the machine.
- **Evidence belongs to one attempt.** Each check records a fingerprint of the files it saw. If they changed afterwards, the check no longer counts. The fingerprint uses sizes and write times, not content.

## Tests

```
cargo test
cargo test morning_report -- --nocapture    # read a simulated report
```

Set `ETTIN_SCREENSHOTS` to an existing folder to keep pictures from the dashboard tests.

## Before real agents

- Agents can still write into their own attempt folder, so the live adapters have to deny that.
- The raw output of agents is kept as it is. It has to be redacted and shortened.
- Ending an attempt ends every process it started. Unreal's shared Zen server needs an exception.
- Ettin doesn't see the locks of the PowerShell coordinator or an Unreal editor you opened. Don't run both coordinators at once.
- Only the time limit ends a worker that hangs. Stall detection is missing.

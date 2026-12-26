# ettin

Coordinates coding agents across local projects on one Windows PC. Named after the two-headed giant: one body, several heads that work on their own.

A **controller** (you, Claude, Codex or a script) submits handoffs. A **worker** (a fresh agent process) runs each task. Neither role is tied to a vendor. The scheduler sits between them and decides what may run, holds the locks, checks the evidence and writes the report.

## Status

The scheduler, the command line and the dashboard work, proven with simulated agents. With the real agents, Claude Code and Codex have both fixed small bugs on throwaway projects and reviewed each other's work. **Usage limits, long nights and big projects are only proven with simulated agents or not at all.**

## Install

1. Download `ettin-<version>-setup.exe` from the [latest release](https://github.com/iVcente/ettin/releases/latest) and run it. It needs no administrator. Windows may warn about an unknown publisher, because the installer isn't signed.
2. Choose your agents on the page that opens. ettin finds Claude Code and Codex by itself.
3. Press "+ Add a project" and choose a folder. "How ettin works" explains the rest and offers a small handoff to try. To let agents prove their work, add checks to the project file, see [Files](#files).

**Updates install themselves.** The dashboard looks for a new release when it opens and when you press "Check for updates". It waits until no agent is running, checks the installer against the checksum that GitHub publishes, replaces the programs, and opens the new dashboard. If the new version doesn't start, the old programs and the old database come back. Only programs in `app` update themselves, never those you compiled.

**Uninstalling removes everything**: the programs, the settings, the projects set up in ettin, the history, the start with Windows and the skills for agents. Your real project folders stay as they are.

## Try it

```
powershell -ExecutionPolicy RemoteSigned -File scripts/demo.ps1
```

This opens the dashboard with two simulated handoffs that wait for your OK. Everything stays in `target/demo`. Press "Turn ettin off" in the settings before you close the window, or the demo scheduler keeps running.

## Let an agent use it

Tell Claude Code or Codex to "use ettin". ettin adds a short skill to both, which says what ettin is and where to find the manual. The manual is the command `ettin guide`. It explains how to write, check and submit handoffs, and lists the projects, checks and providers of this computer. Any other agent that can run commands can read it too.

A night without you looks like this:

1. Tick "Start new handoffs without asking" in the settings of the project, and "Start with Windows" in those of ettin, once.
2. An agent writes a folder of handoffs. `after` in a handoff names the runs that have to succeed first. Runs without it may work at the same time.
3. `ettin check <folder>` finds mistakes, `ettin submit <folder>` adds all of them or none.
4. If a run fails, those that build on it wait, and the others go on.

## Dashboard

`ettin-ui.exe` shows one project at a time. The programs call a handoff that was added a run.

- **A yellow page needs you**: an agent asks something, couldn't finish, ran out of credit, or a handoff wants to start. You can answer, retry, let the other agent finish, or accept the work as it is.
- **A violet page doesn't.** It shows the timeline of the project, with attempts, checks, what the agent did and a report for each handoff.
- **"Add a handoff"** asks for a name, a description, who does it and with which model. Then you drag it to its place on the timeline. The description can be pasted or come from a file. A complete handoff in TOML works too.
- **The timeline** has a lane for each agent, with finished handoffs left of "Now". Drag a handoff to change the order or the agent. Drag it to a row below and it runs at the same time, even with the same agent and in the same folder. There it starts together with the handoff above it, also between Claude and Codex. ettin doesn't keep such handoffs apart, so plan them for different files. Checks in the same folder still run one after the other. It shows the order, not how long something takes.
- **"Add a time"** puts a line on the timeline. What you drag behind it waits until then.
- **A click on a handoff** opens it below the timeline, with a tab for everything about it and one to change it as long as it hasn't started.
- **The pause button** there puts it on hold in one of two ways: skip this one, so its row goes on without it, or stop the row here, so nothing behind it starts until you continue it. The timeline shows the first as an outline and the second with a wall behind it.
- **The model and the effort** have to be chosen when you add a handoff. Agents are told to name both in the handoffs that they send. If one is missing there, you can still choose it when you let the handoff start, and otherwise the default of Claude Code or Codex counts. A handoff that is moved to the other agent uses the default of that one, until you choose again.

**Projects start and stop on their own.** The round button next to the name of a project stops or starts it. Stopping lets current work finish and starts nothing new there, while other projects go on. Opening the window turns ettin itself on. Closing it changes nothing, so agents keep working. With "Keep in tray when closed", the icon next to the clock has both "Quit (keep agents working)" and "Quit (stop all agents)". Work that was stopped like that goes on when ettin runs again. "Turn ettin off" in the settings ends everything once the current work is done.

**Settings:**

| Setting | At first |
|---|---|
| Start with Windows | Off |
| Keep in tray when closed | Off |
| Keep the computer awake while there is work | On |
| Tell agents about ettin | On |

**A right-click on the name of a project** has "Project settings" with these:

- **"Start new handoffs without asking"** is off at first, so every handoff waits for you. It can also be ticked while the project is added. A handoff that you add in the window starts without another question.
- **A group** puts projects together in the side bar. A click on its name hides or shows them.
- **"Remove"** stops the agents of the project and makes ettin forget it, its handoffs and their history. The real folder stays, and what ettin saved about the project moves to `removed`.

**Only the dashboard can approve a run, switch on the automatic start, or start, stop, group and remove projects.** The scheduler checks which program asks for it and refuses all others, so an agent can't approve its own work by calling the command line or the pipe. Approval covers exactly the plan that was on the screen. A program under your Windows account could still click in the window or edit the database, so this prevents accidents, not attacks.

## Commands

```
ettin start                    # start the scheduler in the background
ettin status
ettin guide                    # the manual for agents, with the projects of this computer
ettin check <files or folders> # find mistakes without submitting anything
ettin submit <files or folders> # add handoffs, all or none
ettin list
ettin show <run>               # tasks, and what each one is waiting for
ettin report <run>             # the morning report
ettin attempt <run>/<task>/<n>
ettin pause <run>              # current attempts finish, nothing new starts, its row goes on
ettin pause <run> --row        # the same, and what is behind it in its row waits too
ettin resume <run>
ettin retry <run> <task>       # --answer "..." tells the agent what you decided
ettin cancel <run>             # stop its agents and end it for good
ettin resume-provider <name>   # after a sign-in problem or too many usage limits
ettin drain                    # finish current attempts, then end the scheduler
```

`--json` prints one line of JSON. `--home <folder>` or `ETTIN_HOME` replaces the default folder `%LOCALAPPDATA%\ettin`. Reading works without a running scheduler.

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

Everything is in the home folder:

```
%LOCALAPPDATA%\ettin\
  app\                    the programs, replaced by updates
  config.toml             providers and limits
  preferences.toml        the choices from the settings page
  ettin.db, scheduler.log the history and the log of the scheduler
  projects\<project>\
    project.toml          what handoffs may use
    runs\<run>\           the handoff, its documents, the report and every attempt
  removed\<project>\      the same for projects that you removed
```

You choose the name of each project folder. It doesn't come from the location, so two projects that are both called `Game` need two names here, such as `game` and `game-remake`. Run IDs are unique across all projects.

It is outside of your projects on purpose. An agent that edits a project could otherwise change its own checks.

`config.toml` lists the providers. The adapters are `claude`, `codex` and `fake`.

```toml
[providers.claude]
adapter = "claude"

[providers.codex]
adapter = "codex"
program = 'C:\Tools\codex.exe' # only if ettin doesn't find it, and never the codex.cmd that npm creates

[limits]
attempt_minutes = 210
stall_minutes = 30           # no output and no processor use for this long ends an attempt

[machine]
heavy_programs = ["UnrealEditor.exe", "UnrealEditor-Cmd.exe"] # heavy and quiet tasks wait while one runs
```

`projects/<id>/project.toml` lists what handoffs may use. A handoff can only name these things, never define them.

```toml
ignore = ["Binaries", "Intermediate", "Saved"]

[workspaces]
code = 'C:\Projects\Example'

[documents]                  # optional, files or folders that agents may get copies of
planning = 'C:\Users\You\Documents\Example'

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
window_hours = 10            # optional, counted from the start of the first task
after = ["example-000"]      # optional, runs that have to succeed first
start_at = "2026-12-24T23:00" # optional, local time before which nothing starts
parallel = true              # optional, starts without waiting for others that use the same agent or folder
snapshot = ["code"]          # optional, saves the uncommitted state right before the run, to compare with
documents = ["planning/loader.md"] # optional, copied into the run and readable by every task

[[task]]
id = "fix"
provider = "claude"
brief = "What to do."
write = ["code"]             # or read = [...]
machine = "heavy"            # light, heavy or quiet
criteria = ["loads-old-files"]
model = "opus"               # without it, the default of Claude Code or Codex counts
effort = "high"              # the same
checks = ["build"]

[[task]]
id = "review"
provider = "codex"
brief = "Review the fix and correct what is wrong."
model = "MODEL"              # a name that Codex knows
effort = "high"
depends_on = ["fix"]
write = ["code"]
```

Documents are copied when the handoff is submitted, so later edits don't change an approved plan. Submitting the same handoff twice finds the same run. A changed plan needs a new ID.

**The model of a task** comes from the handoff if it names one. Otherwise you can choose it when you approve the run. If nobody chooses one, ettin names none and the agent program uses its own settings, shown as "Claude Code's default" or "Codex's default". The same goes for the effort. In a handoff with one task you can change both until it starts. A `model` or an `effort` that an older version saved in `config.toml` is ignored. ettin can't check whether a model exists, so a wrong name fails when the task starts.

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
| `setup` | Finds agents and writes the first settings and new projects |
| `guide` | The manual for agents |
| `snapshot` | Saves the state of a workspace before a run, with Git |
| `desktop` | The start with Windows and the skills for agents |
| `update` | Downloads, checks and installs new versions |
| `ipc`, `report`, `main` | Clients |
| `dashboard` | The window. It reads the database and sends requests like any other client |

- **No duplicate writer.** The reservation is saved before a host starts. The host must create a claim file before it starts the agent, and the scheduler must create the same file before it gives up on a host. Only one can succeed.
- **Locks can't go stale.** There is no lock table. An attempt that isn't finished holds its workspaces, its provider and its share of the machine.
- **Your programs come first.** While a program from `heavy_programs` is open, heavy and quiet tasks wait and say which one it is.
- **Evidence belongs to one attempt.** Each check records a fingerprint of the files it saw. If the agent changed them afterwards, the check no longer counts. Files that checks write themselves are left out. The fingerprint uses sizes and write times, not content.

## What agents can do

| | Claude Code | Codex |
|---|---|---|
| Reading | Its workspaces | Whatever its sandbox allows, which can be the whole disk |
| Editing | Only `write` workspaces, by permission rules | Only `write` workspaces and the temporary folder, by its Windows sandbox |
| Shell | None | Inside the sandbox, without network |
| Checks | Through `run_check` | Through `run_check` |

- **Checks run outside the agent.** Agents call the tool `run_check`, which passes the request to ettin and only knows the commands of the approved plan. Agents can't write evidence themselves, and a workspace that contains ettin's own folder is refused.
- **Only subscriptions pay.** Before each session ettin asks the agent program about its account, without using a model. It refuses API keys and signed-out accounts, and removes variables that could switch the account.
- **Claude Code** reports paid usage while it works. ettin ends the session at the first such report, so one request may already have been charged if extra usage is on.
- **Codex** never reports it and spends existing credits on its own after the plan limit. So ettin refuses to start Codex while the account has any credits.
- **Output is cleaned** of credentials and email addresses before it is saved. The logs of checks are saved as they are.

## Tests

```
cargo test
cargo test morning_report -- --nocapture    # read a simulated report
```

Set `ETTIN_SCREENSHOTS` to an existing folder to keep pictures from the dashboard tests.

## Release

1. Raise the version in `Cargo.toml` and commit it.
2. Run `scripts/package.ps1`. It needs [Inno Setup](https://jrsoftware.org/isinfo.php) and builds `dist\ettin-<version>-setup.exe`.
3. Create a GitHub release with the tag `v<version>` and attach the installer under exactly that name. Updates use it too.

## Known gaps

- Releases aren't signed. The checksum shows that a download is complete, but someone who controls the GitHub account could publish any program.
- Checks run without a sandbox, and a build or a test runs code that the agent just wrote. Only a check that runs no project code avoids that.
- Codex needs a Windows version with its `mxc` sandbox. The other kinds need an administrator or protect less.
- Ending an attempt ends every process it started, except one that asks Windows to leave the job, like Unreal's shared Zen server. An agent with a shell could start such a process too. It stays inside the agent's sandbox.
- ettin looks for `heavy_programs` only before it starts a heavy or quiet task. If you open an editor while one runs, both compete for the machine.
- A program in a terminal of Codex may not be allowed to start the scheduler, because it has to outlive the terminal. "Start with Windows" avoids that.
- A run that needs no approval is only as safe as its project file. Switch it on only for folders and checks that you trust agents with.
- ettin doesn't see the locks of the PowerShell coordinator. Don't run both coordinators at once.

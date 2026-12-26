# How to use ettin

ettin runs coding work on this computer without anyone watching. You write **handoffs**, ettin starts Claude Code and Codex to do them, checks the results and writes a report. This manual is for you, the agent that prepares the work.

## Words

- **Project**: a folder that the user registered in ettin, with the checks that prove work in it.
- **Handoff**: a TOML file that you write. It names a project and one or more tasks.
- **Run**: a handoff that was submitted.
- **Task**: one step of a run, done by one agent in a fresh session. It knows nothing but its brief, the documents and the results of earlier tasks.
- **Queue**: the runs that work or wait.

## Steps

1. Read "This computer" at the end. If the project is missing, ask the user to press "+ Add a project" in the ettin window. Nothing else can add one.
2. Write one file per handoff and keep a batch in one folder. Put them anywhere outside of the folders that the agents edit.
3. `ettin check <files or folders>` finds mistakes and changes nothing. Fix everything it reports.
4. `ettin submit <files or folders> --by <your name>` adds them all, or none if one is refused.
5. Tell the user which runs you added, in which order, and which ones wait for approval.
6. `ettin list` and `ettin show <run>` tell how it goes, `ettin report <run>` gives the result.

`ettin start` starts the scheduler, and does no harm if it already runs. If your terminal refuses to start programs that outlive it, ask the user to open ettin, or to switch on "Start with Windows" in its settings. If a command can't reach ettin because of your sandbox, ask for permission to run it outside. Never work around it.

Add `--json` to any command except `guide` for output that is easy to parse. Exit codes: 0 done, 3 refused, 4 not found, 5 doesn't fit the current state, 6 the scheduler isn't running, 7 only the user may do this.

## A handoff

```toml
id = "loader-fix"            # letters, digits, - and _, never used before
project = "PROJECT"
title = "Fix the loader"
after = ["file-format"]      # optional, runs that have to succeed first
start_at = "2026-12-24T23:00" # optional, local time before which nothing starts
parallel = true              # optional, only if the user wants it, see "Order"
window_hours = 10            # optional, no new work starts later than this after the run began
documents = ["planning/loader.md"] # optional, every task can read a copy
snapshot = ["code"]          # optional, saves the state before the run, to compare with

[[task]]
id = "fix"
provider = "claude"          # who does it
model = "opus"               # always name the model and the effort, see below
effort = "high"              # low, medium, high, xhigh or max
write = ["code"]             # workspaces it may edit, read = [...] for those it may only read
machine = "heavy"            # light, heavy or quiet
checks = ["build"]           # have to pass on the final files
criteria = ["loads-old-files"] # the agent has to show that each one is met
brief = '''
What to do, what to leave alone, and which documents to read first.
'''

[[task]]
id = "review"
provider = "codex"
model = "MODEL"              # a name that Codex knows
effort = "high"
depends_on = ["fix"]
write = ["code"]
brief = '''
Review the fix and correct what is wrong. Compare with before/code.diff in the workspace "documents".
'''
```

- **Brief**: nobody can answer questions while an agent works. Write down every decision, the scope, and what is out of scope.
- **Model and effort**: write both into every task. Take what the user asked for, and otherwise pick what fits the work and tell the user what you picked. If you leave one out, ettin doesn't ask: the task runs with the default that is set in Claude Code or Codex on this computer. ettin can't check names, so a wrong one fails when the task starts.
- **What agents can do**: Claude Code reads, searches, edits and creates files. It has no shell, so it can't delete, rename or run anything except the checks of its task. Give such work to Codex, which has a shell without network.
- **Checks** may write files. What a check changes doesn't count as work, but anything the agent edits after a check makes that check run again.
- **Reviews** are ordinary tasks or runs. Say in the brief what to look at, and whether the agent fixes what it finds or only reports it. Give it `write` or `read` to match. Nothing goes back to the first agent by itself.
- **Machine**: `heavy` for builds, editors and tests, one at a time. `quiet` for measurements that need the computer alone. `light` for everything else.
- **Documents** are copied when you submit. Later edits change nothing, so submit when they are final. Name them as `name` or `name/path/to/file`, with the names listed below. The agents find them in the workspace `documents` under the same path.
- **Snapshot** needs a Git repository. Right before the run begins ettin saves `before/<workspace>.diff` with the uncommitted changes, `before/<workspace>-status.txt`, and new text files in `before/<workspace>-new`. Use it whenever a later task checks the work.
- A changed handoff needs a new `id`. Submitting the same one again finds the existing run.

## Order: what may run at the same time

- Runs without `after` may work at the same time and in any order. ettin only keeps two agents from using the same workspace while one of them edits it, runs one session per provider, and one heavy task at a time.
- `parallel = true` lets a run start without waiting for others that use the same provider or workspace. **Only set it when the user asks for parallel work.** ettin doesn't keep such runs apart, so give each one its own files and name them in the brief, together with those that belong to the others. Their checks in the same folder take turns, but see the unfinished work of the others. `quiet` tasks still get the machine for themselves.
- **If a run builds on another, or edits the same workspace, chain them with `after`.** The second can then also check the work of the first, if its brief says so.
- Without `parallel`, only runs with separate workspaces and providers work side by side, such as code for one agent and art for another.
- `after` can name runs of the same batch or older ones. If a run fails, those that wait for it stay in the queue until it is fixed. Unrelated runs go on.
- A task gets the summary of the runs in `after`, but only sees their files if it has the workspace.

## Approval

Each project has a checkbox "Start new handoffs without asking" in its settings in the ettin window. Either the user approves every run in the window, or new runs start by themselves. You can't approve, and there is no command for it. **Never** click in the ettin window, change its files or its database, or look for a way around this. Say that the runs are waiting, and stop.

## When something goes wrong

- The user stopped the project: its runs wait until the user starts it again in the window. You can't.
- Usage limits: ettin waits and goes on by itself. Do nothing.
- `ettin show <run>` says what each task waits for. `ettin report <run>` lists findings and decisions.
- A task that is partial or blocked needs a decision. Solve the cause, then `ettin retry <run> <task> --answer "<the decision>"`. The agent gets the answer. Ask the user first, because it uses their subscription again.
- If the work is fine although ettin didn't accept it, the user can press "Accept as it is" in the window. You can't.
- `ettin cancel <run>` stops its agents and ends it for good. Only do that when the user asks for it.
- `ettin pause <run>` and `ettin resume <run>` hold a run back while the others in its row go on. With `ettin pause <run> --row`, those behind it wait too. Work that already started always finishes.
- If the plan itself was wrong, submit a new handoff with a new `id`.

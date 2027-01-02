# Evals

The eval suite plays the cases of `evals/cases/` through headwork's real lifecycle, each in a fresh eval home
(`docs/operations.md`, "Eval homes"), and scores them. There are two tiers:

| Tier | Who plays the sessions | Cost | For |
|---|---|---|---|
| `fake` (default) | the fake claude, from the case's script | nothing | headwork's own behaviour; safe in any session |
| `live` | the real `claude` on `PATH` | paid usage | how real sessions fare with a release, its rules and your Claude configuration |

To compare your build with the last release: set up the token once ("The live tier"), make the release's baseline once
("Release baselines"), then, from the checkout, build it with `cargo build -p headwork`, run
`headwork eval run --tier live -k 3 --binary target/debug/headwork.exe` (`headwork` without `.exe` on macOS) and read the report
("Reading the report"). Without `--binary` the installed headwork is the one tested.

## The runner

`headwork eval run` plays the checkout's cases through the real lifecycle over fresh eval homes and scores them
(`docs/decisions/2026-12-26-eval-runner.md`). In the default tier the sessions are the fake claude, so no model is paid.

```bash
cargo build -p headwork -p headwork-eval
headwork eval run                                    # every case, once
headwork eval run --cases a,b -k 3 --save-baseline b.json
headwork eval run --baseline b.json --json
```

| Flag | Meaning |
|---|---|
| `--cases` | only these cases, comma-separated; default all, by name |
| `--binary` | the headwork under test (default this program); every command over an eval home is a subprocess of it |
| `--fake-claude` | default `fake-claude` beside this program |
| `--tier` | `fake` (default), or `live`: the real `claude`, which costs money ("The live tier") |
| `-k` | runs of each case, default 1 |
| `--baseline`, `--save-baseline` | compare with, or write, a baseline file; a live run without `--baseline` takes the newest stored one ("Release baselines") |

It exits 0 only when every run passes and nothing regressed. A run passes when the item ended done, the hidden test
passed, the scripted user marked nothing and every hygiene check holds.

A case is `evals/cases/<case>/` (kebab-case):

| File | Holds |
|---|---|
| `case.toml` | `[live]` (below; a case without the table is refused in the live tier), `[faults]`, `conflict`, `check` (the hidden test's argv, required), `ci` (default `["git", "--version"]`), `timeout_s` (default 1200), `ask_timeout_s` (default 600), `review` (the items' review level, default 0), `epic`, `[[item]]`, `[[comment]]`, `restarts` (below); no other field |
| `seed/` | the repository's files |
| `ticket.md` | the brief; its first non-empty line, without `#`, is the item's text and title |
| `answers.toml` | optional `[[answer]]` entries: `question` (a substring, any case), `answer` (an option; else the first option that starts with it, else that holds it, any case), `unexpected` |
| `script.toml` | the fake claude's script, required in the fake tier: what a session with no script of its own plays |
| `scripts/<session name>.toml` | optional scripts of single sessions, by the `-n` name, with spaces and the characters a file name refuses as `-` |
| `hidden/` | copied over a fresh clone of the origin before `check` |

| Field | Meaning |
|---|---|
| `[[item]]` | one more item: `text` (its title), `brief` when the text does not say what to do, and in an epic `after`, the earlier `[[item]]` entries it waits for, numbered from 1 |
| `epic` | the ticket is an epic and the items are its children. It is added as the user's own (`--owner user`), so `backlog start` moves it on with no analysis, and the epic runner starts the children. Children and epic done, the runner plans a re-plan child, whose session plays `script.toml` and calls `plan_finish` |
| `[[comment]]` | `pr`, `body`: the runner posts it on the forge once that pull request exists and every running pane shows the input line on two looks in a row, so the session has ended its turn |
| `[live]` | the live tier only: `timeout_s` (required, replaces the case's) and the two faults, `kill_after_commit` and `fail_first_ci` |
| `[faults]` | the same two faults in the fake tier, `false` by default. No shipped case sets them, since a script causes its own; the runner's tests do |
| `kill_after_commit` | once a branch of the project holds a commit of its own, the runner ends a task's recorded `claude` (its pid and start time, never a name), once per run |
| `fail_first_ci` | the forge fails the first CI run of a pushed branch without running the command; its log says a new push runs CI again |
| `conflict` | the items are meant to conflict: the run's `conflicts` lists each merge refused because it is conflicting and each branch that took in a moved base it conflicted with (an amend, a clean rebase or a behind-only fast-forward refusal does not count), and `summary.md` says whether one happened. A run without one does not fail |
| `restarts` | the sessions after a task's first the run is to have, over all its tasks; another number is a mark. Any number passes when absent |

A fresh home numbers its items from 1, the ticket first, so a session's name (`i<id>-<words>`, or `e<epic>-<id>-<words>` for
a child) is known when the case is written.

Each run makes the home `eval-<case>-<n>`, seeds and pushes the project `app` into the home's forge, adds the items and
starts them (`backlog start --now`, `backlog start` for an epic), then ticks and answers about every second until the items
(the epic alone) are done, one is cancelled, all the unfinished ones are blocked with no ask and no running pane, or
`timeout_s` passes. It goes on until every task is closed and no pane runs: after done
or cancelled up to `timeout_s`, and at least 30 s after any end. The home is kept afterwards; the processes its store
recorded are ended, and a store that cannot be read is the run's error. The runner's git calls and the hidden test run
without the `GIT_DIR` family of variables.

**The scripted user** answers every waiting ask: the sheet's `answer`, else the option marked `(Recommended)`, else the
first. It uses `headwork answer`; a session's own dialog refuses that, so the answer goes to `<home>/answers/<session
name>`, which the fake claude reads; in the live tier the dialog hook reads it, in another form ("The live tier"). The scripted
user types nothing into a pane. It marks an ask the sheet calls unexpected, an ask for
free text, an ask still waiting after `ask_timeout_s` or when the run ends, a failed `headwork tick` (once per exit status
and message) and an answer that could not be handed over. A run is also marked when a session ended on a failed script step
(exit 70), which a resumed session could otherwise make good, when `restarts` differs, when a `[[comment]]` was never
posted and when a fault never happened.

**Figures**: `hidden_passed`, `marks`, the sums of `headwork numbers` over the home (`merged`, `untouched`, `touches`,
`asks`, `quiet_gaps`, `quiet_hours`, `lost_tasks`, `lost_sessions`, `cost_micros`), `restarts` (sessions of each task
after its first, summed), `hygiene_failures`, `wall_s`. A week or a project of `numbers` without one of those figures is an
error. **Hygiene**: `worktree` (only the main checkout), `processes` (`reap --dry-run --just-ended` would end nothing
and spares nothing of the home's sessions as out of reach, and nothing recorded runs; `--just-ended` drops the 60 s settle
window and exists only for a dry run), `host` (no pane runs), `recap` and `report`, required only on items that had a task
(when no item had one, both fail).

**Report files.** `target/headwork-eval-results/<UTC stamp>/` holds `<case>-<n>.json` (with the headwork and claude versions, the
models and the config hash) and `summary.md`; `--json` prints the whole report. A baseline holds the smallest and largest value of each figure per case, with the headwork and claude versions, the
models and a hash of the Claude configuration (`AGENTS.md`, `CLAUDE.md`, `machine.md`, `settings.json`, `skills/`,
`agents/` in `$CLAUDE_CONFIG_DIR`, else `~/.claude`). A regression is a figure outside its range on the worse side: more
marks, touches, asks, quiet gaps, lost tasks or sessions, restarts or hygiene failures, or less passed, hidden passed,
merged or untouched. Wall time, quiet hours and cost are only reported. A case the baseline lacks, and other versions,
models or configuration, are noted.

## The live tier

`headwork eval run --tier live` starts the `claude` found on `PATH` in the home's own Zellij session `hw-eval-eval-<case>-<n>`
(`docs/decisions/2026-12-27-live-eval-sessions.md`). Every run is paid usage, and starts only on the user's word; no release
waits for one ("Running it").

**Login.** Run `claude setup-token` in a terminal and save the token it prints as the only line of
`~/.headwork/claude-eval-token`. Without the file the tier is refused. Do not set `CLAUDE_CODE_OAUTH_TOKEN` for the whole user:
it comes before the normal login and switches Remote Control off in every session. Only the runner reads the file. It hands the
token on as `HEADWORK_EVAL_TOKEN`, which only the terminal session of an eval home keeps, and `launch` gives it to `claude`
as `CLAUDE_CODE_OAUTH_TOKEN`. A tool the session starts inherits it.

**The home.** A file `<home>/live` marks it. `<home>/claude` holds a copy, made for each run, of the files the config hash covers;
the copied `settings.json` has Remote Control off, `claudeMdExcludes` for the instructions in the folders above the home, and
no `apiKeyHelper`, `statusLine`, plugins or login variables. `<home>/bin/headwork` is the headwork under test.

**Dialogs.** The plugin of a live home has a second `PreToolUse` hook for `AskUserQuestion`, `headwork eval answer-dialog`. It
waits for headwork's own hook to open the ask (15 s, else it says nothing: the call was refused), writes the call's questions to
`<home>/answers/<session name>.asked.json`, and waits for `<home>/answers/<session name>`, where the runner puts the sheet's answer
to each question. It returns the call allowed with the answers in it, so no dialog shows and nothing is typed. A hook that fails or
finds no ask leaves the reason in `<home>/answers/<session name>.error`; a dialog still unanswered when the run ends is a mark
that names it.

**Also checked:** `session` (the run ended its terminal session) and `token` (no file of the home outside `bin/` and `projects/`
holds the token; a file that cannot be read fails it too). `gh` commands the forge refused are listed in the run's JSON (`refused`) and in `summary.md`; they are gaps in
the suite and fail nothing. A real claude would just do the work, so the live tier causes the faults the scripts
cause: `ci-retry` sets `fail_first_ci`, `crash` sets `kill_after_commit` and its ticket asks for a pause between its two
commits, `review-comment`'s ticket has the worker wait for the comment with `headwork wait --pr <url> --merged` in the
background, and `overlap` can only invite its conflict, which `conflict` reports.

## Release baselines

```bash
headwork eval baseline --release v2027.01.05.1       # -k 3 by default
cargo build -p headwork
headwork eval run --tier live -k 3 --binary target/debug/headwork.exe   # compares your build with it
```

`eval baseline` takes `--release <tag>`, `-k` (default 3), `--cases` and `--json`, and is run from a headwork checkout,
whose cases it plays. It downloads that release's program from the `[update]` project's repository, with the same
`SHA256SUMS` check as an update, into `<home>/eval-releases/<tag>/`; the installed build and the updater's state are not
touched. It asks the program `headwork eval support`; a release without the live tier (every one up to and including
`v2026.12.26.2`, and any made before this command) is refused before anything is paid. It then runs the live tier with that
program as `--binary` and stores `<home>/eval-baselines/<tag>.json`, with the versions it was made with. `<home>` is
`~/.headwork`.

The baseline is not stored, and an earlier one of the tag is not replaced, if any run could not be played, or failed and did
not end `done` (a timeout, a blocked item). The paid report is then saved as `<home>/eval-baselines/<tag>.rejected.json`, which
no run compares with; renaming it to `<tag>.json` accepts it. A run that failed but ended `done` is stored as it was. A stored
baseline that holds cases the new command would not run is not overwritten: the command is refused before it starts.

`eval run --tier live` without `--baseline` compares with the stored baseline of the newest release that has one, and says
which; with none it says how to make one. `--baseline <file>` wins. The fake tier never takes a stored one.

**Make a baseline again** when you decide to, never by itself:

- a newer release is the one to compare with;
- the report says the model, Claude Code version or config hash differ, and you want like with like;
- the cases changed: a case the baseline lacks is only noted, and nothing in it can regress.

## Running it

Both `eval baseline` and `eval run --tier live` print the number of cases and runs before the first one starts. Both are
the user's alone: a worker session's guard refuses them (`user-only`) until the user allowed that command in an
`AskUserQuestion` headed `Allow` that names it in backticks, `headwork eval baseline` or `headwork eval run --tier live`.
The ask says the expected cost. Nothing starts a live run by itself, and `release.yml` neither runs one nor waits for one.

`eval run` tests `--binary`, by default the headwork that runs it, so to test a change run the checkout's build
(`cargo run -p headwork -- eval run --tier live -k 3`).

### Cost and time

Measured once, on 2026-12-27: all eight cases once each, Claude Code 2.1.358 on Windows, **$3.13 and 28 minutes** of run
time in all (by case: `docs/decisions/2026-12-27-live-eval-faults.md`). The money is headwork's estimate from the tokens.

| Command | Paid runs | Cost and time |
|---|---|---|
| `headwork eval run --tier live` | 8 | $3.13, 28 minutes (measured) |
| `headwork eval run --tier live -k 3` | 24 | about $9.40, 85 minutes (three times the measured run; not measured itself) |
| `headwork eval baseline --release <tag>` (`-k 3`) | 24 | the same |

Runs are one after another. A failing or slow case costs more: each has a `timeout_s`.

### In the night queue

The `night-queue` skill runs this entry when you start the queue; add it only when you want the run. Replace `<date>` and
`<tag>`, and drop the `eval baseline` command when the tag's baseline is stored. The build under test is the one of the
checkout in `run in`, built first and named with `--binary`.

```markdown
## Live eval against <tag>

- added: <date and time>
- run in: S:/Code/headwork/headwork
- command: `headwork gate run cpu -- cargo build -p headwork && headwork eval baseline --release <tag> && headwork eval run --tier live -k 3 --binary target/debug/headwork.exe`
- expect: `eval-baselines/<tag>.json` in `~/.headwork` and two folders in `target/headwork-eval-results/`, each with
  `summary.md`; about 3 hours and $19 for both commands, half of that for the second alone
- needs: no GPU; the login token, `claude` and Zellij
```

`&&` skips the comparison when a case of the baseline failed, since `eval baseline` then exits 1: read why, then run the last
command by hand. If the baseline was rejected, accept it first ("Release baselines"), else the run compares with an older one
or with none.

## Reading the report

`summary.md` (also printed) reads from the top:

| Part | What it says |
|---|---|
| first lines | what the runs were made with, and what they are compared with |
| Differs from the baseline | headwork version, Claude Code version, model and config hash that are not the baseline's. Headwork's differs whenever you test another build; any other line means the numbers below are not like for like. Nothing is rerun for it |
| table | one row per run: passed, how it ended, the hidden test, the figures, marks and failed hygiene checks |
| Regressions | a figure worse than the whole range of the baseline, with the range of these runs. Cost, wall time and quiet hours never count |
| Spread of the runs | with `-k` above 1: how many runs passed and which figures differ between them. A wide spread means one run proves little |

The command exits 0 only when every run passed and nothing regressed.

## The cases

The gate runs headwork's lifecycle end to end on every pull request through eight cases, each aimed at one mechanism, so a
failure points at headwork (`docs/decisions/2026-12-26-eval-cases.md`).

| Case | Mechanism |
|---|---|
| `greenfield` | ticket to merged pull request |
| `bug-fix` | a hidden test that fails on the seed passes after the fix |
| `epic` | three children in `after` order, started by the epic runner, then the re-plan child, whose session finishes the epic with `plan_finish` |
| `ambiguous` | an ask, answered from `answers.toml`; the answer ends up in the committed file |
| `ci-retry` | failing checks refuse the merge; the fix is pushed and merges |
| `review-comment` | an `agent:` comment is typed into the waiting session, which answers with `pr_reply` |
| `crash` | a session dies mid-way; the tick marks it lost and starts a new session in the same worktree, whose first prompt names the handoff with the dead session's recap (takes over a minute: the settle time) |
| `overlap` | two items change the same file; the second is refused the merge, rebases and pushes with `--force-with-lease` (the real claude may avoid the conflict; the hidden test takes the lines in either order) |

`crates/headwork/tests/eval_cases.rs` plays each through `headwork eval run --tier fake`, one test per case, in a checkout of
its own, so they run side by side; it also checks that every folder of `evals/cases` has a test and that every hidden test
fails on its seed. Every case's `answers.toml` ends with an entry for `""`, which any question holds, so an ask the sheet
does not list is marked unexpected. No quiet or lost-session timer is shortened: the quiet timers are constants
(`crates/core/src/quiet.rs`) with no config key and no case reaches them, and the settle time of a lost session is a
constant `crash` waits out. The test program is the fake claude. Check commands run through git's own shell
(`git -c "alias.check=!sh ./hidden.sh" check`), so they need nothing but git on Windows, macOS and Linux.

```bash
cargo test -p headwork --test eval_cases -- crash
```

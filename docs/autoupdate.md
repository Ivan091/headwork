# Autoupdate: plan, and the update reminder that replaced its triggers

**Since 2026-12-21 nothing installs a release by itself** (`docs/decisions/2026-12-21-update-reminder.md`). The two triggers
below, the close of a task of the project and the tick's poll, no longer start `headwork update`. What runs now:

- **The reminder.** With `[update] enabled = true` the tick, every `poll_min` minutes (`poll_due` in `core/src/update.rs`),
  asks GitHub only for the newest release (`ops::update::remind`; it downloads and installs nothing) and compares it with
  the installed build. When it is newer, the standing finding `update-available` (key `update-available:<tag>`, its detail
  the installed and the available version) is raised. It is told once per release through the notifier ("headwork <tag> is
  available (installed <tag>): ask the desk to update, or type `! headwork update`") and stands in the digest's "Needs you"
  at once. It is cleared when the installed build catches up, and replaced when a still newer release appears. A dev build
  has no release version, so it gets no reminder.
- **The update, on ask.** `headwork release` ends with one unless told `--no-update`, a worker's allowed release included
  ("Releasing: `headwork release`"). Otherwise `headwork update` by hand, or the `update` tool of the desk and the console (not workers): the
  user asks the desk or the console for it in their own words, and the tool starts the same detached `headwork update`,
  logged `update-triggered` with `by: desk` or `by: console`. A rollback (`--to <tag>`) is the user's alone and is not
  exposed. The CLI `headwork update` from a desk or console Bash line is refused by `desk-admin` / `console-admin`, whose
  message names the tool.
- **Kept.** The smoke run, the hot-reload safety, `--wait`, `update-failed` and its notification, for an update the user
  started by hand or through the tool.

`[update] enabled` now turns the reminder on or off (default `false`); a by-hand or by-tool update runs either way.
Read the rest of this file as the original plan: its "What starts it" table and the close trigger are history.

Status: built (steps 1 to 6, 2026-11-22); on since <date> once enabled: nothing installs by itself until the user sets
`[update] enabled = true` in the live config, and the tick trigger also waits for the tick to be scheduled.

Since 2026-12-03 a release is made by hand (`docs/decisions/2026-12-03-release-by-hand.md`): a merge to master publishes
nothing. Since 2026-12-22 it is made with `headwork release` or the `release` tool, on the user's word
(`docs/decisions/2026-12-22-release-on-the-users-word.md`; next section). Read "every merge" below as the plan as first
written.

## Releasing: `headwork release`

`headwork release [--no-update] [--dry-run] [--json]` (`ops/release.rs`; the decision is `decide` in
`core/src/release.rs`, GitHub is `adapters/src/workflows.rs`) releases the newest commit of `master` of the `[update]`
project's repository. The workflow (`release.yml`) and the branch are constants; no flag chooses what is released.

1. It reads the newest `master` commit, the newest release, the `gate.yml` runs of the commit and the `release.yml` runs.
2. It refuses when a release is queued or running, and when the newest release was built from that commit.
3. The gate, Linux only, is green when a run that no pull request started ended in `success`. A queued or
   running one is waited for, 60 minutes in all; a commit without any such run gets 10 minutes for one to appear. A red
   gate is refused with its URL. When every failed job got no runner (the test of `scripts/run-class.jq`, the
   summary job left out when it had one), the refusal says so and names `gh run rerun <id> --failed`; it re-runs nothing itself.
4. When `master` moves meanwhile, the checks start again on the new commit within the same 60 minutes.
5. It lists the migration notes the release will carry; they do not block, nor do open asks.
6. It dispatches the workflow, finds the run, and follows it to its end, for 4 hours at most. The run does the full Windows
   and macOS tests first when no green `full.yml` run of the commit exists ("Release guard" below): about 20 minutes more
   than the build, plus the wait for a Mac. With every job and every wait for a runner at its limit the run takes 225 minutes. A run that
   got no Mac ends as failed for want of a runner; GitHub re-runs it twice, and the command no longer follows it then.
7. When the release is out it runs the ordinary `headwork update`, unless `--no-update`.

`--dry-run` prints the decision and changes nothing. One release runs at a time on a machine (`<home>/release.lock`, held
until the update is done). A sandbox or eval home is refused.

| Event | When |
|---|---|
| `release-asked` | the `release` tool started the command: `by`, the arguments |
| `release-triggered` | the workflow was dispatched: `by`, the commit, the run |
| `release-published` | the release is out: its tag |
| `release-failed` | the run ended without a release: its URL and the failed job |
| `release-unwatched` | dispatched, but its run never showed up, GitHub could not be read, or the run outlasted 4 hours |
| `release-refused` | nothing was dispatched: the reason, among them `timed-out`, `no-runner`, `unreadable` and `error` (the command itself failed) |

Each result is sent to the user as a host notification. One that needs a look also raises the standing finding
`release-failed`, which the next published release, or a call that finds nothing new, clears. After the dispatch a store
that cannot be written ends nothing: it is told, and the release is followed on. An update that leaves the machine on its
old build is told too.

**The `release` tool** (`ops/mcp_release.rs`; `update`, default true) starts the command detached:

- The desk and the console: only while the newest prompt of the session is one the user typed.
- A worker: only on a task of the `[update]` project that is no part, review or exploration, after an `Allow` ask of its
  own that names `headwork release`. One answer covers one release; a release refused before its dispatch does not use it up.

Raw `gh workflow run release.yml` and the writing `gh release` verbs on headwork's repository, in a managed session, are refused by the guard rule `release-raw`
(`docs/headwork-guard-rules.md`). The user's own `! headwork release` and `gh` are not touched.

Goal: every merge to master becomes a release on GitHub, and each machine (Windows here, the Mac through Zellij) installs
it by itself, with no Rust toolchain, no login and no hand steps, while a broken build never replaces a working one.

The user chose (2026-11-22): the repository goes public, and every merge publishes a release. On a private repository
that cadence would cost about 11,000 to 13,000 Actions minutes a month at the current pace (about 7 merges a day,
Windows minutes counted twice and macOS ten times) against 2,000 included; on a public repository standard runners
are free and release files download over plain HTTPS without a login.

## How updating works today

1. A headwork worker (or lead) merges its pull request with `ship`, which fast-forwards the main checkout
   `S:/Code/headwork/headwork` (`git pull --ff-only`, granted to workers).
2. The same worker runs `cargo build --release -p headwork` in the main checkout and `target/release/headwork.exe
   install` (granted by the project's `install = true`).
3. Hot reload (`docs/hot-reload.md`) does the rest: hooks, the CLI and finishers use the new build from their next
   call, MCP relays swap their inner server before the next request, launchers hand their exit to the installed build.

What goes wrong with that:

- It depends on the worker remembering it. A pull request merged by hand, by the user, or by a worker that
  ended first is never installed; the installed build silently falls behind master. The Mac has to build its own.
- Two workers merging close together race on the build and the install.
- The only check of a new build is that `--version` prints `headwork ` (`verify_installed` in `main.rs`). A build that
  fails on config parse, store open or a migration passes it, and since a hook that fails lets the call through, such a build quietly switches
  the guard off in every session.
- The first open by the new build migrates the live store with no backup; the user makes those by hand
  (`~/.headwork/state.db.pre-0013`).
- There was no CI: the local gate in the worker's worktree was the only check, and nothing checked master after two
  merges met. Since step 4 `gate.yml` gates every pull request (on Windows and macOS until 2026-12-23, on Linux since), and since 2026-11-22 that gate is
  required before a merge (`docs/history/decisions.md`).

## What stays as it is

Hot reload is the install mechanism and is not changed: `install::install` (rename aside, rename in, check, clean old
copies), the MCP relay, the exit hand-off, build records and the `builds` doctor check. Installing over the binary that
runs the update is safe, as for any install. The built-in rules are compiled into the binary (`include_str!` in
`ops/rules.rs`; this machine has no `~/.headwork/rules`), so they arrive with the release. The pull request gate is
`gate.yml` on GitHub; locally a worker runs `scripts/check.sh --quick` and the tests of what it changed. A local check runs the
tests of the scripts (`scripts/test-*.sh`) only when the scripts, workflows or git hooks differ from `master`; CI always runs them
(`docs/decisions/2026-12-26-script-tests-when-scripts-change.md`).

`full.yml` runs every test on Windows and macOS on a `schedule` (daily, 06:00 UTC, on `master`), so a test that ages out against the real clock
fails on `master` first instead of on every branch. `check.sh` guards the same hole locally: `scripts/dated-tests.sh`
fails when a `crates/*/tests/*.rs` file holds more literal `YYYY-MM-DD` dates than `scripts/dated-tests.txt` allows
(a baseline of the existing fixed-clock ones; derive a new date from now, or run `scripts/dated-tests.sh --write` when
the literal is intended). `--quick` runs `cargo doc --workspace --no-deps` with `RUSTDOCFLAGS="-D warnings"` too, so a
public doc linking a private item fails before the push; that added about 8 seconds on a cold doc build.

## Producing releases: GitHub Actions

`.github/workflows/release.yml`, on `workflow_dispatch` only (no `push` trigger since 2026-12-03; `headwork release` starts and
follows it, "Releasing: `headwork release`"). It builds the dispatched commit once the full Windows
and macOS tests are green on it ("Release guard"); the release notes come from `headwork release-notes` (`docs/release-notes.md`):

1. **Gate and build**, a matrix of `windows-latest` (x86_64) and `macos-latest` (arm64): the toolchain from
   `rust-toolchain.toml`, a cargo cache (`Swatinem/rust-cache`), `bash scripts/check.sh --quick` (fmt, clippy, line length,
   scripts, migration notes; no tests, which the full run of the commit passed), then `cargo build --release
   --locked -p headwork` with `HEADWORK_VERSION` and `HEADWORK_COMMIT` in the environment. The gate runs on both
   systems, so the `cfg(unix)` code is checked too, which the Windows-only local gate never does. `check.sh` takes the
   comment checker from `NO_COMMENTS_CHECK`; the workflow fetches or vendors it, or that step is skipped in CI with a
   note.
2. **Publish**, after both: tag `v<year>.<MM>.<DD>.<n>` (`docs/decisions/2026-12-11-day-in-release-versions.md`) on the built commit and `gh release create` (the workflow's own
   `GITHUB_TOKEN`, `contents: write`) with `headwork-x86_64-pc-windows-msvc.exe`, `headwork-aarch64-apple-darwin` and
   `SHA256SUMS`, the commit and the merged pull requests in the notes. A run whose gate fails publishes nothing, so a
   broken master never becomes a release.

**Release guard.** Before anything is built, the `full-gate` job lists the pull requests merged into `master` since the previous
release tag's date and runs `scripts/release-ancestry.sh`, which fails naming every one whose merge commit is not an ancestor of the
dispatched commit (for example one merged into a side branch). `scripts/test-release-ancestry.sh` tests it on fake data.
It then looks for a green `full.yml` run of the exact commit (`scripts/require-green-full.sh`). Without one the job
`full-tests` calls `full.yml`, all tests on Windows and macOS, and nothing is built unless it is green. A green Linux gate
is no substitute (`docs/operations.md`).

`concurrency: release` with `cancel-in-progress: false`: one run at a time, and a newer pending run replaces an older
pending one, so a burst of dispatches yields one release of the newest commit. The workflow never runs on `pull_request`
with write permissions (a public repository takes pull requests from anyone); a separate read-only `gate.yml` on
pull requests runs the tests on Linux, for free; Windows and macOS run in `full.yml`.

A hosted macOS job that no runner acquires (cancelled after 15 minutes, no step run) is re-run by
`.github/workflows/rerun-unacquired.yml`, twice at once for `gate`, `full` and `release` alike, and after that about hourly for the
nightly `full` run only; a release is re-run by hand (`docs/operations.md`, "Runner shortages").

Repository settings the user sets once: public visibility, immutable releases (so a published asset cannot be
swapped), and Actions allowed to create releases.

Versions: `CARGO_PKG_VERSION` stays `0.1.0`; the release's build sets `HEADWORK_VERSION=<year>.<MM>.<DD>.<n>` (a `version` job computes it) and
`HEADWORK_COMMIT=<sha>`, read with `option_env!`, so `--version` prints `headwork 2026.12.11.1 (<sha>, schema 14)`. A local
build prints `headwork 0.1.0 (dev, schema 14)`. MCP `serverInfo` and `headwork snapshot` carry the same version as `--version` (`version::number()`), without a `build.rs`. The schema number counts the migrations a build knows; comparing counts is enough because releases follow `master` and migrations are never removed (`docs/internals.md`, "Store migrations"). The parser (`Version` in `core`) also reads four-part tags such as
`v2026.12.11.1` (month and day zero-padded, a missing fourth number sorts lowest); releases carry that shape from epic #592 on
(`n` counts the UTC day's releases from 1), and the `version` job fails when the new tag would not sort above the newest one.

## Installing releases: `headwork update`

```text
headwork update [--dry-run] [--wait <minutes>] [--to <tag> [--restore-store [<copy>]]] [--json]
```

Run from the installed binary. Steps:

1. **Lock.** Take `<home>/update.lock`. When it is held, touch `<home>/update.pending` and exit: the holder runs again
   for it. `headwork install` waits up to 60 seconds for the same lock instead of failing.
2. **Ask GitHub.** `GET https://api.github.com/repos/<repo>/releases/latest` (or the tag of `--to`) with the last
   `ETag` (a `304` does not count against the rate limit) and a GitHub token when one is at hand: `GH_TOKEN`, else
   `GITHUB_TOKEN`, else what `gh auth token --hostname github.com` prints (5,000 requests an hour per user instead of
   60 per address, which a shared office address used up). No token, or a `401` for it, asks without a login; a rate-limit error then says `without a login`, and
   `signed in` when the token was sent. The
   token reaches `curl` on its standard input (`--header @-`), never its command line, and no log or error carries
   it (`GithubToken` prints as `***`). Release files (step 4) download without it: they are not counted against the
   API's limit, and the token must not reach the file host GitHub redirects to. Through `curl`,
   which Windows 10 and later and macOS ship, from the adapters (`adapters/src/download.rs`, a seam for tests), with a
   connect and a total timeout: no new TLS dependency in the binary. `<repo>` is the project's `allowed_repos` entry.
3. **Decide** (pure, in `core`, below): off, park or resume running, disk at `watch` level `Stop`, the release already
   installed, or the release already failed here are skips. A `dev` build installed by hand (a worker trying a build)
   is replaced only by a release published after that file was installed, so a test install is not undone at the next
   poll.
4. **Download** this platform's asset and `SHA256SUMS` into `<home>/updates/<tag>/` and check the hash (the `sha2`
   crate). The hash catches a broken or cut download; the immutable release and HTTPS stand for the origin.
5. **Smoke test against a copy of the store.** A scratch home with the live `config.toml` and a copy of the store taken
   with `VACUUM INTO`; run `<downloaded> doctor --json` there (`HEADWORK_HOME` pointed at it). That proves the release
   parses this machine's config, runs its migrations and opens the store, with the live store untouched. A doctor
   problem the installed build does not also report fails the update.
6. **Install** through `install::install`, its `--version` check unchanged.
7. **Hand over to the new build.** The old process stops here and runs `<installed> update --after <old version>`,
   which holds the parent's lock and does the rest with the new code: fast-forward the main checkout to the release's
   commit (best effort, below), record `update-installed`, report, and when `update.pending` exists or a newer release
   appeared, start a fresh `headwork update` once the lock is released. The old process never opens the store after
   the swap: the new build may have migrated it, and the old one would be refused (`SchemaTooNew`).

`--wait <minutes>` polls once a minute until a release newer than the installed build appears, then goes on; it is
what the close trigger uses, because a release lands some minutes after its merge. `--to <tag>` installs that
release, newer or older (a rollback), and is refused when that release knows an older schema than the store has; the
refusal names `--restore-store` and the copy it would put back. `--dry-run` prints the decision and changes nothing.

#### Rolling back across a migration: `--to <tag> --restore-store [<copy>]`

When a newer release migrated the store, the older build is refused by it (`SchemaTooNew`). `--restore-store` puts back
a store copy the older release can open and installs that release, in this order (`ops/update/rollback.rs`):

1. It takes `update.lock` and the tick lock, and refuses unless the machine mode is `parked`: run `headwork park`
   before and `headwork resume` after, so no session or tick holds the store while it is swapped.
2. It downloads the release, checks the hash and reads its `--version`, whose schema is `S`.
3. It picks the copy: the one named (a path, or a file name in `<home>/backups` or `backup_dir`), else the newest
   `state-*` migration copy in `<home>/backups` whose schema is at most `S` and whose migrations this build knows, else the newest such daily copy in
   `backup_dir`. It refuses when none qualifies, or when a named copy is newer than `S` or has a migration this build does not know.
4. It smoke-tests the release: `doctor --json` on a scratch home holding the live config and a file copy of the chosen
   copy; the release fails it when its `store` check fails. There is no comparison with the installed build, which
   would migrate the scratch copy.
5. It holds back the release rolled away from: `update.json` gets a deterministic `last_failure` on that release with
   step `rollback`, a field older builds read too, so `update` skips it until a newer release appears. A step that
   fails afterwards restores the previous value.
6. It reads the live store (only reading) for the tasks parked in it, then `restore`s the copy (the replaced store
   stays beside it as `state.db.before-restore-<millis>`), then installs the old build; when the install fails, the
   replaced store is moved back. The old build takes over with `update --after`, as for any install.

The report (and `--json`) names the copy, its age (the writes since then are not in the restored store, they stay in
the kept store), the kept store, and the parked tasks of the replaced store, which the restored copy may not know.
`update-rolled-back` (tag, from, copy, copy age, kept store) is logged in the kept store, because the newer build does
not open the restored one for writing. `--dry-run` downloads the release and shows the copy, its schema and age, and
changes nothing else. Without a park, in a dry run, the report says so.

### Plugin files

The plugin files are embedded in the binary: before every `claude` start headwork writes them to `<home>/plugin/`,
with its own program path in place of `$HEADWORK_EXE`, and passes `--plugin-dir` (`docs/decisions/2026-12-18-plugin-per-session.md`),
so a new session gets the new hooks as soon as the new binary runs and a session started before keeps the old ones
until park and resume. The plugin folder also carries `skills/` (`headwork:todo`) and `settings.json`, the permissions layer
every start passes with `--settings` (`docs/decisions/2026-12-19-plugin-settings-layer.md`); both update with the binary, roll
back with `update --to`, and reach a running session only after park and resume. After an install, the update fast-forwards the main checkout to the release's commit (`git fetch` then
`git merge --ff-only <sha>`, with `GIT_TERMINAL_PROMPT=0`, `ssh -o BatchMode=yes -o ConnectTimeout=10` and a timeout).
When the checkout is not on `master`, is dirty, has local commits, or `index.lock` is taken, that step is skipped
quietly with the event `checkout-not-forwarded` and retried at the next update. When the release changed files under
`plugin/`, the user is told (below).

### The store backup belongs in the store

Independent of autoupdate, `Store::open` backs the store up before it migrates: when `user_version` is below the
number of migrations it knows, it copies the database with `VACUUM INTO <home>/backups/state-<from>-to-<to>-<millis>.db` before
applying any (the newest three kept). That covers hand installs, a hook from a running session that opens the store
first after a swap, and the update alike, and replaces the hand-made `state.db.pre-*` copies.

### What starts it

| Trigger | When | Needs |
|---|---|---|
| The tick | every `poll_min` minutes (default 15) it asks GitHub; when a newer release is there and the decision says go, it starts `headwork update` detached and returns | the tick scheduled (`tick --install` after the user's `Allow`); not scheduled on this machine today |
| A task of the project closes | after the `Cleaned` transition in `finish` of any task of `project`, `finish` starts `headwork update --wait 30` detached (`spawn_detached`) | nothing new; works without the tick |
| By hand | `headwork update` | nothing |

With releases the tick is the natural trigger, and every machine, the Mac too, updates by it. A merged fix reaches the
machines only after a manual release. The close trigger's `--wait 30` waits for a release a merge no longer produces, so
it installs only one the user dispatched in that window; the tick finds later ones. The tick never downloads in its own process. The
worker no longer builds or installs after `ship`. Autoupdate is not an enforcement action, so it runs under `[update]
enabled` alone, whatever `[hooks] enforce` says.

### Configuration

```toml
[update]
enabled = false
```

`enabled` is off until the user turns it on. `project` names the configured project whose main checkout carries the
plugin and whose `allowed_repos` entry is the repository releases come from. `poll_min = 0` turns the tick trigger off.

`Config` denies unknown fields, so a build older than this section refuses a config that has it. `[update]` is added
to the live config only after a build that knows it is installed, and `--to` refuses a release older than the first
one that knows `[update]` while the section is there.

The project flag `install = true` keeps its one meaning, a guard grant: its workers may run `headwork install` to try a
build before it merges.

### The guard

`update` joins `ADMIN_COMMANDS` (`core/src/guard/mod.rs`), lifted like `install` for workers of an `install = true`
project for plain `update` only; `--to` stays the user's. (The orchestrator's MCP tool `update` was removed on 2026-12-08.) This goes into `docs/history/decisions.md` with the change.

### Decisions in `core`

`core/src/update.rs`, pure and table-tested: `decide(&UpdateFacts) -> UpdateStep`. `UpdateFacts` holds enabled, the
installed build (release version, or `dev` with its install time), the newest release (tag, publish time, schema), the
last failure (tag, kind, attempts, time), park or resume running, the disk level and the last poll time.
`UpdateStep` is `UpToDate`, `Skip(SkipReason)`, `Wait { until }` or `Install { tag }`. The runner in
`headwork/src/ops/update.rs` gathers facts and carries out the step, like the tick and `clean`.

Failures are of two kinds. Deterministic (hash mismatch, smoke test, install check) latch on the release: it is not
tried again here until a newer one. Transient (network, GitHub's rate limit, a timeout, disk) never latch: they wait 5,
15, then 60 minutes and retry.

### State

No migration (a migration would itself break pinned launchers, decisions 2026-11-14). The working memory is
`<home>/update.json`, written atomically: last poll, `ETag`, last failure. Findings the user must see go through the
tick's `findings` table (`raise_finding`), which already deduplicates them. Events keep the history: `update-started`,
`update-skipped` (only for a reason worth reading), `update-failed`, `update-installed`, `checkout-not-forwarded`,
and `update-triggered` (what started a detached update: `close`, `tick` or the user's command, with its arguments and pid
or the reason it did not start). Downloads older than the newest three releases are deleted. The `update.json` `notices` the orchestrator took at its next prompt went with it on 2026-12-08: the notifier carries what they said.

### Reporting

The binary itself cannot push to the phone: `[machine] push = "claude"` means the agent's own `PushNotification`.
So:

- **Failure:** `update-failed`, a host notification (`host.notify`, as the tick does), a standing finding
  `update-failed` until a later release installs, the `doctor` check `update` as a warning, and the notifier tells the user. The old build keeps running; nothing was installed.
- **Transient failures** say nothing until the third attempt fails.
- **A failed release run on GitHub** is told by the `headwork release` that started it (`release-failed`); one started
  elsewhere is GitHub's to report (its e-mail on a failed workflow).
- **Success:** `update-installed`, and, when plugin files changed ("new sessions get the new hooks at once, sessions started before keep the old ones until park and resume") or a migration ran, a host notification.
- `headwork doctor`, new check `update`: enabled or not, the installed version, the newest release, the last result.

### Windows and macOS

- Windows: a file `curl` writes carries no Mark of the Web, so SmartScreen does not stop it. Whether a process the
  scheduled tick starts with `spawn_detached` survives the tick's end depends on Task Scheduler allowing breakaway
  from its job, which `spawn_detached` asks for and silently drops when refused; it is tried before the tick trigger is
  relied on, and `update-started` records whether the breakaway held.
- macOS: `curl` sets no quarantine attribute, and the arm64 linker signs the binary ad hoc, which is all an
  unquarantined binary needs to run. The release signs it again with a stable identity (`scripts/sign-macos.sh`, called from
  `release.yml`) so privacy grants survive an update (`docs/operations.md`, "macOS privacy grants"); `update` only
  downloads, hashes, runs `--version`, copies the bytes and sets mode 0755, so it never re-links or strips the signature. The launch agent's `PATH` (`TICK_PROGRAMS` in `ops/launchd.rs`) already reaches `curl`
  in `/usr/bin`; `git` stays for the checkout step.

## Before the repository goes public

A scan of the whole history (191 commits on all branches, 72 pull requests, 1 issue; `gitleaks` plus pattern
searches) on 2026-11-22 found **no secrets**: no tokens, keys, passwords or credential files, ever. What would become
public, for the user to decide on:

| What | Where | Options |
|---|---|---|
| No `LICENSE` | repository, `Cargo.toml` | add one (public without one means all rights reserved) |
| Author e-mail addresses | 84 commits with the personal Gmail address, 38 with a work address, 69 GitHub noreply | accept, or rewrite authors with a mailmap (`git filter-repo`), which changes every SHA and breaks links to old commits |
| `Claude-Session:` trailers | 9 commit messages (from before the attribution hook) | accept, or remove in the same rewrite |
| Machine paths | `S:/Code`, `C:/Users/User` in docs, tests, fixtures | low risk; accept |
| The owner's private project names and setup | `tests/fixtures/` (me-sim, me-studio), `CLAUDE.md`, `docs/`, `rules/` | accept, or genericise the fixtures going forward (history keeps them) |
| Raw trial artefacts | `docs/trials/b-hooks/proj/logs/` (hook payloads with session ids and transcript paths), `docs/trials/a-resume/reboot-before/` (pane listings, disk state) | delete from the tree going forward, or from history in the rewrite |
| Files copied from cmux | `docs/trials/c-cmux/` (12 files, a 1.6 MB `tree.txt`) | check cmux's licence, else delete (tree or history) |

The user chose (2026-11-22): rewrite the history before going public, and license the code under MIT. The rewrite
(`git filter-repo`) maps both e-mail addresses to the GitHub noreply address, strips the `Claude-Session:` trailers, and
drops `docs/trials/b-hooks/proj/logs/`, `docs/trials/a-resume/reboot-before/` and `docs/trials/c-cmux/` from history.
It runs from a backup clone kept aside, its force push waits for the user's `Allow`, it happens when no headwork worker
has a branch open, and every worktree and clone (this machine and the Mac) is re-cloned afterwards. Going public is the
user's step in the repository settings, after the rewrite.

### How it went public (2026-11-22)

- The licence and the removal of the raw trial files and the copied cmux files merged first (pull request 79), so the
  rewritten history ends in the same tree as master had.
- A force push to the old repository would not have hidden the old history: GitHub keeps `refs/pull/<n>/head` of every
  pull request for good, and on a public repository anyone can fetch them. So the rewritten `master` (203 commits, every
  author the GitHub noreply address, no `Claude-Session:` trailers, the dropped files gone from every commit) went to a
  new public repository under the old name, `Ivan091/headwork`, and the old repository became the private
  `Ivan091/headwork-archive`, which keeps every pull request, issue and old branch and is the backup.
- Pull request numbers in `docs/` and in commit subjects ("Merge pull request #79") refer to the archive.
- Every clone moves to the new history with `git fetch origin` and `git reset --hard origin/master` (same files, new
  commits); this machine's main checkout did on 2026-11-22. Branches made before the move hold the old history: rebase
  them onto the new `master` (`git rebase --onto origin/master <old master> <branch>`) or drop them, and never push one.
- Each clone sets `git config user.email 61829487+Ivan091@users.noreply.github.com`, so new commits do not bring a
  private address back.

## Conventions that change, together with turning it on

- Workers stop building and installing after a merge; the briefs and notes that ask for `cargo build`
  plus `install` change in the same step as `enabled = true`.
- `CLAUDE.md` "Update the installed binary after a merge" becomes "every merge is released by Actions and installed by
  `headwork update` (tick, close, or by hand)"; "There is no CI on GitHub" changes with the workflow.

## Steps

Each a pull request through `scripts/check.sh`:

1. **Store backup before migrating** (`Store::open`). Useful on its own. Built: `crates/store/src/backup.rs`.
2. **Version in the binary** (`option_env!` for `HEADWORK_VERSION` and `HEADWORK_COMMIT`, the schema in `--version`) and
   `doctor` showing it. Built: `crates/headwork/src/version.rs`.
3. **Going public:** a `LICENSE` (MIT) and `license = "MIT"` in `Cargo.toml`, the history rewrite above, then the user
   changes the visibility. Done 2026-11-22, see "How it went public".
4. **The release workflow** (and the read-only pull request gate); the first release proves it. Built:
   `.github/workflows/release.yml`, `.github/workflows/gate.yml`; `check.sh` skips the comment ban when `CI` is set.
5. **`headwork update`:** `[update]` config, `core/src/update.rs` with table tests, `ops/update.rs` (lock and pending,
   GitHub query, download and hash, smoke test, install, `--after`, checkout fast-forward, `--wait`, `--to`),
   `update.json`, events, the `doctor` check, `install` waiting for the lock. CLI tests on a temporary home with a fake
   download seam and fake releases. Built: `crates/core/src/update.rs` (the decision, versions, back-off, UTC times),
   `crates/adapters/src/release.rs` (`ReleaseSource`: `curl` and a fake) and `timed.rs`, `crates/headwork/src/ops/update.rs`
   (the runner, `--after`, the checkout step, the `doctor` check's summary), `Store::copy_to`; tests in
   `crates/headwork/tests/update.rs`. The host notification and the standing `update-failed` finding came with step 6 (so did the orchestrator's prompt line, since removed).
6. **Turn it on:** the guard lift, the close trigger, the MCP tool, the convention change, then `[update]` in the live
   config with `enabled = true`, after the user's go; the tick trigger once the user schedules the tick (after the
   breakaway trial). Built: `update` in `ADMIN_COMMANDS` with `plain_update` (`core/src/guard/mod.rs`), the close
   trigger (`update_after_close` in `ops/close.rs`), the tick trigger (`Run::update` in `ops/tick.rs`, the decision
   `poll_due` in `core/src/update.rs`, the start through `TickEnv::updates`), the MCP tool `update` (removed on
   2026-12-08), `trigger` and `Detached` (`ops/update.rs`), and the reporting: the finding `update-failed`
   (`FindingId::UpdateFailed`), the host notification, and the notices for the next prompt
   (`take_notices`, removed on 2026-12-08). `CLAUDE.md` says how updates arrive now. Left to the user:
   `[update] enabled = true` in `~/.headwork/config.toml`, and `headwork tick --install` for the tick trigger.

Steps 1 and 2 need nothing from the user and can start at once.

## Open questions for the user

- Whether to schedule the tick (`headwork tick --install`), which makes updates reach every machine within 15 minutes
  of a release.

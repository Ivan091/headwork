# 2026-12-27: real Claude sessions in eval homes

Item #1048, the first child of the live eval tier (#906). Use: `docs/operations.md`, "The live tier".

The user decided the login (a `claude setup-token` token in a file of `~/.headwork`), the config (a copy per run), the dialogs (a
hook, nothing typed) and an `Allow` question before every paid batch.

## What the first start shows

Claude Code 2.1.358 on Windows, interactive, `--permission-mode auto`, a fresh `CLAUDE_CONFIG_DIR` and only
`CLAUDE_CODE_OAUTH_TOKEN`. Probed with a made-up token, which costs nothing: the screens come before the first request.

| Screen | Skipped by |
|---|---|
| welcome and theme picker | `hasCompletedOnboarding: true` in `.claude.json` |
| "Trust this folder?" | `projects["<path>"].hasTrustDialogAccepted: true`, which headwork writes before every start |
| login | never shown: the variable is enough |
| auto mode | never shown |

- The official plugin marketplace is cloned at the first start even with `officialMarketplaceAutoInstallAttempted: true`;
  `CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL=1` stops it.

## Choices

- **The state file of a confined home moved to `<home>/claude/.claude.json`,** where Claude looks once `CLAUDE_CONFIG_DIR` is set.
- **The token travels as `HEADWORK_EVAL_TOKEN`.** Zellij panes inherit the environment of the process that started the server, and
  headwork drops `CLAUDE*` and `HEADWORK_*` there; this one name stays, and only for a session named `hw-eval-*`.
- **A marker file says a home is live,** not the config, which `spawn` and the tick read for other things. `launch` over a live home
  without the token fails rather than start a session that cannot log in.
- **The runner answers each question of a call.** headwork stores only the first question of a call as the ask, so the hook writes
  them all down; an unexpected second question is a mark too. The answer file names the ask, so a late one is never taken for
  the next.
- **The copied settings are not quite the user's.** `remoteControlAtStartup` is off, since dropping the flag alone is not enough.
  `apiKeyHelper` and login variables would replace the token, `statusLine` runs a program that writes to the user's folder, and
  the plugins are not in the copy.
- **`bin/headwork` is the build under test.** Rules and skills call `headwork` by name, and the installed release may not know eval
  homes.
- **The run looks for the token in what it leaves,** and drops a result that holds it.
- **A case joins the live tier with a `[live]` table,** so one that needs an injected fault is refused by name instead of failing
  after it was paid for.

## What the first paid runs show

`ambiguous` and `greenfield`, once each on Sonnet, on Windows: both passed untouched, for $0.27 in 232 s and $0.29 in 308 s.

- The hook's answer reaches Claude as if the user had picked it, and headwork records the ask as answered.
- The instructions of the checkout around the home (this repository's `CLAUDE.md`) are not in the transcripts; the user's are.
- The session ids and home paths are in none of `~/.claude.json`, `~/.headwork/state.db` and the user's `~/.claude`, apart from the
  transcript of the session that ran the eval.
- Closing the last tab ends the Zellij session, which then stays listed as `EXITED`. The run ends its session with
  `end_own_session`, which deletes that entry too.
- The forge refused `gh auth token` and a `gh issue list` of `anthropics/claude-code` in both runs. The worker's transcript has
  neither command.
- The close of `greenfield` held its claim for 146 s after the session had left, against 3 s for `ambiguous`. The cause is not
  known.

# 2026-12-23: the desk runs machine commands on the user's word

Backlog #959, the user's decisions. In the desk's first 8 days (2026-12-16 to 12-23) the guard refused five of its commands.
Four were wrong to refuse: `headwork migrate apply` and a pull with an install, both asked for by the user, and the reads
`headwork limit show` and `headwork numbers`. The fifth, `headwork console`, was refused rightly but named the wrong route.

## Decisions

1. The guard passes a short list of named commands at the desk, only while the desk's newest prompt is one the user typed
   (`Store::newest_prompt_typed`, the check of the `release` tool). No new tool.
2. The list is `git pull --ff-only` in any project's main checkout, `headwork migrate apply` and `headwork migrate mark`.
3. The desk runs the claude-config installer (`install.sh <profile> --settings`) when the user asks, and asks first only when a
   live value would be lost that no version of the profile ever had.
4. That check belongs in the installer, and the user's global rules say the desk may run it: a separate claude-config ticket.
5. For migrations the desk asks once, for all steps that need a confirmation.
6. Main-only kinds are still analyzed before they start.
7. `headwork limit show` and `headwork numbers` without `--record` are reads, at the desk and the console.

Rejected: new desk tools (a second route beside commands that exist), any refused command after an `Allow` ask (it puts
publishing and `park` one tap away), and correcting only the refusal texts (the user keeps typing `!` lines).

## Choices

- The pull is matched as a whole: `git [-C <dir>] pull --ff-only [-q|--quiet] [origin [<default branch>]]`. The workers'
  fast-forward check accepts any remote, so the desk does not share it.
- The folder must be the root of the main checkout, not a folder inside it: subagent worktrees lie below the root.
- A variable set for the command or earlier on the line refuses the pull, whatever its name.
- A git write whose folder holds an unexpanded variable counts as one in a folder the guard cannot tell, so it is refused.
- A `cd` in a subshell, a pipeline or `bash -c`, a folder given to a wrapper (`env -C`) and any move on a PowerShell line leave the
  desk's folder unknown, so its git writes and builds after it are refused. Workers' folder tracking is unchanged.
- Until the ticket of point 4 is merged the installer overwrites without a check and the user's rules reserve it for the user.
  `rules/desk.md` therefore has the desk give the user the command until those rules allow it, and compare the live files first.
- `cargo run -- migrate apply` stays refused, because it builds.

## Known limits

- A notification or a message of another session that arrives mid-work becomes the newest prompt. The desk is then refused, and
  the user has to repeat the request, as with `release`.
- The check proves that the user typed the newest prompt, not what it asked for. `rules/desk.md` holds that part.
- A pull can change files under a task that runs in the main checkout, as a worker's pull after a merge already can.

This is a fix inside the area frozen by #842: it removes a route and adds no surface.

## Number

Machine commands the user asked the desk for and got back: 2 in the first 8 days, plus 2 plain reads refused. Target: 0 of
either in the 30 days after the merge, read from the `deny` events of desk sessions and the `!` lines in desk transcripts.

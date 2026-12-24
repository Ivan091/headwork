# 2026-12-24: Plain pushes to the default branch pass, reserved commands in loops do not

Item #961. Both choices are the user's.

## A plain push to the default branch is allowed

`worker-default-branch` no longer refuses `git push origin master` or `git push origin HEAD:master`, in any project. The
delivery flow stays branch, pull request, merge, and the rules keep saying so; only the refusal goes. The user decided it
knowing what GitHub protects:

| Protected by GitHub | Not protected (private, free plan) |
|---|---|
| headwork, me-sim-site | me-sim, me-studio, claude_config, study |

In the second column nothing stops a direct push now, and one also passes by `merge: ask`, whose rule reads merges.

Unchanged: a commit on the default branch, a push that forces or deletes it, and a wide push (`--all`, `--mirror`,
`--tags`, `--prune`) made from it. From a task branch `--all` passed before and still does. The old refusal also covered two
cases by accident, so they are now named: a push of the default branch with an option that takes a value (`-o`, `--repo`,
`--receive-pack`, `--exec`), which can hide the remote, and one to a remote other than `origin` whose repository the guard
cannot tell, whether or not the project lists its repositories. The desk and the console push
nothing in a project, as before.

## Only reserved commands are read inside loops and conditions

The first plan judged every command in a loop like the bare one. The user narrowed it: behind a reserved word the guard
looks only for commands reserved for the user (`user_only`, and the headwork CLI rule of the role), and every other
command there keeps its outcome. `keyword_commands` is therefore a second reading beside `commands`, which is unchanged,
so no other rule can change by it.

Left out, since they are not in that list: raw release dispatches (`release-raw`), backlog writes through the CLI
(`worker-backlog-cli`), and launchers the reader cannot see into (`powershell -EncodedCommand`, nesting past the cap). Each
is still missed behind a reserved word.

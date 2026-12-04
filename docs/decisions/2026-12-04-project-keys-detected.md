# 2026-12-04: project keys are detected from the repository

Backlog #448 (config simplification, B5). Of a `[project.<name>]` section only `main` is required now. The loader
(`home::detect_projects`, reading files only, no git process) fills the rest from the main checkout:

| Key | Detected |
|---|---|
| `worktree_new`, `worktree_remove` | `scripts/worktree.sh new {slug}` and `remove {slug}` when the checkout has the script, else `builtin` |
| `worktree_path` | `{main}-{slug}` |
| `deliver` | `scripts/ship.sh` when the checkout has it, else `pr` |
| `merge` | `deliver` (`human` only when set) |
| `allowed_repos` | the repository `origin` names in the checkout's git config; none when it has no origin, which the `worker-push-repo` guard treats as no limit, as an empty list did before |
| `install` | the checkout holds `crates/headwork/Cargo.toml` and its origin repository is named `headwork` |
| `migrations` | the `.headwork.toml` value, else `crates/store/migrations` or `db/migrations` when it exists |

- A key the config sets still wins, so `allowed_repos` never widens by detection: an explicit list, even an empty one, is
  kept. A project with no `allowed_repos` key and a fork as `origin` pushes only to that fork.
- A set key that equals the detected value is reported once per config hash (one line on stderr) so it can be removed. No migration note: old keys keep working.
- `[update] project` needs a repository; the check moved from `Config::parse` to `Config::check_update_repo`, run after
  detection.

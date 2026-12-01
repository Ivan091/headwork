# Fast-forward merge of origin in the main checkout

me-studio's `scripts/ship.sh` syncs the main checkout with `git -C <main> fetch` and `git -C <main> merge -q --ff-only
origin/master`, which `worker-git-outside` refused while only `git pull --ff-only` was allowed there.

- `git merge --ff-only` whose every ref is `origin/<branch>` is allowed in the project's main checkout, like
  `git pull --ff-only`. A merge of a local branch or tag, or without `--ff-only`, stays refused.
- `worker-git-outside` is listed in `[hooks] enforce_rules` (shared config in the claude-config repository) once this
  ships, so a worker's stray git write outside its folders is blocked.

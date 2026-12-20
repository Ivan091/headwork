# 2026-12-20: `headwork project add`, `remove` and `list`

Epic #887, accepted by the user on 2026-12-19: registering a project is one command, not a hand-written
`[project.<name>] main = "<abs path>"`. Number: `setup_steps` from 7 to 3, counted by hand at the next real setup.

- `add [path] [--name N]` writes only `[project.N]` with `main`, the `git rev-parse --show-toplevel` of `path`. The name is
  `--name`, else the `origin` repository name, else the folder name, lowered to kebab case.
- It refuses a duplicate name, a path already registered, a worktree of a known project (the parent of
  `git rev-parse --git-common-dir` is a known main) and a folder outside a git repository.
- `remove N` deletes the table and its sub-tables, and refuses while a task of the project is neither closed, dropped nor failed.
- `list` shows the name, `main` and the detected keys, from `config show --origin`.
- Choice taken: no `toml_edit`. `config_file::edit` replaces text that occurs once, so it cannot insert a table or create the
  file; its backup, check and rollback moved into `config_file::rewrite`, which `edit` and the project commands share. A table is
  appended as text and removed line by line, so the other content and its order stay byte for byte.
- Each change prints one line that a config versioned elsewhere must be updated; on this machine, claude-config's `sync-config`.
- No MCP tool: it is the user's step. The `no projects` refusal and the doctor warning name `headwork project add`.

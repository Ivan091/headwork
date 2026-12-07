# Retire the three-layer config sync (B13, option C)

Decided by the user on 2026-12-06 (`notes/ideas/headwork-config-layers.md`, option C); done in backlog #492, step L2.

## Decision

headwork reads one hand-written `~/.headwork/config.toml`, as it did before 2026-11-25. The shared, machine and local
layers, `sources.toml`, `config sync`, `config adopt`, `config rollback`, the `config_sync` MCP tool, the `update` and
`install` hooks that re-ran the sync, the `config-stale` and `config-drift` tick findings and six doctor checks are
gone (about 3,900 lines). The versioned copy of the file lives in claude-config as `machines/<machine>/headwork.toml`,
copied in by its `install.sh` and back by `sync-config` (step L3, in claude-config).

## What stays

- `config check`: parses `config.toml` with the project overlays and detection and checks `machine.host` against the OS.
- `config show [--origin | --defaults]`: `--origin` reports each key as `file` (set in `config.toml`), `detected`
  (a project key the repository shows) or `default`; `--defaults` marks keys the file sets `set`.
- `doctor` check `config-leftover`: warns while `sources.toml`, `config.origin.json` or `config.toml.prev` remain.

## Choices

- The machine name for migration notes is the optional `[machine] name` key; `migrate apply --machine` is the fallback.
  The `claude-config` migration source is gone because claude-config is a configured project and is read as one.
- No store migration. The tick stage `config` now only resolves any open `config-stale` or `config-drift` finding by its
  stored rule text (`Store::resolve_retired_findings`); the `FindingId` variants are removed.
- The migration note `migrations/2026-12-07-retire-config-sync.toml` moves the sync's files into
  `config-sync.bak-<date>/` and nothing is deleted; rolling back is the previous release plus that folder. The
  `[machine] name` key is added by hand when a note filters by `machines`.
- `detected` in `show --origin` lists only the project keys in `DETECTED_KEYS`; it does not name the detecting fact.

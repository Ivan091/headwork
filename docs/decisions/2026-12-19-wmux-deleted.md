# 2026-12-19: wmux is deleted and `[machine] host` is retired

The user decided on 2026-12-19: "delete wmux - just zellij", now, without waiting for the rollback window that
`2026-12-18-zellij-everywhere.md` set. This does the work of #853 (epic #887).

- The wmux adapter, its tests, `HostKind` and every wmux code path are gone. The host adapters are two: Zellij and the fake
  host the tests use.
- `[machine] host` is a retired key (`RETIRED_KEYS`): a config that sets it loads, the value is ignored, and one warning per
  config hash names Zellij as the only terminal host. `wmux`, `cmux` and `zellij` mean the same: nothing.
- Which host runs is no longer a setting. `host_for` picks the fake host over a sandbox home or a test scratch home and Zellij
  otherwise; `dev init` writes no host.
- `config check` no longer compares the host with the OS, `config show` no longer lists the key as droppable, and `doctor`
  runs the Zellij checks always. The `wmux-hooks` check is gone.
- `machine.host_bin` stays: it still names the Zellij CLI.
- A machine that ran wmux needs Zellij installed and the key dropped: `migrations/2026-12-19-wmux-deleted.toml`.

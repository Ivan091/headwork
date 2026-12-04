# The daily store backup

The store (`~/.headwork/state.db`) holds the backlog, tasks, asks and the event log, and the exported `backlog.md` is only
its mirror of the backlog. A tick stage copies the store once a day.

- The stage `store_backup` (`ops/tick.rs`, logic in `ops/store_backup.rs`) makes `daily-<millis>.db` in the backup folder (`[machine] backup_dir`, `S:/headwork-backups` on this machine so the copies sit on a drive other than the home's; `<home>/backups` when the key is absent) with
  `VACUUM INTO`, a consistent copy while other processes write the WAL database, never a raw file copy. The copy is written
  as `daily-<millis>.db.part`, checked (it opens and has the store's schema version) and only then renamed.
- It is made when the newest daily copy is 24 hours old or there is none. The newest seven are kept; older ones are deleted.
  The copies a migration takes (`state-<from>-to-<to>-*.db`, `docs/autoupdate.md`) share the folder and are never counted or
  deleted by this stage.
- The event log gets `store-backup` when a copy is made and `store-backup-failed` when it fails (the stage then also raises
  the `tick-error` finding). A copy that is not due logs nothing.
- `headwork doctor` check `store-backup` warns when the newest daily copy is older than two days; a store with no copy yet passes, since the `tick` check covers a tick that never ran.
- There is no off-machine copy, by choice (`#223` grill decision 18).
- To restore: stop headwork sessions and the tick, run `headwork restore` to list the copies, then `headwork restore <name>`.
  The copy must open and have a schema this build knows; the replaced `state.db` and its `-wal` and `-shm` files are moved
  to `state.db.before-restore-<millis>*`, never deleted.

No store migration. The config key is `[machine] backup_dir`.

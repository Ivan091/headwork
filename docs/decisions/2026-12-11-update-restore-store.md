# 2026-12-11: `update --to <tag> --restore-store` rolls back across a migration, in one command

`--to` refused a release that knows an older store schema, so a bad migration could only be undone by hand (install the
old binary, then `restore`). The flag does it in one run: it needs a parked machine, picks the newest copy the release
can open (a migration copy, else a daily one; a path overrides), smoke-tests the release on a scratch home holding a
copy of that copy (only its `store` check, with no comparison with the installed build, which would migrate the
scratch copy), holds back the release rolled away from as a deterministic `last_failure` with step `rollback` in
`update.json` (a field older builds read, so `decide` skips it until a newer release appears), restores the copy, and
installs the old build, moving the replaced store back when the install fails. No extra confirmation: the dry run and the
report show the copy's age and the kept store. `update-rolled-back` is logged in the kept store, since the newer build
never opens the restored one for writing; the report lists the tasks parked in the replaced store, because the restored
copy does not know that park. The guard keeps `--to`, and so this flag, for the user. No store migration.

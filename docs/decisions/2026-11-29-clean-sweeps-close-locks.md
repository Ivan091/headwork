# 2026-11-29: `clean` deletes the close locks of closed tasks

Audit item 12: `<home>/closing/<id>.lock` files were never deleted (330 on one machine). Deleting one at the end of a
close would race with a finisher that opened the file but has not locked it yet (two finishers would then hold two
different files). `headwork clean` instead sweeps them: only the lock of a `closed` task, only when `try_lock`
succeeds (nobody holds it), never a file not named `<id>.lock`. Locks of tasks missing from the store stay. Every
failure is listed in the report's `locks.errors` and makes the command fail; a dry run counts what a real run would
delete. The file layout lives in `ops/close.rs` (`close_lock_folder`, `close_lock_path`, `close_lock_task`).

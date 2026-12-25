//! The daily copy of the store (`docs/store-backup.md`).
//!
//! A tick stage takes a consistent `VACUUM INTO` copy of `state.db` once a day into `<home>/backups/daily-<millis>.db`,
//! keeps the newest seven, and `headwork doctor` warns when the newest is older than two
//! days. The copies a migration takes (`state-*.db`) share the folder and are never
//! touched here.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use headwork_core::{Actor, Config};
use headwork_store::{BACKUP_DIR, Store};

use crate::home::Home;

/// How many daily copies are kept.
pub const DAILY_KEPT: usize = 7;

/// A new copy is made once the newest is this old, in seconds.
pub const DUE_AFTER_S: u64 = 24 * 3600;

/// `headwork doctor` warns once the newest copy is this old, in seconds.
pub const STALE_AFTER_S: u64 = 2 * 24 * 3600;

/// Event: a daily copy was made.
pub const EVENT_STORE_BACKUP: &str = "store-backup";

/// Event: a daily copy could not be made.
pub const EVENT_STORE_BACKUP_FAILED: &str = "store-backup-failed";

const PREFIX: &str = "daily-";
const SUFFIX: &str = ".db";
const PARTIAL: &str = ".part";

/// The default folder of the copies under the headwork home.
#[must_use]
pub fn dir(root: &Path) -> PathBuf {
    root.join(BACKUP_DIR)
}

/// The folder of the daily copies: `[machine] backup_dir`, else [`dir`] of the home.
#[must_use]
pub fn folder(home: &Home, config: &Config) -> PathBuf {
    config
        .machine
        .backup_dir
        .as_deref()
        .map_or_else(|| dir(home.root()), |dir| home.expand(dir))
}

/// A daily copy found in the backup folder.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Copy {
    /// The file name.
    pub name: String,
    /// When the copy was made, in milliseconds since the Unix epoch.
    pub made_ms: u128,
}

/// The daily copies in `dir`, newest first.
#[must_use]
pub fn list(dir: &Path) -> Vec<Copy> {
    copies(dir)
        .into_iter()
        .filter_map(|(made_ms, path)| {
            Some(Copy {
                name: path.file_name()?.to_string_lossy().into_owned(),
                made_ms,
            })
        })
        .collect()
}

/// What a restore did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Restored {
    /// The copy that is now the store.
    pub from: PathBuf,
    /// Where the replaced store was moved, when there was one.
    pub kept_as: Option<PathBuf>,
}

/// Replaces the store file `live` with the copy `from`.
///
/// The copy must be a store of a schema this build knows or an older one, which the next open migrates. The replaced
/// store, with its `-wal` and `-shm` files, is moved to `<live>.before-restore-<millis>` rather than deleted, and the
/// copy is put in place through a temporary file and a rename. A step that fails moves what was moved back, so `live` is
/// as it was. Nothing else touches `live`: stop headwork sessions first; [`restore`] does not check for them.
///
/// # Errors
///
/// Fails, leaving `live` as it was, when the copy is not a usable store or a file cannot be moved or written.
pub fn restore(from: &Path, live: &Path, now_ms: u128) -> Result<Restored> {
    anyhow::ensure!(
        std::fs::canonicalize(from).ok() != std::fs::canonicalize(live).ok() || !live.exists(),
        "{} is the store itself, not a copy",
        from.display()
    );
    Store::schema_of(from)
        .with_context(|| format!("{} is not a usable copy of the store", from.display()))?;
    let staged = sibling(live, ".restoring");
    let _ignored: std::io::Result<()> = std::fs::remove_file(&staged);
    std::fs::copy(from, &staged).with_context(|| format!("copying {}", from.display()))?;
    let aside = sibling(live, &format!(".before-restore-{now_ms}"));
    let kept = live.exists();
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = swap(live, &staged, &aside, kept, &mut moved);
    if let Err(error) = result {
        for (old, to) in moved.iter().rev() {
            let _ignored: std::io::Result<()> = std::fs::rename(to, old);
        }
        let _ignored: std::io::Result<()> = std::fs::remove_file(&staged);
        return Err(error);
    }
    Ok(Restored {
        from: from.to_path_buf(),
        kept_as: kept.then_some(aside),
    })
}

/// Undoes [`restore`]: deletes the restored store `live`, with its `-wal` and `-shm`, and moves the replaced store back.
///
/// # Errors
///
/// Fails when a file cannot be deleted or moved; what was moved before stays moved.
pub fn put_back(restored: &Restored, live: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let file = sibling(live, suffix);
        if file.exists() {
            std::fs::remove_file(&file)
                .with_context(|| format!("removing the restored {}", file.display()))?;
        }
    }
    if let Some(kept) = &restored.kept_as {
        for suffix in ["", "-wal", "-shm"] {
            let aside = sibling(kept, suffix);
            if aside.exists() {
                std::fs::rename(&aside, sibling(live, suffix))
                    .with_context(|| format!("moving {} back", aside.display()))?;
            }
        }
    }
    Ok(())
}

/// When a copy was made, in milliseconds since the Unix epoch, from its name (a daily copy or a migration copy); `None`
/// for any other file.
#[must_use]
pub fn copy_made_ms(path: &Path) -> Option<u128> {
    made_at(path).or_else(|| headwork_store::migration_copy_made_at(path))
}

fn swap(
    live: &Path,
    staged: &Path,
    aside: &Path,
    kept: bool,
    moved: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let old = sibling(live, suffix);
        if old.exists() {
            if !kept && !suffix.is_empty() {
                std::fs::remove_file(&old)
                    .with_context(|| format!("removing the stale {}", old.display()))?;
                continue;
            }
            let to = sibling(aside, suffix);
            std::fs::rename(&old, &to)
                .with_context(|| format!("moving {} aside", old.display()))?;
            moved.push((old, to));
        }
    }
    std::fs::rename(staged, live).with_context(|| format!("writing {}", live.display()))
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The milliseconds since the Unix epoch now.
#[must_use]
pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// When a daily copy was made, from its name `daily-<millis>.db`; `None` for any other file.
fn made_at(path: &Path) -> Option<u128> {
    path.file_name()?
        .to_str()?
        .strip_prefix(PREFIX)?
        .strip_suffix(SUFFIX)?
        .parse()
        .ok()
}

fn copies(dir: &Path) -> Vec<(u128, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u128, PathBuf)> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter_map(|path| made_at(&path).map(|at| (at, path)))
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found
}

/// The age in seconds of the newest daily copy in `dir` at `now_ms`; `None` when there is none.
#[must_use]
pub fn newest_age_s(dir: &Path, now_ms: u128) -> Option<u64> {
    let (at, _) = copies(dir).into_iter().next()?;
    u64::try_from(now_ms.saturating_sub(at) / 1000).ok()
}

/// Makes the day's copy when the newest is older than [`DUE_AFTER_S`].
///
/// Keeps the newest [`DAILY_KEPT`] and returns the new copy, or `None` when one is not due. A made or failed copy is
/// logged, a skipped one is not.
///
/// # Errors
///
/// Fails when the copy cannot be made, after logging `store-backup-failed`.
pub fn daily(store: &Store, dir: &Path, actor: Actor, now_ms: u128) -> Result<Option<PathBuf>> {
    if newest_age_s(dir, now_ms).is_some_and(|age| age < DUE_AFTER_S) {
        return Ok(None);
    }
    match make(store, dir, now_ms) {
        Ok(path) => {
            prune(dir);
            store.append_event(
                actor,
                None,
                None,
                EVENT_STORE_BACKUP,
                &serde_json::json!({ "path": path.to_string_lossy(), "kept": DAILY_KEPT }),
            )?;
            Ok(Some(path))
        }
        Err(error) => {
            store.append_event(
                actor,
                None,
                None,
                EVENT_STORE_BACKUP_FAILED,
                &serde_json::json!({ "error": format!("{error:#}") }),
            )?;
            Err(error)
        }
    }
}

fn make(store: &Store, dir: &Path, now_ms: u128) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let target = dir.join(format!("{PREFIX}{now_ms}{SUFFIX}"));
    let partial = dir.join(format!("{PREFIX}{now_ms}{SUFFIX}{PARTIAL}"));
    let _ignored: std::io::Result<()> = std::fs::remove_file(&partial);
    let schema = store.schema_version()?;
    let copied = store
        .copy_to(&partial)
        .context("copying the store")
        .and_then(|()| verify(&partial, schema));
    if let Err(error) = copied {
        let _ignored: std::io::Result<()> = std::fs::remove_file(&partial);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&partial, &target) {
        let _ignored: std::io::Result<()> = std::fs::remove_file(&partial);
        return Err(error).with_context(|| format!("renaming to {}", target.display()));
    }
    Ok(target)
}

fn verify(copy: &Path, schema: i64) -> Result<()> {
    let found = Store::open_read_only(copy)
        .context("opening the copy")?
        .schema_version()?;
    anyhow::ensure!(
        found == schema,
        "the copy has schema {found}, the store {schema}"
    );
    Ok(())
}

fn prune(dir: &Path) {
    for (_, path) in copies(dir).into_iter().skip(DAILY_KEPT) {
        let _ignored: std::io::Result<()> = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    const DAY_MS: u128 = 24 * 3600 * 1000;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn only_daily_names_are_read() {
        for (name, at) in [
            ("daily-1700.db", Some(1700)),
            ("daily-1700.db.part", None),
            ("daily-x.db", None),
            ("state-1-to-2-1700-7.db", None),
        ] {
            assert_eq!(made_at(Path::new(name)), at, "{name}");
        }
    }

    #[test]
    fn a_copy_is_made_once_a_day_and_is_a_whole_store() {
        let home = crate::test_tmp::tempdir();
        let store = Store::open_in_memory().unwrap();
        let start = 10 * DAY_MS;
        let first = daily(&store, &dir(home.path()), Actor::Tick, start)
            .unwrap()
            .unwrap();
        assert!(first.exists(), "the first copy");
        let copy = Store::open_read_only(&first).unwrap();
        assert_eq!(
            copy.schema_version().unwrap(),
            store.schema_version().unwrap(),
            "same schema"
        );
        assert!(
            daily(&store, &dir(home.path()), Actor::Tick, start + DAY_MS / 2)
                .unwrap()
                .is_none(),
            "not due"
        );
        assert!(
            daily(&store, &dir(home.path()), Actor::Tick, start + DAY_MS)
                .unwrap()
                .is_some(),
            "due"
        );
    }

    #[test]
    fn the_newest_seven_stay_and_migration_copies_are_left_alone() {
        let home = crate::test_tmp::tempdir();
        let store = Store::open_in_memory().unwrap();
        let backups = dir(home.path());
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join("state-1-to-2-5-7.db"), "").unwrap();
        for day in 1..=9 {
            daily(&store, &dir(home.path()), Actor::Tick, day * DAY_MS).unwrap();
        }
        let left = names(&backups);
        assert_eq!(
            left.len(),
            DAILY_KEPT + 1,
            "seven daily and the migration copy: {left:?}"
        );
        assert!(
            left.contains(&"state-1-to-2-5-7.db".to_owned()),
            "migration copy stays"
        );
        assert!(!left.contains(&format!("daily-{DAY_MS}.db")), "oldest gone");
        assert_eq!(
            newest_age_s(&backups, 9 * DAY_MS + 5000),
            Some(5),
            "age of the newest"
        );
    }

    #[test]
    fn a_copy_that_fails_after_it_started_leaves_no_partial_file_and_the_old_copy() {
        let home = crate::test_tmp::tempdir();
        let store = Store::open_in_memory().unwrap();
        let backups = dir(home.path());
        std::fs::create_dir_all(&backups).unwrap();
        let old = backups.join(format!("daily-{DAY_MS}.db"));
        std::fs::write(&old, "old").unwrap();
        let now = 3 * DAY_MS;
        std::fs::create_dir(backups.join(format!("daily-{now}.db"))).unwrap();
        assert!(make(&store, &backups, now).is_err(), "the rename fails");
        let left = names(&backups);
        assert!(
            !left.iter().any(|name| name.ends_with(PARTIAL)),
            "no partial file: {left:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&old).unwrap(),
            "old",
            "the old copy is intact"
        );
    }

    #[test]
    fn a_copy_with_another_schema_is_refused() {
        let home = crate::test_tmp::tempdir();
        let store = Store::open_in_memory().unwrap();
        let copy = home.path().join("copy.db");
        store.copy_to(&copy).unwrap();
        let schema = store.schema_version().unwrap();
        assert!(verify(&copy, schema).is_ok(), "the same schema");
        assert!(verify(&copy, schema + 1).is_err(), "another schema");
    }

    #[test]
    fn a_restore_puts_the_copy_in_place_and_keeps_the_replaced_store() {
        let home = crate::test_tmp::tempdir();
        let live = home.path().join("state.db");
        let store = Store::open(&live).unwrap();
        let copy = daily(&store, &dir(home.path()), Actor::Tick, DAY_MS)
            .unwrap()
            .unwrap();
        drop(store);
        std::fs::write(sibling(&live, "-wal"), "wal").unwrap();
        let restored = restore(&copy, &live, 77).unwrap();
        let kept = restored.kept_as.unwrap();
        assert!(kept.ends_with("state.db.before-restore-77"), "{kept:?}");
        assert!(kept.exists(), "the replaced store is kept");
        assert_eq!(
            std::fs::read_to_string(sibling(&kept, "-wal")).unwrap(),
            "wal",
            "its wal moves with it"
        );
        assert!(
            !sibling(&live, "-wal").exists(),
            "no stale wal beside the restored store"
        );
        assert!(Store::open(&live).is_ok(), "the restored store opens");
    }

    #[test]
    fn a_restore_of_a_bad_file_leaves_the_store_alone() {
        let home = crate::test_tmp::tempdir();
        let live = home.path().join("state.db");
        std::fs::write(&live, "live").unwrap();
        let bad = home.path().join("daily-1.db");
        std::fs::write(&bad, "not sqlite at all, not sqlite at all").unwrap();
        assert!(restore(&bad, &live, 1).is_err(), "not a store");
        assert_eq!(std::fs::read_to_string(&live).unwrap(), "live", "untouched");
        assert_eq!(names(home.path()).len(), 2, "nothing else was left behind");
    }

    #[test]
    fn the_store_itself_is_not_a_copy() {
        let home = crate::test_tmp::tempdir();
        let live = home.path().join("state.db");
        drop(Store::open(&live).unwrap());
        let error = restore(&live, &live, 1).unwrap_err();
        assert!(
            format!("{error:#}").contains("the store itself"),
            "{error:#}"
        );
        assert_eq!(names(home.path()), vec!["state.db"], "untouched");
    }

    #[test]
    fn a_copy_from_before_a_migration_is_restored_and_a_newer_one_refused() {
        let home = crate::test_tmp::tempdir();
        let live = home.path().join("state.db");
        let store = Store::open(&live).unwrap();
        let known = store.schema_version().unwrap();
        drop(store);
        let older = home.path().join("daily-2.db");
        let mut conn = rusqlite::Connection::open(&older).unwrap();
        let newest = headwork_store::testing::newest_migration().unwrap();
        headwork_store::testing::store_before(&mut conn, newest).unwrap();
        drop(conn);
        restore(&older, &live, 5).unwrap();
        assert_eq!(
            Store::schema_of(&live).unwrap(),
            known - 1,
            "the older copy is in place"
        );
        let newer = home.path().join("daily-3.db");
        let conn = rusqlite::Connection::open(&newer).unwrap();
        conn.pragma_update(None, "user_version", known + 1).unwrap();
        drop(conn);
        assert!(restore(&newer, &live, 6).is_err(), "newer than this build");
        assert_eq!(Store::schema_of(&live).unwrap(), known - 1, "untouched");
    }

    #[test]
    fn put_back_removes_the_restored_store_with_its_journals_and_returns_the_replaced_one() {
        let home = crate::test_tmp::tempdir();
        let live = home.path().join("state.db");
        let copy = home.path().join("copy.db");
        std::fs::write(&live, "replaced").unwrap();
        std::fs::write(sibling(&live, "-wal"), "replaced wal").unwrap();
        std::fs::write(&copy, "copy").unwrap();
        let restored = Restored {
            from: copy,
            kept_as: Some(sibling(&live, ".before-restore-1")),
        };
        let kept = restored.kept_as.clone().unwrap();
        std::fs::rename(&live, &kept).unwrap();
        std::fs::rename(sibling(&live, "-wal"), sibling(&kept, "-wal")).unwrap();
        std::fs::write(&live, "restored").unwrap();
        std::fs::write(sibling(&live, "-wal"), "restored wal").unwrap();
        std::fs::write(sibling(&live, "-shm"), "restored shm").unwrap();
        put_back(&restored, &live).unwrap();
        assert_eq!(std::fs::read_to_string(&live).unwrap(), "replaced");
        assert_eq!(
            std::fs::read_to_string(sibling(&live, "-wal")).unwrap(),
            "replaced wal"
        );
        assert!(!sibling(&live, "-shm").exists(), "the restored shm is gone");
        assert!(!kept.exists(), "nothing left aside");
        assert!(!sibling(&kept, "-wal").exists(), "no wal left aside");
    }

    #[test]
    fn a_failed_swap_puts_the_moved_files_back() {
        let home = crate::test_tmp::tempdir();
        let live = home.path().join("state.db");
        let store = Store::open(&live).unwrap();
        let copy = daily(&store, &dir(home.path()), Actor::Tick, DAY_MS)
            .unwrap()
            .unwrap();
        drop(store);
        std::fs::write(sibling(&live, "-wal"), "wal").unwrap();
        std::fs::create_dir(sibling(&sibling(&live, ".before-restore-9"), "-wal")).unwrap();
        assert!(restore(&copy, &live, 9).is_err(), "the wal cannot move");
        assert!(live.exists(), "the store is back");
        assert_eq!(
            std::fs::read_to_string(sibling(&live, "-wal")).unwrap(),
            "wal",
            "and its wal"
        );
        assert!(!sibling(&live, ".restoring").exists(), "no staged file");
    }

    #[test]
    fn the_folder_is_the_configured_one_or_the_home_default() {
        let home = crate::test_tmp::tempdir();
        let home = Home::at(Some(home.path().to_path_buf())).unwrap();
        let mut config = Config::parse(
            "[machine]
",
            "test",
        )
        .unwrap();
        assert_eq!(folder(&home, &config), dir(home.root()), "default");
        config.machine.backup_dir = Some("S:/headwork-backups".to_owned());
        assert_eq!(
            folder(&home, &config),
            PathBuf::from("S:/headwork-backups"),
            "configured"
        );
    }

    #[test]
    fn no_copy_has_no_age() {
        let home = crate::test_tmp::tempdir();
        assert_eq!(newest_age_s(&dir(home.path()), 1), None, "empty");
    }
}

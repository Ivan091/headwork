//! `update --to <tag> --restore-store`: a rollback to a release that knows an older store schema, with a store copy it can
//! open (`docs/autoupdate.md`, "Rolling back across a migration").
//!
//! Order: the machine must be parked and the tick lock is taken; the release is downloaded and checked; the copy is
//! picked; the release is smoke-tested on a scratch home holding a copy of that copy; the release rolled away from is
//! held back in `update.json`; the parked tasks of the live store are listed; the copy replaces the store; the old
//! build is installed (the replaced store goes back when that fails); the old build takes over with `update --after`.
//! The newer build never opens the live store for writing after the swap.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use headwork_adapters::release::ReleaseInfo;
use headwork_core::update::{FailureKind, Version};
use headwork_core::{MachineMode, TaskState};
use headwork_store::{BACKUP_DIR, Store, migration_copies};
use serde::Serialize;

use super::{
    Downloaded, Local, RestoreStore, Started, StoredFailure, UpdateEnv, UpdateLock, UpdateOptions,
    UpdateReport, UpdateState, download, install, millis_of, prune, text_of, update,
};
use crate::ops::store_backup;
use crate::ops::tick_lock::{self, Acquired};

/// A task parked in the store being replaced, which the restored copy may not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParkedTask {
    /// `<project>-<slug>`.
    pub name: String,
    /// The recap file of the park the task was parked in, when the park has one.
    pub recap_path: Option<String>,
}

/// What a dry run of a rollback would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    /// The release.
    pub tag: String,
    /// The installed build.
    pub installed: String,
    /// The copy that would become the store.
    pub copy: String,
    /// The schema of the copy.
    pub copy_schema: i64,
    /// How old the copy is, in seconds; the writes since then are lost from the live store.
    pub copy_age_s: Option<u64>,
    /// The schema of the live store.
    pub store_schema: u32,
    /// Whether the machine is parked, which the real run needs.
    pub parked: bool,
    /// The tasks parked in the live store.
    pub parked_tasks: Vec<ParkedTask>,
}

/// What a rollback did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Done {
    /// The release.
    pub tag: String,
    /// The build replaced.
    pub from: String,
    /// The build installed.
    pub to: String,
    /// The copy that is now the store.
    pub copy: String,
    /// The schema of the copy.
    pub copy_schema: i64,
    /// How old the copy was, in seconds; the writes since then are only in the kept store.
    pub copy_age_s: Option<u64>,
    /// The replaced store, kept beside the new one.
    pub kept_store: Option<String>,
    /// The tasks parked in the replaced store, which the restored copy may not know.
    pub parked_tasks: Vec<ParkedTask>,
    /// The process of `update --after` the old build runs, when it started.
    pub handed_over: Option<Started>,
    /// Why the hand-over did not start, when it did not.
    pub handover_error: Option<String>,
    /// Why `update-rolled-back` could not be logged in the kept store, when it could not.
    pub event_error: Option<String>,
}

fn age_text(age_s: Option<u64>) -> String {
    match age_s {
        None => "of unknown age".to_owned(),
        Some(s) if s < 3600 => format!("{} min old", s / 60),
        Some(s) if s < 2 * 86_400 => format!("{} h old", s / 3600),
        Some(s) => format!("{} days old", s / 86_400),
    }
}

fn parked_text(tasks: &[ParkedTask]) -> String {
    if tasks.is_empty() {
        return "no task is parked in the live store".to_owned();
    }
    let names: Vec<String> = tasks
        .iter()
        .map(|task| {
            task.recap_path.as_ref().map_or_else(
                || task.name.clone(),
                |path| format!("{} (recap {path})", task.name),
            )
        })
        .collect();
    format!("tasks parked in the live store: {}", names.join(", "))
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "would roll back to {} over headwork {}: put back the store copy {} (schema {}, {}; the live store is schema {}), \
             losing the writes since the copy from the live store, which the replaced store keeps; {}",
            self.tag,
            self.installed,
            self.copy,
            self.copy_schema,
            age_text(self.copy_age_s),
            self.store_schema,
            parked_text(&self.parked_tasks)
        )?;
        if !self.parked {
            f.write_str("; the machine is not parked: run `headwork park` first")?;
        }
        f.write_str(" (dry run, nothing changed)")
    }
}

impl fmt::Display for Done {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rolled back to {}: headwork {}, replacing {}; the store is the copy {} (schema {}, {}), so the writes since then \
             are not in it",
            self.tag,
            self.to,
            self.from,
            self.copy,
            self.copy_schema,
            age_text(self.copy_age_s)
        )?;
        if let Some(kept) = &self.kept_store {
            write!(f, "; they are kept in the replaced store {kept}")?;
        }
        write!(
            f,
            "; {} (the restored store may not know them); run `headwork resume` when ready",
            parked_text(&self.parked_tasks)
        )?;
        if let Some(error) = &self.event_error {
            write!(f, "; update-rolled-back was not logged ({error})")?;
        }
        match (&self.handed_over, &self.handover_error) {
            (Some(started), _) => write!(
                f,
                "; the old build finishes the update (pid {})",
                started.pid
            ),
            (None, Some(error)) => write!(
                f,
                "; the old build did not start to finish the update ({error}); run `headwork update` again"
            ),
            (None, None) => Ok(()),
        }
    }
}

struct Chosen {
    file: PathBuf,
    schema: i64,
    made_ms: Option<u128>,
}

impl Chosen {
    fn of(file: PathBuf, schema: i64) -> Self {
        let made_ms = store_backup::copy_made_ms(&file).or_else(|| {
            std::fs::metadata(&file)
                .and_then(|meta| meta.modified())
                .ok()
                .map(|time| u128::from(millis_of(time)))
        });
        Self {
            file,
            schema,
            made_ms,
        }
    }

    fn age_s(&self, now_ms: u64) -> Option<u64> {
        let made = self.made_ms?;
        u64::try_from(u128::from(now_ms).saturating_sub(made) / 1000).ok()
    }
}

fn openable_by(file: &Path, release_schema: u32) -> Option<i64> {
    Store::schema_of(file)
        .ok()
        .filter(|schema| *schema >= 1 && *schema <= i64::from(release_schema))
}

fn choose(env: &UpdateEnv<'_>, want: &RestoreStore, release_schema: u32) -> Result<Chosen, String> {
    let backups = env.home.root().join(BACKUP_DIR);
    let daily = store_backup::folder(env.home, env.config);
    if let RestoreStore::Copy(name) = want {
        let candidates = if name.components().count() == 1 {
            vec![backups.join(name), daily.join(name)]
        } else {
            vec![name.clone()]
        };
        let file = candidates
            .into_iter()
            .find(|path| path.is_file())
            .ok_or_else(|| format!("{} is not a store copy", name.display()))?;
        let schema = Store::schema_of(&file)
            .map_err(|error| format!("{} is not a usable store copy: {error}", file.display()))?;
        if schema > i64::from(release_schema) {
            return Err(format!(
                "{} holds store schema {schema}, newer than the {release_schema} the release knows",
                file.display()
            ));
        }
        return Ok(Chosen::of(file, schema));
    }
    let migration = migration_copies(&backups)
        .into_iter()
        .find_map(|(_, file)| openable_by(&file, release_schema).map(|schema| (file, schema)));
    let found = migration.or_else(|| {
        store_backup::list(&daily).into_iter().find_map(|copy| {
            let file = daily.join(&copy.name);
            openable_by(&file, release_schema).map(|schema| (file, schema))
        })
    });
    found
        .map(|(file, schema)| Chosen::of(file, schema))
        .ok_or_else(|| {
            format!(
                "no copy of the store in {} or {} has a schema the release can open (at most {release_schema})",
                super::super::slashed(&backups),
                super::super::slashed(&daily)
            )
        })
}

/// The sentence a refused `--to` adds: which copy `--restore-store` would put back, or why there is none.
pub(super) fn hint(env: &UpdateEnv<'_>, release_schema: u32) -> String {
    match choose(env, &RestoreStore::Newest, release_schema) {
        Ok(chosen) => format!(
            "`--restore-store` would put back {} (schema {}, {}) after `headwork park`",
            super::super::slashed(&chosen.file),
            chosen.schema,
            age_text(chosen.age_s(env.clock.now_ms()))
        ),
        Err(reason) => format!("`--restore-store` has no copy to put back: {reason}"),
    }
}

fn parked_tasks(store: &Store) -> Result<Vec<ParkedTask>> {
    let recap_path = store.current_park()?.and_then(|park| park.recap_path);
    store
        .tasks_in(TaskState::Parked)?
        .into_iter()
        .map(|id| {
            Ok(ParkedTask {
                name: store.task(id)?.name.to_string(),
                recap_path: recap_path.clone(),
            })
        })
        .collect()
}

fn smoke_copy(env: &UpdateEnv<'_>, copy: &Path, dir: &Path, program: &Path) -> Result<(), String> {
    let scratch = dir.join("smoke-copy");
    let io = |error: std::io::Error| format!("preparing {}: {error}", scratch.display());
    if scratch.exists() {
        std::fs::remove_dir_all(&scratch).map_err(io)?;
    }
    std::fs::create_dir_all(&scratch).map_err(io)?;
    let config = env.home.config_path();
    if config.exists() {
        std::fs::copy(&config, scratch.join("config.toml")).map_err(io)?;
    }
    std::fs::copy(copy, scratch.join("state.db")).map_err(io)?;
    let checks = env
        .builds
        .doctor(program, &scratch)
        .map_err(|error| format!("{error:#}"))?;
    if checks
        .iter()
        .any(|(id, status)| id == "store" && status == "fail")
    {
        return Err(format!(
            "its doctor fails the store check on a copy of {}; the scratch home is {}",
            copy.display(),
            super::super::slashed(&scratch)
        ));
    }
    drop(std::fs::remove_dir_all(&scratch));
    Ok(())
}

fn refused(tag: Version, reason: impl Into<String>) -> UpdateReport {
    UpdateReport::Refused {
        tag: tag.tag(),
        reason: reason.into(),
    }
}

/// What the steps after the checks work with.
struct Rolling<'a> {
    tag: Version,
    installed: String,
    now: u64,
    downloaded: Downloaded,
    dir: PathBuf,
    chosen: Chosen,
    parked_tasks: Vec<ParkedTask>,
    local: &'a Local,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the update's parts, carried from one step to the next"
)]
pub(super) fn run(
    env: &UpdateEnv<'_>,
    store: Store,
    lock: Option<UpdateLock>,
    state: &mut UpdateState,
    opts: &UpdateOptions,
    local: &Local,
    tag: Version,
    release: &ReleaseInfo,
) -> Result<UpdateReport> {
    let Some(want) = &opts.restore_store else {
        bail!("a rollback needs --restore-store");
    };
    let parked = local.facts.machine == MachineMode::Parked;
    if !opts.dry_run && !parked {
        return Ok(refused(
            tag,
            format!(
                "the machine is {}, not parked: run `headwork park` first and `headwork resume` after",
                local.facts.machine.as_str()
            ),
        ));
    }
    let tick = if opts.dry_run {
        None
    } else {
        match tick_lock::acquire(env.home.root(), tick_lock::now_s())? {
            Acquired::Held(held) => Some(held),
            Acquired::Busy(_) => {
                return Ok(refused(
                    tag,
                    "a tick is running: wait for it to end, then run it again",
                ));
            }
        }
    };
    let (downloaded, dir) = match download(env, tag, release) {
        Ok(downloaded) => downloaded,
        Err(failure) => {
            return Ok(refused(
                tag,
                format!("{} failed: {}", failure.step, failure.error),
            ));
        }
    };
    let chosen = match choose(env, want, downloaded.line.schema) {
        Ok(chosen) => chosen,
        Err(reason) => return Ok(refused(tag, reason)),
    };
    let rolling = Rolling {
        tag,
        installed: text_of(&local.installed_line),
        now: env.clock.now_ms(),
        downloaded,
        dir,
        chosen,
        parked_tasks: parked_tasks(&store)?,
        local,
    };
    if opts.dry_run {
        return Ok(UpdateReport::WouldRollBack(Plan {
            tag: tag.tag(),
            installed: rolling.installed,
            copy: super::super::slashed(&rolling.chosen.file),
            copy_schema: rolling.chosen.schema,
            copy_age_s: rolling.chosen.age_s(rolling.now),
            store_schema: local.store_schema,
            parked,
            parked_tasks: rolling.parked_tasks,
        }));
    }
    drop(store);
    let report = swap(env, state, &rolling)?;
    if matches!(report, UpdateReport::RolledBack(_)) {
        prune(&env.updates_dir(), tag);
        drop(tick);
        drop(lock);
        return Ok(hand_over(env, report, &rolling.installed));
    }
    Ok(report)
}

fn swap(
    env: &UpdateEnv<'_>,
    state: &mut UpdateState,
    rolling: &Rolling<'_>,
) -> Result<UpdateReport> {
    let Rolling {
        tag,
        installed,
        now,
        downloaded,
        dir,
        chosen,
        parked_tasks,
        local,
    } = rolling;
    let tag = *tag;
    let now = *now;
    if let Err(reason) = smoke_copy(env, &chosen.file, dir, &downloaded.program) {
        return Ok(refused(tag, reason));
    }
    let held = state.last_failure.clone();
    state.last_failure = Some(StoredFailure {
        tag: local.installed_line.release(),
        kind: FailureKind::Deterministic,
        step: "rollback".to_owned(),
        attempts: 1,
        at: update::format_utc(now),
        error: format!(
            "rolled back to {} with the store copy {}; waits for a newer release",
            tag.tag(),
            super::super::slashed(&chosen.file)
        ),
    });
    state.save(env.home)?;
    let live = env.home.store_path();
    let restored = match store_backup::restore(&chosen.file, &live, u128::from(now)) {
        Ok(restored) => restored,
        Err(error) => {
            state.last_failure = held;
            state.save(env.home)?;
            return Ok(refused(tag, format!("{error:#}; nothing changed")));
        }
    };
    if let Err(error) = install_old(env, downloaded) {
        let back = match store_backup::put_back(&restored, &live) {
            Ok(()) => "the replaced store is back".to_owned(),
            Err(put) => format!(
                "putting the replaced store back failed too ({put:#}); it is {}",
                restored
                    .kept_as
                    .as_ref()
                    .map_or_else(String::new, |kept| super::super::slashed(kept))
            ),
        };
        state.last_failure = held;
        state.save(env.home)?;
        return Ok(refused(
            tag,
            format!("installing it failed: {error:#}; {back}"),
        ));
    }
    let kept_store = restored.kept_as.as_deref().map(super::super::slashed);
    let copy = super::super::slashed(&chosen.file);
    let event_error = kept_store.as_deref().and_then(|kept| {
        log_rolled_back(
            env,
            Path::new(kept),
            &serde_json::json!({
                "tag": tag.tag(),
                "from": installed,
                "copy": copy,
                "copy_schema": chosen.schema,
                "copy_age_s": chosen.age_s(now),
                "kept_store": kept,
            }),
        )
        .err()
        .map(|error| format!("{error:#}"))
    });
    state.result(
        now,
        format!(
            "rolled back to {}, replacing headwork {installed}, with the store copy {copy}",
            tag.tag()
        ),
    );
    state.save(env.home)?;
    Ok(UpdateReport::RolledBack(Box::new(Done {
        tag: tag.tag(),
        from: installed.clone(),
        to: text_of(&downloaded.line),
        copy,
        copy_schema: chosen.schema,
        copy_age_s: chosen.age_s(now),
        kept_store,
        parked_tasks: parked_tasks.clone(),
        handed_over: None,
        handover_error: None,
        event_error,
    })))
}

fn hand_over(env: &UpdateEnv<'_>, report: UpdateReport, from: &str) -> UpdateReport {
    let UpdateReport::RolledBack(mut done) = report else {
        return report;
    };
    let args = env.handover_args(vec![
        "update".to_owned(),
        "--after".to_owned(),
        from.to_owned(),
    ]);
    match env.builds.start(&env.installed(), &args) {
        Ok(started) => done.handed_over = Some(started),
        Err(error) => done.handover_error = Some(format!("{error:#}")),
    }
    UpdateReport::RolledBack(done)
}

fn install_old(env: &UpdateEnv<'_>, downloaded: &Downloaded) -> Result<()> {
    let builds = env.builds;
    let verify = |target: &Path| -> Result<()> {
        let printed = builds.version(target)?;
        if printed.starts_with("headwork ") {
            Ok(())
        } else {
            bail!("{} --version printed {printed:?}", target.display())
        }
    };
    install::install(&downloaded.program, env.install_dir, verify).map(drop)
}

fn log_rolled_back(env: &UpdateEnv<'_>, kept: &Path, data: &serde_json::Value) -> Result<()> {
    let store = Store::open(kept)?;
    store.append_event(env.actor, None, None, "update-rolled-back", data)?;
    Ok(())
}

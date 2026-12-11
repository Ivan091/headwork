//! `GET /api/machine` (`docs/dashboard.md`, section 8c), read only.
//!
//! What the dashboard's Machine panel shows beside its task and machine actions: the machine mode, the
//! newest park with the text of its resume summary, the asks the tick raised that wait on the user, each with its
//! options for the Answer buttons, and the live console.

use std::io::Read as _;
use std::path::{Component, Path};

use anyhow::{Context, Result};
use headwork_core::{MachineMode, Role};
use headwork_store::Store;
use serde::Serialize;

use super::park_lock;
use crate::home::Home;

/// The most of a resume summary the panel shows, in bytes.
pub const SUMMARY_MAX: u64 = 256 * 1024;

/// What `GET /api/machine` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineView {
    /// `normal`, `parking`, `parked` or `resuming`.
    pub mode: String,
    /// A park runs or is starting ([`super::park_lock::running`]); Park would be refused. A park started from `normal`
    /// shows here before its process begins it and the mode moves to `parking`.
    pub park_running: bool,
    /// Whether dispatch runs or is paused, with the count of what the pause holds back.
    pub dispatch: DispatchView,
    /// The newest park, when the machine was ever parked.
    pub park: Option<ParkView>,
    /// The asks the tick raised that wait on an answer, oldest first.
    pub asks: Vec<TickAsk>,
    /// The live consoles (`headwork console`), newest first; "Open console" focuses the newest, "New console" adds one.
    pub console: Vec<ConsoleView>,
    /// The live desks (`headwork desk`), newest first, each with Focus; "New desk" adds one.
    pub desk: Vec<ConsoleView>,
    /// The configured projects, for the New console and New desk picks.
    pub projects: Vec<String>,
}

/// A live console or desk, as the Machine panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConsoleView {
    /// Its session id.
    pub session: String,
    /// Its tab title: `console`, `console-2`, ...
    pub title: String,
    /// The project whose main checkout it runs in; none for `<home>/console/`.
    pub project: Option<String>,
    /// Seconds since it started.
    pub age_s: u64,
    /// The host surface it runs in; none for a console started with `--here` outside the host.
    pub surface: Option<String>,
}

/// The dispatch pause as the Machine panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DispatchView {
    /// Whether dispatch is paused.
    pub paused: bool,
    /// The pause line: since, by, the note.
    pub line: Option<String>,
    /// Queued tasks and go-marked items the pause holds back.
    pub waiting: headwork_store::DispatchWaiting,
}

/// One park and what its resume left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParkView {
    /// The park's id.
    pub id: i64,
    /// When it began.
    pub started_at: String,
    /// When its process stops waiting and forces what is left.
    pub deadline: String,
    /// The machine is `parking`, no live process holds `park.lock` and no park was started in the last
    /// [`super::park_lock::PARK_START_GRACE`]: the park's process died, and Park carries it on.
    pub stalled: bool,
    /// When everything was stopped.
    pub finished_at: Option<String>,
    /// When the resume finished.
    pub resumed_at: Option<String>,
    /// The resume's summary file (`recaps/park-<id>.md` under the home folder).
    pub summary: Option<String>,
    /// Its text, cut at [`SUMMARY_MAX`], when it is a Markdown file in the home's `recaps` folder and could be read.
    pub summary_text: Option<String>,
    /// The text was cut.
    pub summary_truncated: bool,
}

/// An ask the tick raised, such as keeping or deleting a closing task's worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TickAsk {
    /// Its id, for `POST /api/asks/<id>/answer`.
    pub id: i64,
    /// Its task, as `<project>-<slug>`.
    pub task: Option<String>,
    /// Its task's id.
    pub task_id: Option<i64>,
    /// Its topic, such as `worktree`.
    pub topic: Option<String>,
    /// The question.
    pub question: String,
    /// The options, in order; an answer names one by its number from 1 or its text.
    pub options: Vec<String>,
}

/// Reads the Machine panel from the store at `db`, read only, with the config of its home folder.
///
/// # Errors
///
/// Fails when the store cannot be read.
pub fn machine(db: &Path) -> Result<MachineView> {
    let store = Store::open_read_only(db)?;
    let root = db.parent().context("the store has no home folder")?;
    let home = Home::at(Some(root.to_path_buf()))?;
    let mode = store.machine_mode()?;
    let current = store.current_park()?;
    let park_running = park_lock::running(root)?;
    let stalled = current.is_some() && mode == MachineMode::Parking && !park_running;
    let park = current.map(|park| {
        let (summary_text, summary_truncated) = park
            .recap_path
            .as_deref()
            .and_then(|path| summary_text(&home.recaps_dir(), Path::new(path)))
            .map_or((None, false), |(text, cut)| (Some(text), cut));
        ParkView {
            id: park.id,
            started_at: park.started_at,
            deadline: park.deadline,
            stalled,
            finished_at: park.finished_at,
            resumed_at: park.resumed_at,
            summary: park.recap_path,
            summary_text,
            summary_truncated,
        }
    });
    let mut asks = Vec::new();
    for id in store.waiting_tick_asks()? {
        let Some(ask) = store.ask(id)? else {
            continue;
        };
        let task = ask.task.map(|task| store.task(task)).transpose()?;
        asks.push(TickAsk {
            id: id.0,
            task: task.as_ref().map(|task| task.name.to_string()),
            task_id: task.as_ref().map(|task| task.id.0),
            topic: ask.topic,
            question: ask.question,
            options: ask.options,
        });
    }
    let project_rows = store.projects()?;
    let live_views = |rows: Vec<headwork_store::SessionRow>| -> Result<Vec<ConsoleView>> {
        let mut views = Vec::new();
        for row in rows.into_iter().filter(super::console::launcher_alive) {
            let dir = store.session_dir(&row.id)?;
            views.push(ConsoleView {
                project: dir
                    .as_deref()
                    .and_then(|dir| super::console::project_of(&home, &project_rows, dir)),
                age_s: store.session_age_s(&row.id)?,
                title: row.rc_name,
                surface: row.host_surface,
                session: row.id,
            });
        }
        Ok(views)
    };
    let console = live_views(store.live_console_sessions()?)?;
    let desk = live_views(store.live_sessions_of(Role::Desk)?)?;
    let projects = project_rows
        .into_iter()
        .filter(|project| project.enabled)
        .map(|project| project.name.to_string())
        .collect();
    let dispatch = store.dispatch()?;
    let dispatch = DispatchView {
        paused: !dispatch.is_running(),
        line: dispatch.line(),
        waiting: store.dispatch_waiting()?,
    };
    Ok(MachineView {
        mode: mode.to_string(),
        park_running,
        dispatch,
        park,
        asks,
        console,
        desk,
        projects,
    })
}

/// The text of the summary at `path`, cut at [`SUMMARY_MAX`], and whether it was cut: only a `.md` file directly in
/// `recaps` (lexically, no `..`), never a path a request named. `None` when it is elsewhere or cannot be read.
fn summary_text(recaps: &Path, path: &Path) -> Option<(String, bool)> {
    let inside = path
        .parent()
        .is_some_and(|parent| same_path(parent, recaps))
        && path.extension().is_some_and(|ext| ext == "md")
        && path
            .components()
            .all(|part| !matches!(part, Component::ParentDir));
    if !inside {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(SUMMARY_MAX + 1).read_to_end(&mut bytes).ok()?;
    let cut = u64::try_from(bytes.len()).is_ok_and(|len| len > SUMMARY_MAX);
    if cut {
        bytes.truncate(usize::try_from(SUMMARY_MAX).ok()?);
    }
    Some((String::from_utf8_lossy(&bytes).into_owned(), cut))
}

/// Whether two paths name the same folder, with `/` and `\` alike and, on Windows, without regard to case.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        let text = text.trim_end_matches('/').to_owned();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    norm(a) == norm(b)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    #[test]
    fn a_summary_is_read_only_from_the_recaps_folder() {
        let dir = tempfile::tempdir().unwrap();
        let recaps = dir.path().join("recaps");
        std::fs::create_dir_all(&recaps).unwrap();
        let summary = recaps.join("7.md");
        std::fs::write(&summary, "# Resumed\n").unwrap();
        assert_eq!(
            summary_text(&recaps, &summary),
            Some(("# Resumed\n".to_owned(), false)),
            "a summary in recaps is read"
        );
        let outside = dir.path().join("7.md");
        std::fs::write(&outside, "x").unwrap();
        assert_eq!(
            summary_text(&recaps, &outside),
            None,
            "a file outside recaps is not read"
        );
        let text = recaps.join("7.txt");
        std::fs::write(&text, "x").unwrap();
        assert_eq!(summary_text(&recaps, &text), None, "only Markdown is read");
        let climbing = recaps.join("..").join("recaps").join("7.md");
        assert_eq!(
            summary_text(&recaps, &climbing),
            None,
            "a path with .. is not read"
        );
    }

    #[test]
    fn a_long_summary_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let recaps = dir.path().join("recaps");
        std::fs::create_dir_all(&recaps).unwrap();
        let summary = recaps.join("8.md");
        std::fs::write(&summary, "a".repeat(300 * 1024)).unwrap();
        let (text, cut) = summary_text(&recaps, &summary).unwrap();
        assert!(cut, "the summary was cut");
        assert_eq!(text.len(), 256 * 1024, "cut at the limit");
    }
}

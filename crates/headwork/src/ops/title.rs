//! The title of a worker's pane or tab: the shown name ([`shown_for_new`]) by default, from `[layout] title`.
//!
//! The host keeps a title set by headwork apart from the one a program sets by escape sequence, so Claude's own
//! title never replaces it. It is set when a pane opens (spawn and resume), re-asserted on every tick when it changed (the
//! last title given to each surface is kept in `titles.json`), and `headwork retitle` sets it for every session.
//!
//! A lead's part is a tab in its lead's workspace, whose title already names the task, so its tab follows
//! `[leads] part_title` instead (default `{part}`, the part's slug after its lead's).

use std::collections::BTreeMap;

use anyhow::Result;
use headwork_adapters::host::SurfaceId;
use headwork_core::backlog::derive_title;
use headwork_core::config::{EXPLORE_KIND, TitleFacts};
use headwork_core::lead::part_label;
use headwork_core::names::{ItemSession, item_session_name, shown_name};
use headwork_core::{REVIEW_KIND, TaskShape};
use headwork_store::{Store, Task, TaskId};
use serde::Serialize;

use super::analysis::Analyzer;
use super::{Env, effort};

/// A surface that was given its title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Retitled {
    /// `<project>-<slug>`.
    pub name: String,
    /// The surface.
    pub surface: String,
    /// The title it now has.
    pub title: String,
}

/// The title of a task's pane: `[layout] title`, or `[leads] part_title` for a lead's part.
///
/// # Errors
///
/// Fails when the store cannot read a part's lead.
pub fn title_of(store: &Store, env: &Env<'_>, task: &Task) -> Result<String> {
    let name = task.name.to_string();
    let shown = shown_of(store, task)?;
    let effort = effort::of_task(env.home, env.config, task);
    let role = role_of(task);
    let title = item_title_of(store, task.id.0)?;
    let facts = TitleFacts {
        name: &name,
        slug: task.slug().as_str(),
        shown: &shown,
        role,
        model: task.model.as_str(),
        effort: Some(effort.as_str()),
        title: &title,
    };
    Ok(match task.shape {
        TaskShape::Part { parent } => {
            let lead = store.task(parent)?;
            env.config.leads.title_for(
                part_label(task.slug().as_str(), lead.slug().as_str()),
                &facts,
            )
        }
        TaskShape::Lead | TaskShape::Plain => env.config.layout.title_for(&facts),
    })
}

/// The name a task shows: the Remote Control name its newest session started with, or, for a task with no session yet,
/// the one a spawn would give it ([`shown_for_new`]).
///
/// # Errors
///
/// Fails when the store cannot read the sessions or the live tasks.
pub fn shown_of(store: &Store, task: &Task) -> Result<String> {
    if let Some(session) = store.sessions_of_task(task.id)?.into_iter().next() {
        return Ok(session.rc_name);
    }
    shown_for_new(store, task)
}

/// The name a new session of `task` shows in the Claude app and its tab: its item's number and title
/// ([`item_session_name`]) when it works on one backlog item, a part on its lead's, else [`slug_shown`].
///
/// # Errors
///
/// Fails when the store cannot read the task's item, its lead or the live tasks.
pub fn shown_for_new(store: &Store, task: &Task) -> Result<String> {
    item_name(store, task)?.map_or_else(|| slug_shown(store, task), Ok)
}

fn item_name(store: &Store, task: &Task) -> Result<Option<String>> {
    let lead;
    let (owner, kind) = match task.shape {
        TaskShape::Part { parent } => {
            lead = store.task(parent)?;
            let part = part_label(task.slug().as_str(), lead.slug().as_str());
            let kind = if task.kind == REVIEW_KIND && part == "review" {
                ItemSession::Review
            } else {
                ItemSession::Part(part)
            };
            (parent, kind)
        }
        TaskShape::Lead | TaskShape::Plain => {
            let kind = if is_analysis(store, task)? {
                ItemSession::Analysis
            } else {
                ItemSession::Build
            };
            (task.id, kind)
        }
    };
    let Some(item) = store.task_items(owner.0)?.single() else {
        return Ok(None);
    };
    let row = store.backlog_item(item)?;
    let title = if row.title.trim().is_empty() {
        derive_title(&row.draft.text)
    } else {
        row.title
    };
    Ok(Some(item_session_name(item, kind, &title)))
}

/// Whether a task that is no part is named and shown as an analysis: it explores, and it is an item's analyzer
/// ([`Analyzer::of`]) or its item belongs to no epic.
///
/// # Errors
///
/// Fails when the store cannot read the task's item or its events.
pub(super) fn is_analysis(store: &Store, task: &Task) -> Result<bool> {
    if task.kind != EXPLORE_KIND {
        return Ok(false);
    }
    if Analyzer::of(store, task)?.is_some() {
        return Ok(true);
    }
    Ok(match store.task_items(task.id.0)?.single() {
        Some(item) => store.backlog_item(item)?.parent.is_none(),
        None => true,
    })
}

/// The slug a task shows ([`shown_name`]): what a task with no item is called, and the title of its own workspace when
/// each workspace is a Zellij session of its own.
///
/// # Errors
///
/// Fails when the store cannot read the live tasks.
pub fn slug_shown(store: &Store, task: &Task) -> Result<String> {
    let slug = task.slug().as_str();
    let live = store.live_projects_with_slug(slug)?;
    Ok(shown_name(
        task.project().as_str(),
        slug,
        live.iter().map(|project| (project.as_str(), slug)),
    ))
}

fn item_title_of(store: &Store, task: i64) -> Result<String> {
    Ok(match store.task_items(task)?.single() {
        Some(item) => store.backlog_item(item)?.title,
        None => String::new(),
    })
}

/// The kind of session a task is, for `{role}`: `reviewer` for a review part, else `lead`, `part` or `worker`.
#[must_use]
pub fn role_of(task: &Task) -> &'static str {
    if task.kind == REVIEW_KIND {
        return "reviewer";
    }
    match task.shape {
        TaskShape::Lead => "lead",
        TaskShape::Part { .. } => "part",
        TaskShape::Plain => "worker",
    }
}

/// The file in the headwork home that keeps the title headwork last gave each surface.
pub const CACHE_FILE: &str = "titles.json";

fn load_titles(env: &Env<'_>) -> BTreeMap<String, String> {
    std::fs::read_to_string(env.home.root().join(CACHE_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_titles(env: &Env<'_>, titles: &BTreeMap<String, String>) {
    if let Ok(text) = serde_json::to_string(titles) {
        drop(std::fs::write(env.home.root().join(CACHE_FILE), text));
    }
}

/// Gives a task's surface its title.
///
/// # Errors
///
/// Returns the host's or the store's failure.
pub fn set(store: &Store, env: &Env<'_>, task: &Task, surface: &SurfaceId) -> Result<String> {
    let title = title_of(store, env, task)?;
    env.host.rename_surface(surface, &title)?;
    let mut titles = load_titles(env);
    titles.insert(surface.as_str().to_owned(), title.clone());
    save_titles(env, &titles);
    Ok(title)
}

/// The tick's re-assertion of every live session's titles.
///
/// A surface keeps its title when headwork already gave it exactly that one, so a tick renames only what changed.
/// A surface that is no longer live is forgotten. A title the user changed by hand stays until `headwork retitle`
/// sets it again.
///
/// A task whose title cannot be worked out keeps its last one and is returned with its error; the others are still set.
///
/// # Errors
///
/// Fails when the store cannot list the surfaces; a surface the host refuses is left as it was.
pub fn reassert(store: &Store, env: &Env<'_>) -> Result<Vec<(TaskId, anyhow::Error)>> {
    let known = load_titles(env);
    let mut titles = BTreeMap::new();
    let mut failed = Vec::new();
    for (id, surface) in store.live_task_surfaces()? {
        let title = store
            .task(id)
            .map_err(anyhow::Error::from)
            .and_then(|task| title_of(store, env, &task));
        let title = match title {
            Ok(title) => title,
            Err(error) => {
                if let Some(last) = known.get(&surface) {
                    titles.insert(surface, last.clone());
                }
                failed.push((id, error));
                continue;
            }
        };
        let unchanged = known.get(&surface) == Some(&title);
        if unchanged
            || env
                .host
                .rename_surface(&SurfaceId(surface.clone()), &title)
                .is_ok()
        {
            titles.insert(surface, title);
        }
    }
    if titles != known {
        save_titles(env, &titles);
    }
    Ok(failed)
}

/// Gives the surface of every live session of a task, or of every task when `only` is `None`, its title.
///
/// # Errors
///
/// Fails when the store fails; a surface the host refuses is skipped and its name listed in the second answer.
pub fn retitle(
    store: &Store,
    env: &Env<'_>,
    only: Option<&Task>,
) -> Result<(Vec<Retitled>, Vec<String>)> {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for (id, surface) in store.live_task_surfaces()? {
        if only.is_some_and(|task| task.id != id) {
            continue;
        }
        let task = store.task(id)?;
        match set(store, env, &task, &SurfaceId(surface.clone())) {
            Ok(title) => done.push(Retitled {
                name: task.name.to_string(),
                surface,
                title,
            }),
            Err(error) => failed.push(format!("{}: {error:#}", task.name)),
        }
    }
    Ok((done, failed))
}

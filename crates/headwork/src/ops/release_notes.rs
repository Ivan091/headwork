//! The release notes (`docs/release-notes.md`): the Markdown of what a release delivered since the previous tag.
//!
//! They are written from the merged pull requests in the git range and, when a store is at hand, the backlog items they
//! delivered.
//!
//! The pull requests come from the first-parent history of the range (merge commits and squash commits); a pull request is
//! tied to an item through the store, and without the store through an `i<id>-`, `item-<id>-` or `e<epic>-<id>-` branch name. The
//! store only adds the item's title and its epic (a branch-found epic child is
//! grouped under `Epic #<epic>`), so the same range gives the same lines on a machine without one, such as the release
//! runner.

use headwork_adapters::spawn::Logged;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use headwork_core::backlog::derive_title;
use headwork_store::{DeliveredItem, Store};

const RECORD_END: char = '\u{1e}';
const FIELD_END: char = '\u{1f}';
const NO_EPIC: &str = "Other items";
const BREAKING_WORDS: [&str; 4] = ["remove", "removes", "retire", "retired"];

/// A pull request merged in the range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPr {
    /// The number.
    pub number: i64,
    /// The title the host gave it.
    pub title: String,
    /// Its head branch, when the merge commit names it.
    pub branch: Option<String>,
    /// Whether its title or commit message marks a breaking change.
    pub breaking: bool,
}

/// A migration file added in the range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedMigration {
    /// The path in the repository.
    pub path: String,
    /// The text that describes it: the note's `title`, or the store migration's name.
    pub label: String,
}

/// Everything the notes are written from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// The pull requests merged in the range, oldest first.
    pub prs: Vec<MergedPr>,
    /// The items those pull requests delivered, as the store knows them.
    pub items: Vec<DeliveredItem>,
    /// The store migrations added in the range.
    pub store_migrations: Vec<AddedMigration>,
    /// The migration notes added in the range.
    pub notes: Vec<AddedMigration>,
}

/// The item a branch names, and for an epic child its epic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchItem {
    /// The item id.
    pub item: i64,
    /// The epic id, for a branch named `e<epic>-<item>-<slug>`.
    pub epic: Option<i64>,
}

fn leading_number(text: &str) -> Option<(i64, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let number = text.get(..end)?.parse().ok()?;
    let rest = text.get(end..)?;
    Some((number, rest))
}

fn ends_name(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with('-')
}

/// The item (and epic) in a branch named `i<id>[-<slug>]` (or the older `item-<id>[-<slug>]`) or
/// `e<epic>-<id>[-<slug>]`, after the last `/`.
#[must_use]
pub fn branch_item(branch: &str) -> Option<BranchItem> {
    let name = branch.rsplit('/').next().unwrap_or(branch);
    if let Some(tail) = name
        .strip_prefix("item-")
        .or_else(|| name.strip_prefix('i'))
    {
        let (item, rest) = leading_number(tail)?;
        return ends_name(rest).then_some(BranchItem { item, epic: None });
    }
    let tail = name.strip_prefix('e')?;
    let (epic, rest) = leading_number(tail)?;
    let (item, rest) = leading_number(rest.strip_prefix('-')?)?;
    ends_name(rest).then_some(BranchItem {
        item,
        epic: Some(epic),
    })
}

/// Whether a title or commit body marks a breaking change or a retired feature.
#[must_use]
pub fn is_breaking(title: &str, body: &str) -> bool {
    let head = title.split_once(':').map_or("", |(kind, _)| kind);
    let bang = head.ends_with('!');
    let lower = title.to_lowercase();
    let words = lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| BREAKING_WORDS.contains(&word));
    bang || words || body.contains("BREAKING CHANGE")
}

fn short(text: &str) -> String {
    derive_title(text)
}

/// The Markdown of the notes.
#[must_use]
pub fn render(facts: &Facts) -> String {
    let mut groups: BTreeMap<String, Vec<(i64, String, Vec<i64>)>> = BTreeMap::new();
    let mut seen_prs: Vec<i64> = Vec::new();
    let mut by_item: BTreeMap<i64, (String, Option<String>, Vec<i64>)> = BTreeMap::new();
    for item in &facts.items {
        let entry = by_item.entry(item.id).or_insert_with(|| {
            let group = item
                .epic
                .as_deref()
                .or(item.section.as_deref())
                .map_or_else(|| NO_EPIC.to_owned(), short);
            (short(&item.title), Some(group), Vec::new())
        });
        if !entry.2.contains(&item.pr) {
            entry.2.push(item.pr);
        }
        seen_prs.push(item.pr);
    }
    for pr in &facts.prs {
        if seen_prs.contains(&pr.number) {
            continue;
        }
        if let Some(found) = pr.branch.as_deref().and_then(branch_item) {
            let entry = by_item.entry(found.item).or_insert_with(|| {
                (
                    pr.title.clone(),
                    found.epic.map(|epic| format!("Epic #{epic}")),
                    Vec::new(),
                )
            });
            entry.2.push(pr.number);
            seen_prs.push(pr.number);
        }
    }
    for (id, (title, group, prs)) in by_item {
        let group = group.unwrap_or_else(|| NO_EPIC.to_owned());
        groups.entry(group).or_default().push((id, title, prs));
    }

    let mut out = String::new();
    if !groups.is_empty() {
        out.push_str("## Delivered\n");
        let named = groups.iter().filter(|(name, _)| name.as_str() != NO_EPIC);
        let other = groups.iter().filter(|(name, _)| name.as_str() == NO_EPIC);
        for (name, items) in named.chain(other) {
            let _ = write!(out, "\n### {name}\n\n");
            for (id, title, prs) in items {
                let prs = prs
                    .iter()
                    .map(|n| format!("#{n}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = if prs.contains(',') { "PRs" } else { "PR" };
                let _ = writeln!(out, "- #{id} {title} ({label} {prs})");
            }
        }
    }
    if !facts.store_migrations.is_empty() || !facts.notes.is_empty() {
        section(&mut out, "Migrations");
        for migration in &facts.store_migrations {
            let _ = writeln!(out, "- store: {}", migration.label);
        }
        for note in &facts.notes {
            let _ = writeln!(out, "- {} (`{}`)", note.label, note.path);
        }
        if !facts.notes.is_empty() {
            out.push_str("\nRun `headwork migrate list` on each machine after updating.\n");
        }
    }
    let breaking: Vec<&MergedPr> = facts.prs.iter().filter(|pr| pr.breaking).collect();
    if !breaking.is_empty() {
        section(&mut out, "Breaking or retired");
        for pr in breaking {
            let _ = writeln!(out, "- {} (PR #{})", pr.title, pr.number);
        }
    }
    let rest: Vec<&MergedPr> = facts
        .prs
        .iter()
        .filter(|pr| !seen_prs.contains(&pr.number))
        .collect();
    if !rest.is_empty() {
        section(&mut out, "Pull requests without an item");
        for pr in rest {
            let _ = writeln!(out, "- {} (PR #{})", pr.title, pr.number);
        }
    }
    out
}

fn section(out: &mut String, name: &str) {
    if !out.is_empty() {
        out.push('\n');
    }
    let _ = writeln!(out, "## {name}\n");
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output_logged()
        .context("cannot run git")?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn pr_number_in(subject: &str) -> Option<(i64, bool)> {
    if let Some(rest) = subject.strip_prefix("Merge pull request #") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        return digits.parse().ok().map(|n| (n, true));
    }
    let open = subject.rfind("(#")?;
    let digits = subject.get(open + 2..)?.strip_suffix(')')?;
    digits.parse().ok().map(|n| (n, false))
}

/// The pull requests merged between `from` (exclusive) and `to` (inclusive), oldest first.
///
/// # Errors
///
/// Fails when git cannot read the range.
pub fn merged_prs(dir: &Path, from: &str, to: &str) -> Result<Vec<MergedPr>> {
    let range = format!("{from}..{to}");
    let format = format!("--format=%s{FIELD_END}%b{RECORD_END}");
    let log = git(
        dir,
        &["log", "--first-parent", "--reverse", &format, &range],
    )?;
    let mut prs = Vec::new();
    for record in log.split(RECORD_END) {
        let Some((subject, body)) = record.trim_start().split_once(FIELD_END) else {
            continue;
        };
        let Some((number, merge)) = pr_number_in(subject) else {
            continue;
        };
        let (title, branch) = if merge {
            let title = body
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or(subject)
                .trim();
            let branch = subject.split(" from ").nth(1).map(|b| b.trim().to_owned());
            (title.to_owned(), branch)
        } else {
            let end = subject.rfind(" (#").unwrap_or(subject.len());
            (subject.get(..end).unwrap_or(subject).to_owned(), None)
        };
        let breaking = is_breaking(&title, body);
        prs.push(MergedPr {
            number,
            title,
            branch,
            breaking,
        });
    }
    Ok(prs)
}

fn note_title(dir: &Path, to: &str, path: &str) -> Option<String> {
    let text = git(dir, &["show", &format!("{to}:{path}")]).ok()?;
    let table: toml::Table = text.parse().ok()?;
    table.get("title")?.as_str().map(str::to_owned)
}

/// The migrations added between `from` and `to`: store migrations by number and name, and the notes under `migrations/`.
///
/// # Errors
///
/// Fails when git cannot read the range.
pub fn added_migrations(
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<(Vec<AddedMigration>, Vec<AddedMigration>)> {
    let added = git(
        dir,
        &[
            "diff",
            "--name-only",
            "--diff-filter=A",
            from,
            to,
            "--",
            "crates/store/migrations/*.sql",
            "migrations/*.toml",
        ],
    )?;
    let mut store = Vec::new();
    let mut notes = Vec::new();
    for path in added.lines().map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(name) = path.strip_prefix("crates/store/migrations/") {
            let stem = name.trim_end_matches(".sql");
            let (number, words) = stem.split_once('_').unwrap_or((stem, ""));
            store.push(AddedMigration {
                path: path.to_owned(),
                label: format!("{number} {}", words.replace('_', " ")),
            });
        } else {
            let label = note_title(dir, to, path).unwrap_or_else(|| path.to_owned());
            notes.push(AddedMigration {
                path: path.to_owned(),
                label,
            });
        }
    }
    Ok((store, notes))
}

/// The repository (`owner/name`) of the `origin` remote, empty when there is none.
#[must_use]
pub fn origin_repo(dir: &Path) -> String {
    let url = git(dir, &["remote", "get-url", "origin"]).unwrap_or_default();
    let url = url.trim().trim_end_matches(".git");
    let tail = url.rsplit([':', '/']).take(2).collect::<Vec<_>>();
    match tail.as_slice() {
        [name, owner] => format!("{owner}/{name}"),
        _ => String::new(),
    }
}

/// The notes for the range `from..to` in the repository at `dir`, with items from `store` when there is one.
///
/// # Errors
///
/// Fails when git cannot read the range or the store cannot be read.
pub fn notes(dir: &Path, from: &str, to: &str, store: Option<&Store>) -> Result<String> {
    let prs = merged_prs(dir, from, to)?;
    let numbers: Vec<i64> = prs.iter().map(|pr| pr.number).collect();
    let items = match store {
        Some(store) => store.delivered_items(&origin_repo(dir), &numbers)?,
        None => Vec::new(),
    };
    let (store_migrations, notes) = added_migrations(dir, from, to)?;
    Ok(render(&Facts {
        prs,
        items,
        store_migrations,
        notes,
    }))
}

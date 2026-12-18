//! `headwork numbers`: the figures that show what headwork's leverage is, per project and ISO week (`docs/numbers.md`).
//!
//! Every figure is counted from the store's events, except the estimates, which price the usage rows the transcripts
//! filled.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use headwork_core::UsageGroup;
use headwork_core::numbers::{Day, ItemFact, ItemFigures, mondays};
use headwork_core::stalls::stalls_of;
use headwork_core::usage::{Estimate, OPUS_PREFIX, UsageConfig, percent};
use headwork_store::{ByModel, Loss, Store, TaskId, UsageQuery};
use serde::Serialize;

/// Where the baseline starts: the first day the numbers are read from when `--since` is not given.
pub const BASELINE_SINCE: &str = "2026-11-14";

/// The usage role of sessions headwork did not start.
const UNMANAGED_ROLE: &str = "unmanaged";

/// The usage role of a plain worker session, whose subagents the Opus share is read for.
const WORKER_ROLE: &str = "worker";

/// The usage roles of the sessions that work tasks: plain workers, leads and their parts.
const TASK_ROLES: [&str; 3] = ["worker", "lead", "part"];

/// Spend in one window, from the usage rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Spend {
    /// Everything every session spent, millionths of a dollar.
    pub total_micros: u64,
    /// What sessions headwork did not start spent.
    pub unmanaged_micros: u64,
    /// The share they spent, percent; none when nothing was spent.
    pub unmanaged_pct: Option<u64>,
    /// What the subagents of worker sessions spent.
    pub worker_subagent_micros: u64,
    /// The share of that spent on Opus models, percent; none when they spent nothing.
    pub worker_subagent_opus_pct: Option<u64>,
    /// What the subagents of every task session (worker, lead and part roles) spent.
    pub task_subagent_micros: u64,
    /// The share of that spent on Opus models, percent; none when they spent nothing.
    pub task_subagent_opus_pct: Option<u64>,
}

/// One project's figures in one week.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectWeek {
    /// The project.
    pub project: String,
    /// Merged items, touches, asks and their estimate.
    #[serde(flatten)]
    pub items: ItemFigures,
    /// Quiet gaps of 30 minutes or more with work open, that ended this week.
    pub quiet_gaps: u64,
    /// Hours they add up to.
    pub quiet_hours: f64,
    /// Tasks that lost their process.
    pub lost_tasks: u64,
    /// Sessions that were lost.
    pub lost_sessions: u64,
}

/// One ISO week.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Week {
    /// `2026-W50`.
    pub week: String,
    /// Its Monday, UTC.
    pub monday: String,
    /// The week has not ended, or its first days are before the start of the window.
    pub partial: bool,
    /// Spend over the week's seven days, all projects together.
    pub spend: Spend,
    /// One line per project that had anything in the week.
    pub projects: Vec<ProjectWeek>,
}

/// What `headwork numbers` prints.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NumbersReport {
    /// The Monday the first week starts on.
    pub since: String,
    /// The weeks, oldest first.
    pub weeks: Vec<Week>,
    /// Spend over the last 7 days up to now: the 3-month number (`docs/numbers.md`, figure e).
    pub last_7_days: Spend,
    /// Models that spent tokens and have no price.
    pub unpriced: Vec<String>,
}

#[derive(Default)]
struct Cell {
    items: Vec<ItemFact>,
    gaps: u64,
    seconds: i64,
    lost_tasks: u64,
    lost_sessions: u64,
}

fn micros_of(prices: &UsageConfig, models: &ByModel, keep: impl Fn(&str) -> bool) -> u64 {
    prices
        .estimate(
            models
                .iter()
                .filter(|(model, _)| keep(model))
                .map(|(model, tokens)| (model.as_str(), tokens)),
        )
        .micros
}

fn spend_of(
    store: &Store,
    prices: &UsageConfig,
    from: Option<&str>,
    until: Option<&str>,
) -> Result<Spend> {
    let roles = store.usage_delegation_until(
        &UsageQuery {
            by: UsageGroup::Delegation,
            since: from.map(str::to_owned),
            tasks: None,
            unmanaged: false,
        },
        until,
    )?;
    let mut spend = Spend::default();
    let (mut worker_opus, mut task_opus) = (0_u64, 0_u64);
    for role in &roles {
        let sub = micros_of(prices, &role.sub.models, |_| true);
        let opus = micros_of(prices, &role.sub.models, |model| {
            model.starts_with(OPUS_PREFIX)
        });
        spend.total_micros = spend
            .total_micros
            .saturating_add(micros_of(prices, &role.main.models, |_| true))
            .saturating_add(sub);
        if role.role == UNMANAGED_ROLE {
            spend.unmanaged_micros = spend
                .unmanaged_micros
                .saturating_add(micros_of(prices, &role.main.models, |_| true))
                .saturating_add(sub);
        }
        if role.role == WORKER_ROLE {
            spend.worker_subagent_micros = spend.worker_subagent_micros.saturating_add(sub);
            worker_opus = worker_opus.saturating_add(opus);
        }
        if TASK_ROLES.contains(&role.role.as_str()) {
            spend.task_subagent_micros = spend.task_subagent_micros.saturating_add(sub);
            task_opus = task_opus.saturating_add(opus);
        }
    }
    spend.unmanaged_pct = percent(spend.unmanaged_micros, spend.total_micros);
    spend.worker_subagent_opus_pct = percent(worker_opus, spend.worker_subagent_micros);
    spend.task_subagent_opus_pct = percent(task_opus, spend.task_subagent_micros);
    Ok(spend)
}

fn item_estimates(
    store: &Store,
    prices: &UsageConfig,
    unpriced: &mut BTreeSet<String>,
) -> Result<BTreeMap<i64, u64>> {
    let tokens = store.usage_task_tokens()?;
    let mut tasks: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for (item, task) in store.task_item_links()? {
        tasks.entry(item).or_default().insert(task);
    }
    let mut estimates = BTreeMap::new();
    for (item, linked) in tasks {
        let mut by_model = ByModel::new();
        for task in linked {
            for (model, spent) in tokens.tree(TaskId(task)) {
                *by_model.entry(model).or_default() += spent;
            }
        }
        let estimate: Estimate = prices.estimate(
            by_model
                .iter()
                .map(|(model, spent)| (model.as_str(), spent)),
        );
        unpriced.extend(estimate.unpriced.iter().cloned());
        estimates.insert(item, estimate.micros);
    }
    Ok(estimates)
}

fn project_of<'a>(task: &str, projects: &'a [String]) -> Option<&'a str> {
    projects
        .iter()
        .filter(|name| {
            task.strip_prefix(name.as_str())
                .is_some_and(|rest| rest.starts_with('-'))
        })
        .max_by_key(|name| name.len())
        .map(String::as_str)
}

fn count_losses(cells: &mut BTreeMap<(String, String), Cell>, losses: &[Loss], sessions: bool) {
    for loss in losses {
        let cell = cells
            .entry((loss.week.clone(), loss.project.clone()))
            .or_default();
        if sessions {
            cell.lost_sessions += 1;
        } else {
            cell.lost_tasks += 1;
        }
    }
}

/// Counts the figures from `since` (default [`BASELINE_SINCE`]), snapped back to the Monday of its week.
///
/// # Errors
///
/// Fails when `since` is not a time or the store cannot be read.
pub fn report(store: &Store, prices: &UsageConfig, since: Option<&str>) -> Result<NumbersReport> {
    let instant = super::instant(store, since.unwrap_or(BASELINE_SINCE))?;
    let first = Day::parse(&instant).context("cannot read the start of the window")?;
    let now = store.instant_ago(0)?;
    let today = Day::parse(&now).context("cannot read the time now")?;
    let start = first.monday();
    let from = start.instant();
    let from_epoch = store
        .epoch_of(&from)?
        .context("cannot read the start of the window")?;
    let projects: Vec<String> = store
        .projects()?
        .into_iter()
        .map(|row| row.name.to_string())
        .collect();
    let mut unpriced = BTreeSet::new();
    let estimates = item_estimates(store, prices, &mut unpriced)?;

    let mut cells: BTreeMap<(String, String), Cell> = BTreeMap::new();
    for merged in store.merged_items(&from)? {
        let micros = estimates.get(&merged.item).copied().unwrap_or(0);
        cells
            .entry((merged.week.clone(), merged.project.clone()))
            .or_default()
            .items
            .push(ItemFact {
                touches: merged.touches(),
                asks: merged.asks,
                micros,
            });
    }
    for trace in store.stall_traces()? {
        for stall in stalls_of(&trace, from_epoch, i64::MAX) {
            let Some(project) = project_of(&stall.task, &projects) else {
                continue;
            };
            let week = Day::of_epoch(stall.to).monday().text();
            let cell = cells.entry((week, project.to_owned())).or_default();
            cell.gaps += 1;
            cell.seconds += stall.seconds();
        }
    }
    count_losses(&mut cells, &store.lost_tasks(&from)?, false);
    count_losses(&mut cells, &store.lost_sessions(&from)?, true);

    let mut weeks = Vec::new();
    for monday in mondays(start, today) {
        let day = Day::parse(&monday).context("a week without a Monday")?;
        let until = day.plus(7).instant();
        let spend = spend_of(store, prices, Some(&day.instant()), Some(&until))?;
        let projects = cells
            .iter()
            .filter(|((week, _), _)| *week == monday)
            .map(|((_, project), cell)| ProjectWeek {
                project: project.clone(),
                items: ItemFigures::of(&cell.items),
                quiet_gaps: cell.gaps,
                quiet_hours: hours(cell.seconds),
                lost_tasks: cell.lost_tasks,
                lost_sessions: cell.lost_sessions,
            })
            .collect();
        weeks.push(Week {
            week: day.iso_week(),
            partial: (day == start && first != start) || day.plus(6) >= today,
            monday,
            spend,
            projects,
        });
    }
    let week_ago = store.instant_ago(7 * 86_400)?;
    Ok(NumbersReport {
        since: from,
        weeks,
        last_7_days: spend_of(store, prices, Some(&week_ago), None)?,
        unpriced: unpriced.into_iter().collect(),
    })
}

fn hours(seconds: i64) -> f64 {
    let tenths = u32::try_from(seconds.max(0) / 360).unwrap_or(u32::MAX);
    f64::from(tenths) / 10.0
}

fn dollars(micros: u64) -> String {
    let cents = micros.saturating_add(5000) / 10_000;
    format!("${}.{:02}", cents / 100, cents % 100)
}

fn pct(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value}%"))
}

fn ratio(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.2}"))
}

fn spend_line(spend: &Spend) -> String {
    format!(
        "unmanaged sessions {} of {} ({}); Opus share of subagent cost: worker role {} (of {}), all task sessions {} (of {})",
        dollars(spend.unmanaged_micros),
        dollars(spend.total_micros),
        pct(spend.unmanaged_pct),
        pct(spend.worker_subagent_opus_pct),
        dollars(spend.worker_subagent_micros),
        pct(spend.task_subagent_opus_pct),
        dollars(spend.task_subagent_micros),
    )
}

/// One week as a Markdown section, for the terminal and for the ticket output.
#[must_use]
pub fn week_markdown(week: &Week) -> String {
    let mut text = format!(
        "## {} (from Monday {}){}\n\n",
        week.week,
        week.monday,
        if week.partial { ", partial" } else { "" }
    );
    if week.projects.is_empty() {
        text.push_str("Nothing merged, quiet or lost.\n\n");
    } else {
        text.push_str(
            "| project | merged | untouched | touches/item | asks/item | quiet h | lost tasks | lost sessions | $/item |\n\
             |---|---|---|---|---|---|---|---|---|\n",
        );
        for project in &week.projects {
            let _ = writeln!(
                text,
                "| {} | {} | {} of {} ({}) | {} | {} | {:.1} ({} gaps) | {} | {} | {} |",
                project.project,
                project.items.merged,
                project.items.untouched,
                project.items.merged,
                pct(project.items.untouched_pct),
                ratio(project.items.touches_per_item),
                ratio(project.items.asks_per_item),
                project.quiet_hours,
                project.quiet_gaps,
                project.lost_tasks,
                project.lost_sessions,
                project
                    .items
                    .micros_per_item
                    .map_or_else(|| "-".to_owned(), dollars),
            );
        }
        text.push('\n');
    }
    let _ = writeln!(text, "Spend: {}.\n", spend_line(&week.spend));
    text
}

/// The whole report as text.
#[must_use]
pub fn markdown(report: &NumbersReport) -> String {
    let mut text = format!("# headwork numbers since {}\n\n", report.since);
    for week in &report.weeks {
        text.push_str(&week_markdown(week));
    }
    let _ = writeln!(text, "Last 7 days: {}.", spend_line(&report.last_7_days));
    if !report.unpriced.is_empty() {
        let _ = writeln!(
            text,
            "\nModels without a price, left out of every estimate: {}.",
            report.unpriced.join(", ")
        );
    }
    text
}

/// The last week that has ended, for the ticket output.
///
/// # Errors
///
/// Fails when the report holds no finished week.
pub fn last_finished(report: &NumbersReport) -> Result<&Week> {
    match report.weeks.iter().rev().find(|week| !week.partial) {
        Some(week) => Ok(week),
        None => bail!("no week in the window has ended yet; give `--since` an earlier date"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_belongs_to_its_longest_project_name() {
        let projects = vec!["me".to_owned(), "me-sim".to_owned(), "headwork".to_owned()];
        assert_eq!(
            project_of("me-sim-car-fix", &projects),
            Some("me-sim"),
            "longest"
        );
        assert_eq!(
            project_of("headwork-e842-x", &projects),
            Some("headwork"),
            "plain"
        );
        assert_eq!(
            project_of("headworks-x", &projects),
            None,
            "no dash after the name"
        );
    }

    #[test]
    fn hours_and_dollars_round() {
        assert!(
            (hours(5400) - 1.5).abs() < f64::EPSILON,
            "an hour and a half"
        );
        assert_eq!(dollars(2_084_000), "$2.08", "cents");
        assert_eq!(pct(Some(12)), "12%", "a share");
        assert_eq!(pct(None), "-", "no share");
    }
}

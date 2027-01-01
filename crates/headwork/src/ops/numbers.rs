//! `headwork numbers`: the figures that show what headwork's leverage is, per project and ISO week (`docs/numbers.md`).
//!
//! Every figure is counted from the store's events, except the estimates, which price the usage rows the transcripts
//! filled.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use headwork_adapters::git::number_of_url;
use headwork_adapters::notes::NoteRepo;
use headwork_core::UsageGroup;
use headwork_core::numbers::{
    CommitFact, CycleFact, Day, ItemFact, ItemFigures, LARGE_SHOW_CHARS, LoopFigures, PassFact,
    TickFigures, loop_figures, mondays, reverted_pull_requests,
};
use headwork_core::stalls::stalls_of;
use headwork_core::usage::{Estimate, OPUS_PREFIX, UsageConfig, percent};
use headwork_store::{
    ByModel, LongWait, Loss, RoleDelegation, Store, TaskId, ToolCounts, UsageQuery,
};
use serde::Serialize;
use std::path::Path;

use super::Env;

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
    /// Waits over 30 minutes in `interrupted`, `failed`, `closing` or `spawning` that began this week.
    pub long_waits: u64,
    /// Those with an ask of the task raised while they lasted.
    pub long_waits_asked: u64,
    /// What the project's improvement loops did.
    #[serde(flatten)]
    pub loops: LoopFigures,
}

/// What agents did with the item and board tools in one window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AgentTools {
    /// Item and board tool calls.
    pub calls: u64,
    /// The share that failed, percent; none without calls.
    pub failed_pct: Option<u64>,
    /// `item_output_add` calls.
    pub output_adds: u64,
    /// The share refused, percent; none without calls.
    pub outputs_refused_pct: Option<u64>,
    /// `item_show` calls that answered.
    pub shows: u64,
    /// The share over [`LARGE_SHOW_CHARS`] characters, percent; none without calls.
    pub large_shows_pct: Option<u64>,
    /// Commands of managed sessions that read ticket tables from `state.db`.
    pub db_reads: u64,
}

impl AgentTools {
    fn of(counts: ToolCounts) -> Self {
        Self {
            calls: counts.calls,
            failed_pct: percent(counts.failed, counts.calls),
            output_adds: counts.output_adds,
            outputs_refused_pct: percent(counts.outputs_refused, counts.output_adds),
            shows: counts.shows,
            large_shows_pct: percent(counts.large_shows, counts.shows),
            db_reads: counts.db_reads,
        }
    }

    fn line(&self) -> String {
        format!(
            "item calls {} ({} failed); item_output_add {} ({} refused); item_show {} ({} over 20k); ticket tables read \
             from state.db {}",
            self.calls,
            pct(self.failed_pct),
            self.output_adds,
            pct(self.outputs_refused_pct),
            self.shows,
            pct(self.large_shows_pct),
            self.db_reads,
        )
    }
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
    /// What the tick cost over the week's recorded full passes, the whole machine.
    pub tick: TickFigures,
    /// Agents' use of the item and board tools, all projects together.
    pub tools: AgentTools,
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
    /// Agents' use of the item and board tools over the last 21 days up to now.
    pub last_21_days: AgentTools,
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
    long_waits: u64,
    long_waits_asked: u64,
    loops: LoopFigures,
}

/// The pull requests the default branch of the checkout at `main` took back since `since`; none when git cannot say.
fn reverts_in(main: &str, since: &str) -> Option<Vec<(i64, i64)>> {
    let checkout = NoteRepo::new(main);
    let reference = checkout.default_ref().ok()?;
    let commits: Vec<CommitFact> = checkout
        .merges_and_reverts(&reference, since)
        .ok()?
        .into_iter()
        .map(|(sha, at, message)| CommitFact { sha, at, message })
        .collect();
    Some(reverted_pull_requests(&commits))
}

/// Fills the loop figures of `cells`, reading the commits of each project that has a loop's change since `since`.
fn count_loops(
    store: &Store,
    cells: &mut BTreeMap<(String, String), Cell>,
    since: &str,
) -> Result<()> {
    let first_week = Day::parse(since)
        .context("cannot read the start of the window")?
        .text();
    let mut by_project: BTreeMap<String, Vec<CycleFact>> = BTreeMap::new();
    for cycle in store.ended_loop_cycles()? {
        by_project
            .entry(cycle.project)
            .or_default()
            .push(CycleFact {
                item: cycle.item,
                week: cycle.week,
                ended: cycle.ended,
                outcome: cycle.outcome.parse()?,
                pr_number: cycle.pr_url.as_deref().and_then(number_of_url),
                pr_url: cycle.pr_url,
                touched: cycle.touched,
            });
    }
    let mains = store.projects()?;
    for (project, cycles) in by_project {
        let reverts = if cycles.iter().any(|cycle| cycle.pr_number.is_some()) {
            mains
                .iter()
                .find(|row| row.name.to_string() == project)
                .and_then(|row| reverts_in(&row.main_path, since))
        } else {
            Some(Vec::new())
        };
        for (week, figures) in loop_figures(&cycles, reverts.as_deref()) {
            if week.as_str() >= first_week.as_str() {
                cells.entry((week, project.clone())).or_default().loops = figures;
            }
        }
    }
    Ok(())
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
    Ok(spend_from(&roles, prices))
}

/// Sums the roles' estimates into a [`Spend`].
#[must_use]
pub fn spend_from(roles: &[RoleDelegation], prices: &UsageConfig) -> Spend {
    let mut spend = Spend::default();
    let (mut worker_opus, mut task_opus) = (0_u64, 0_u64);
    for role in roles {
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
    spend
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

fn count_waits(cells: &mut BTreeMap<(String, String), Cell>, waits: Vec<LongWait>) {
    for wait in waits {
        let cell = cells.entry((wait.week, wait.project)).or_default();
        cell.long_waits += 1;
        cell.long_waits_asked += u64::from(wait.asked);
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
    count_waits(&mut cells, store.long_waits(&from, &now)?);

    count_loops(store, &mut cells, &from)?;

    let mut passes: BTreeMap<String, Vec<PassFact>> = BTreeMap::new();
    for pass in store.tick_passes(&from)? {
        passes.entry(pass.week).or_default().push(PassFact {
            spawns: pass.spawns,
            ms: pass.ms,
            hour: pass.hour,
        });
    }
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
                long_waits: cell.long_waits,
                long_waits_asked: cell.long_waits_asked,
                loops: cell.loops,
            })
            .collect();
        weeks.push(Week {
            week: day.iso_week(),
            partial: is_partial(day, start, first, today),
            tick: TickFigures::of(passes.get(&monday).map_or(&[][..], Vec::as_slice)),
            tools: AgentTools::of(store.tool_counts(
                &day.instant(),
                Some(&until),
                LARGE_SHOW_CHARS,
            )?),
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
        last_21_days: AgentTools::of(store.tool_counts(
            &store.instant_ago(21 * 86_400)?,
            None,
            LARGE_SHOW_CHARS,
        )?),
        unpriced: unpriced.into_iter().collect(),
    })
}

/// Whether the week starting `monday` is cut short: the window starts inside it (`first` is not the `start` Monday), or
/// its Sunday is not over before `today`.
#[must_use]
pub fn is_partial(monday: Day, start: Day, first: Day, today: Day) -> bool {
    (monday == start && first != start) || monday.plus(6) >= today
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

fn tick_line(tick: &TickFigures) -> String {
    let figure =
        |value: Option<u64>| value.map_or_else(|| "-".to_owned(), |value| value.to_string());
    format!(
        "median full pass {} spawns, {} ms; {} ms per hour the tick ran",
        figure(tick.tick_full_spawns),
        figure(tick.tick_full_ms),
        figure(tick.tick_ms_per_hour),
    )
}

/// The loop figures of the projects that had a cycle or a merged change; nothing when none did.
fn loop_table(text: &mut String, projects: &[ProjectWeek]) {
    let mut rows = projects
        .iter()
        .filter(|project| project.loops.loop_cycles > 0)
        .peekable();
    if rows.peek().is_none() {
        return;
    }
    text.push_str(
        "| loops of | cycles | merged | untouched | failed | reverted in 30d |\n|---|---|---|---|---|---|\n",
    );
    for project in rows {
        let loops = project.loops;
        let _ = writeln!(
            text,
            "| {} | {} | {} | {} | {} | {} |",
            project.project,
            loops.loop_cycles,
            loops.loop_merged,
            loops.loop_untouched,
            loops.loop_failed,
            loops
                .loop_reverted_30d
                .map_or_else(|| "-".to_owned(), |count| count.to_string()),
        );
    }
    text.push('\n');
}

/// [`report`], reading the transcripts under `claude_dir` changed since the last read first when `read`.
///
/// # Errors
///
/// As [`usage::ingest`](super::usage::ingest) and [`report`].
pub fn read_and_report(
    store: &mut Store,
    claude_dir: &Path,
    prices: &UsageConfig,
    since: Option<&str>,
    read: bool,
) -> Result<NumbersReport> {
    if read {
        super::usage::ingest(store, &super::usage::transcripts(claude_dir), false)?;
    }
    report(store, prices, since)
}

/// Stores the last finished week of `report` as a note output on the backlog item `item`, titled with this machine's
/// name, and says so.
///
/// # Errors
///
/// Fails when no week finished, or when the output is refused.
pub fn record(
    store: &mut Store,
    env: &Env<'_>,
    report: &NumbersReport,
    item: i64,
) -> Result<String> {
    let week = last_finished(report)?;
    let machine = env.config.machine.name.as_deref().unwrap_or("this machine");
    let title = format!("Weekly numbers {} on {machine}", week.week);
    let body = week_markdown(week);
    let meta = serde_json::json!({ "machine": machine, "week": week });
    let added = super::outputs::add(
        store,
        env,
        &super::outputs::OutputRequest {
            item_id: item,
            task_id: None,
            kind: headwork_core::backlog::OutputKind::Note,
            title: &title,
            body: Some(&body),
            path: None,
            url: None,
            meta: Some(&meta),
            created_by: env.actor.as_str(),
            replaces: headwork_store::Replaces::SameTitle,
        },
    )?;
    Ok(format!(
        "stored output {} `{title}` on #{item}",
        added.output.id
    ))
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
        text.push_str("Nothing merged, quiet, lost or waiting.\n\n");
    } else {
        text.push_str(
            "| project | merged | untouched | touches/item | asks/item | quiet h | lost tasks | lost sessions | long waits | $/item |\n\
             |---|---|---|---|---|---|---|---|---|---|\n",
        );
        for project in &week.projects {
            let _ = writeln!(
                text,
                "| {} | {} | {} of {} ({}) | {} | {} | {:.1} ({} gaps) | {} | {} | {} | {} |",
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
                project.long_waits,
                project
                    .items
                    .micros_per_item
                    .map_or_else(|| "-".to_owned(), dollars),
            );
        }
        text.push('\n');
        loop_table(&mut text, &week.projects);
    }
    let _ = writeln!(text, "Spend: {}.\n", spend_line(&week.spend));
    let _ = writeln!(text, "Tick: {}.\n", tick_line(&week.tick));
    let _ = writeln!(text, "Agent tools: {}.\n", week.tools.line());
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
    let _ = writeln!(
        text,
        "Agent tools, last 21 days: {}.",
        report.last_21_days.line()
    );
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
#[expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use headwork_core::usage::Tokens;
    use headwork_store::UsageTotal;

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

    fn role(name: &str, main: &[(&str, u64)], sub: &[(&str, u64)]) -> RoleDelegation {
        let total = |key: &str, models: &[(&str, u64)]| {
            let mut total = UsageTotal::named(key);
            for (model, output) in models {
                let tokens = Tokens {
                    output: *output,
                    ..Tokens::default()
                };
                total.tokens += tokens;
                *total.models.entry((*model).to_owned()).or_default() += tokens;
            }
            total
        };
        RoleDelegation {
            role: name.to_owned(),
            main: total(name, main),
            sub: total(name, sub),
            contexts: Vec::new(),
        }
    }

    #[test]
    fn spend_splits_unmanaged_and_reads_opus_from_the_subagents_only() {
        let prices = UsageConfig::default();
        let opus = "claude-opus-5-5";
        let sonnet = "claude-sonnet-5-5";
        let one = prices
            .estimate([(
                opus,
                &Tokens {
                    output: 1_000_000,
                    ..Tokens::default()
                },
            )])
            .micros;
        assert!(one > 0, "the built-in price table knows the Opus model");
        let roles = [
            role("unmanaged", &[(opus, 1_000_000)], &[]),
            role(
                "worker",
                &[(opus, 1_000_000)],
                &[(opus, 1_000_000), (sonnet, 1_000_000)],
            ),
            role("part", &[], &[(opus, 1_000_000)]),
            role("lead", &[], &[(sonnet, 1_000_000)]),
            role("orchestrator", &[], &[(opus, 1_000_000)]),
        ];
        let spend = spend_from(&roles, &prices);
        let sonnet_one = prices
            .estimate([(
                sonnet,
                &Tokens {
                    output: 1_000_000,
                    ..Tokens::default()
                },
            )])
            .micros;
        assert_eq!(spend.unmanaged_micros, one, "only the unmanaged role");
        assert_eq!(
            spend.total_micros,
            one * 5 + sonnet_one * 2,
            "every role, main and subagents"
        );
        assert_eq!(
            spend.worker_subagent_micros,
            one + sonnet_one,
            "the worker's subagents only"
        );
        assert_eq!(
            spend.worker_subagent_opus_pct,
            percent(one, one + sonnet_one),
            "Opus of the worker's subagents, not of its main session"
        );
        assert_eq!(
            spend.task_subagent_micros,
            one * 2 + sonnet_one * 2,
            "worker, lead and part; not the orchestrator"
        );
        assert_eq!(
            spend.task_subagent_opus_pct,
            percent(one * 2, one * 2 + sonnet_one * 2),
            "part counts"
        );
        assert_eq!(spend_from(&[], &prices), Spend::default(), "nothing spent");
    }

    #[test]
    fn a_week_with_recorded_passes_shows_the_tick_figures_and_one_without_shows_none() {
        let store = Store::open_in_memory().expect("a store");
        let empty = report(&store, &UsageConfig::default(), None).expect("a report");
        let last = empty.weeks.last().expect("a week");
        assert_eq!(last.tick, TickFigures::default(), "no pass, no figure");
        let json = serde_json::to_value(last).expect("json");
        for key in ["tick_full_spawns", "tick_full_ms", "tick_ms_per_hour"] {
            assert!(json["tick"][key].is_null(), "{key} is null");
        }
        store
            .record_tick_pass_at("2026-12-14T10:05:00.000Z", 70, 60_000)
            .expect("a pass");
        store
            .record_tick_pass_at("2026-12-14T10:50:00.000Z", 90, 80_000)
            .expect("a pass");
        let found = report(&store, &UsageConfig::default(), None).expect("a report");
        let week = found
            .weeks
            .iter()
            .find(|week| week.monday == "2026-12-14")
            .expect("the week of the passes");
        let json = serde_json::to_value(week).expect("json");
        assert_eq!(json["tick"]["tick_full_spawns"], 80, "median spawns");
        assert_eq!(json["tick"]["tick_full_ms"], 70_000, "median ms");
        assert_eq!(
            json["tick"]["tick_ms_per_hour"], 140_000,
            "both ran in one hour"
        );
    }

    #[test]
    fn long_waits_show_per_project_and_week_in_json_and_text() {
        let dir = crate::test_tmp::tempdir();
        let path = dir.path().join("state.db");
        let store = Store::open(&path).expect("a store");
        rusqlite::Connection::open(&path)
            .expect("a second connection")
            .execute_batch(
                "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');
                 INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                     VALUES (1, 'demo', 'a', 'code', 'failed', 'sonnet', 'b.md', 'now', 'now');
                 INSERT INTO events (at, actor, task_id, type, data)
                     VALUES ('2026-12-09T10:00:00.000Z', 'tick', 1, 'transition', '{\"to\":\"failed\"}'),
                            ('2026-12-09T11:00:00.000Z', 'tick', 1, 'transition', '{\"to\":\"closing\"}'),
                            ('2026-12-09T12:00:00.000Z', 'tick', 1, 'transition', '{\"to\":\"closed\"}');
                 INSERT INTO asks (task_id, kind, question, options, state, created_at)
                     VALUES (1, 'question', 'q', '[]', 'open', '2026-12-09T10:10:00.000Z');",
            )
            .expect("the rows");
        let found = report(&store, &UsageConfig::default(), None).expect("a report");
        let week = found
            .weeks
            .iter()
            .find(|week| week.monday == "2026-12-07")
            .expect("the week of the wait");
        let json = serde_json::to_value(week).expect("json");
        assert_eq!(json["projects"][0]["long_waits"], 2, "both waits");
        assert_eq!(
            json["projects"][0]["long_waits_asked"], 1,
            "only the first has an ask"
        );
        let text = week_markdown(week);
        assert!(text.contains("| lost sessions | long waits |"), "{text}");
        assert!(
            text.contains("| demo | 0 | 0 of 0 (-) | - | - | 0.0 (0 gaps) | 0 | 0 | 2 | - |"),
            "{text}"
        );
    }

    #[test]
    fn a_week_is_partial_until_its_sunday_is_over() {
        let day = |text: &str| Day::parse(text).expect("a date");
        let (start, first) = (day("2026-11-09"), day("2026-11-14"));
        assert!(
            is_partial(start, start, first, day("2026-12-18")),
            "the window starts inside it"
        );
        assert!(
            !is_partial(day("2026-11-16"), start, first, day("2026-12-18")),
            "a past week"
        );
        assert!(
            is_partial(day("2026-12-14"), start, first, day("2026-12-18")),
            "this week"
        );
        assert!(
            is_partial(day("2026-12-07"), start, first, day("2026-12-13")),
            "its Sunday is today"
        );
        assert!(
            !is_partial(day("2026-12-07"), start, first, day("2026-12-14")),
            "over on Monday"
        );
        assert!(
            !is_partial(start, start, start, day("2026-12-18")),
            "the window starts on its Monday"
        );
    }

    #[test]
    fn the_ticket_week_is_the_last_one_that_ended() {
        let week = |name: &str, partial| Week {
            week: name.to_owned(),
            monday: String::new(),
            partial,
            spend: Spend::default(),
            tick: TickFigures::default(),
            tools: AgentTools::default(),
            projects: Vec::new(),
        };
        let mut report = NumbersReport {
            since: String::new(),
            weeks: vec![
                week("2026-W49", false),
                week("2026-W50", false),
                week("2026-W51", true),
            ],
            last_7_days: Spend::default(),
            last_21_days: AgentTools::default(),
            unpriced: Vec::new(),
        };
        assert_eq!(
            last_finished(&report).expect("a week").week,
            "2026-W50",
            "the newest finished"
        );
        report.weeks = vec![week("2026-W51", true)];
        assert!(last_finished(&report).is_err(), "no week ended");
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

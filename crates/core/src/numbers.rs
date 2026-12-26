//! The arithmetic behind `headwork numbers` (`docs/numbers.md`): ISO weeks in UTC and the figures of merged items.
//!
//! Pure: the store hands over the facts, this module counts them.

use serde::Serialize;

use std::collections::BTreeMap;

use crate::guard::{SimpleCommand, commands};
use crate::loop_cycle::CycleOutcome;
use crate::usage::{median, percent};

/// A revert counts against a loop's change when it came within this many seconds of the change's merge.
pub const REVERT_WINDOW_S: i64 = 30 * 86_400;

/// A commit of a project's default branch that may be a merge of a pull request or a revert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFact {
    /// Its hash.
    pub sha: String,
    /// When it was committed, seconds since the Unix epoch.
    pub at: i64,
    /// Its whole message.
    pub message: String,
}

/// The numbers that follow `marker` in `text`, one per occurrence that digits follow.
fn numbers_after<'a>(text: &'a str, marker: &'a str) -> impl Iterator<Item = i64> + 'a {
    text.split(marker).skip(1).filter_map(|rest| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    })
}

/// The pull requests the commits take back, each with the time of the commit that did.
///
/// A revert is a commit whose subject starts with `Revert "`, or the merge of a `revert-<number>-` branch. It names a pull
/// request as `#<number>` in the quoted subject of the commit it reverts, as `Reverts ...#<number>` in its body, or by the
/// hash of the commit that merged it. A revert of a revert takes nothing back.
#[must_use]
pub fn reverted_pull_requests(commits: &[CommitFact]) -> Vec<(i64, i64)> {
    let subject = |commit: &CommitFact| commit.message.lines().next().unwrap_or("").to_owned();
    let mut merges: BTreeMap<&str, i64> = BTreeMap::new();
    for commit in commits {
        let line = subject(commit);
        if line.starts_with("Revert ") {
            continue;
        }
        let number = numbers_after(&line, "Merge pull request #")
            .next()
            .or_else(|| numbers_after(&line, "(#").last());
        if let Some(number) = number {
            merges.insert(commit.sha.as_str(), number);
        }
    }
    let mut reverted = Vec::new();
    for commit in commits {
        let line = subject(commit);
        if line.starts_with("Merge pull request #") {
            reverted.extend(numbers_after(&line, "/revert-").map(|number| (number, commit.at)));
        }
        if !line.starts_with("Revert \"") || line.starts_with("Revert \"Revert ") {
            continue;
        }
        let quoted = line
            .rsplit_once('"')
            .map_or(line.as_str(), |(quoted, _)| quoted);
        reverted.extend(numbers_after(quoted, "#").map(|number| (number, commit.at)));
        for body in commit.message.lines().skip(1) {
            if body.starts_with("Reverts ") {
                reverted.extend(numbers_after(body, "#").map(|number| (number, commit.at)));
            }
            if let Some(rest) = body.strip_prefix("This reverts commit ") {
                let sha: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
                if let Some(number) = merges.get(sha.as_str()) {
                    reverted.push((*number, commit.at));
                }
            }
        }
    }
    reverted
}

/// An ended cycle of an improvement loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleFact {
    /// The item of the loop.
    pub item: i64,
    /// The Monday of the ISO week it ended in.
    pub week: String,
    /// When it ended, seconds since the Unix epoch.
    pub ended: i64,
    /// How it ended.
    pub outcome: CycleOutcome,
    /// Its pull request.
    pub pr_url: Option<String>,
    /// The number of that pull request.
    pub pr_number: Option<i64>,
    /// Whether the user typed to its session or moved its task by hand while it ran.
    pub touched: bool,
}

/// The loop figures of one project in one week.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LoopFigures {
    /// Cycles that ended in the week.
    pub loop_cycles: u64,
    /// Changes that merged in the week, those taken back later among them.
    pub loop_merged: u64,
    /// Cycles that failed or were given up.
    pub loop_failed: u64,
    /// Merged changes whose cycle the user did not touch.
    pub loop_untouched: u64,
    /// Merged changes of the week taken back within 30 days; none when the project's commits could not be read.
    pub loop_reverted_30d: Option<u64>,
}

/// The figures of one project's `cycles`, oldest first, by week.
///
/// A change is a pull request of a loop, counted in the week of the first cycle that ended merged or reverted with it. It
/// was taken back when a cycle ended reverted with it, or `reverts` (of [`reverted_pull_requests`]) names it, within
/// [`REVERT_WINDOW_S`]. `reverts` is none when the commits could not be read.
#[must_use]
pub fn loop_figures(
    cycles: &[CycleFact],
    reverts: Option<&[(i64, i64)]>,
) -> BTreeMap<String, LoopFigures> {
    let mut weeks: BTreeMap<String, LoopFigures> = BTreeMap::new();
    let mut changes: BTreeMap<(i64, String), (&CycleFact, bool)> = BTreeMap::new();
    for (index, cycle) in cycles.iter().enumerate() {
        let figures = weeks.entry(cycle.week.clone()).or_default();
        figures.loop_cycles += 1;
        match cycle.outcome {
            CycleOutcome::Failed | CycleOutcome::Abandoned => figures.loop_failed += 1,
            CycleOutcome::Merged | CycleOutcome::Reverted => {
                let key = cycle
                    .pr_url
                    .clone()
                    .unwrap_or_else(|| format!("cycle {index}"));
                let (first, taken_back) =
                    changes.entry((cycle.item, key)).or_insert((cycle, false));
                *taken_back |= cycle.outcome == CycleOutcome::Reverted
                    && cycle.ended - first.ended <= REVERT_WINDOW_S;
            }
        }
    }
    for figures in weeks.values_mut() {
        figures.loop_reverted_30d = reverts.map(|_| 0);
    }
    for (first, taken_back) in changes.values() {
        let Some(figures) = weeks.get_mut(&first.week) else {
            continue;
        };
        figures.loop_merged += 1;
        figures.loop_untouched += u64::from(!first.touched);
        let named = first.pr_number.is_some_and(|number| {
            reverts
                .unwrap_or_default()
                .iter()
                .any(|(reverted, at)| *reverted == number && at - first.ended <= REVERT_WINDOW_S)
        });
        if let Some(count) = figures.loop_reverted_30d.as_mut() {
            *count += u64::from(*taken_back || named);
        }
    }
    weeks
}

/// An `item_show` result longer than this many characters counts as large.
pub const LARGE_SHOW_CHARS: u64 = 20_000;

/// The tables of the store that hold the tickets an agent reads with `item_show` and `backlog_list`.
const TICKET_TABLES: [&str; 4] = [
    "backlog_items",
    "backlog_deps",
    "item_tasks",
    "item_outputs",
];

/// Whether `name` is an MCP tool that reads or writes items or the board: the calls `headwork numbers` counts.
#[must_use]
pub fn is_item_tool(name: &str) -> bool {
    name == "board"
        || ["item_", "backlog_", "plan_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Programs that can read a `SQLite` database, without the version at the end of their name.
const DATABASE_READERS: [&str; 13] = [
    "sqlite",
    "sqlite-utils",
    "litecli",
    "datasette",
    "duckdb",
    "invoke-sqlitequery",
    "python",
    "py",
    "pypy",
    "node",
    "bun",
    "ruby",
    "perl",
];

/// Whether a shell command runs a database reader on headwork's database and names one of its ticket tables: a read
/// around the tools.
#[must_use]
pub fn reads_ticket_tables(command: &str) -> bool {
    command.contains("state.db")
        && TICKET_TABLES.iter().any(|table| command.contains(table))
        && commands(command).iter().any(reads_the_database)
}

/// Whether `command` is a database reader whose database or script may be `state.db`: its words name it or hold a
/// variable, or it reads its script from stdin.
fn reads_the_database(command: &SimpleCommand) -> bool {
    let name = command.program_name();
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let args = command.args();
    DATABASE_READERS.contains(&name)
        && (args.iter().all(|arg| arg.starts_with('-'))
            || args
                .iter()
                .any(|arg| arg.contains("state.db") || arg.contains('$')))
}

/// `YYYY-MM-DDTHH:MM:SSZ` for `secs` seconds after the Unix epoch, in UTC.
#[must_use]
pub fn utc_seconds(secs: u64) -> String {
    let day = Day::of_epoch(
        i64::try_from(secs / 86_400)
            .unwrap_or(0)
            .saturating_mul(86_400),
    );
    let rest = secs % 86_400;
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        day.text(),
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// A day of the proleptic Gregorian calendar, as days since 1970-01-01.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day(i64);

impl Day {
    /// Reads `YYYY-MM-DD`, or the date at the start of a longer instant.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let date = text.get(..10)?;
        let mut parts = date.split('-');
        let year: i64 = parts.next()?.parse().ok()?;
        let month: i64 = parts.next()?.parse().ok()?;
        let day: i64 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        Some(Self(days_from_civil(year, month, day)))
    }

    /// The day that is `epoch` seconds after the Unix epoch, in UTC.
    #[must_use]
    pub const fn of_epoch(epoch: i64) -> Self {
        Self(epoch.div_euclid(86_400))
    }

    /// This day moved by `days`.
    #[must_use]
    pub const fn plus(self, days: i64) -> Self {
        Self(self.0 + days)
    }

    /// The Monday of this day's ISO week.
    #[must_use]
    pub const fn monday(self) -> Self {
        Self(self.0 - (self.0 + 3).rem_euclid(7))
    }

    /// `YYYY-MM-DD`.
    #[must_use]
    pub fn text(self) -> String {
        let (year, month, day) = civil_from_days(self.0);
        format!("{year:04}-{month:02}-{day:02}")
    }

    /// `YYYY-MM-DDT00:00:00.000Z`, the form the store keeps instants in.
    #[must_use]
    pub fn instant(self) -> String {
        format!("{}T00:00:00.000Z", self.text())
    }

    /// The ISO week of this day, `2026-W50`.
    #[must_use]
    pub fn iso_week(self) -> String {
        let thursday = self.monday().plus(3);
        let (year, _, _) = civil_from_days(thursday.0);
        let week = (thursday.0 - days_from_civil(year, 1, 1)) / 7 + 1;
        format!("{year:04}-W{week:02}")
    }
}

const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    (
        year_of_era + era * 400 + if month <= 2 { 1 } else { 0 },
        month,
        day,
    )
}

/// The Mondays from `first` to `last`, both included, as `YYYY-MM-DD`.
#[must_use]
pub fn mondays(first: Day, last: Day) -> Vec<String> {
    let (mut at, end) = (first.monday(), last.monday());
    let mut found = Vec::new();
    while at <= end {
        found.push(at.text());
        at = at.plus(7);
    }
    found
}

/// One recorded full pass of the tick: its spawns, its time and the hour it finished in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassFact {
    /// Child processes the pass started.
    pub spawns: u64,
    /// Milliseconds it ran.
    pub ms: u64,
    /// Hours since the Unix epoch at which it finished.
    pub hour: i64,
}

/// What the tick cost in one week, over its recorded full passes; every figure is none for a week with no pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TickFigures {
    /// The median spawns of a full pass.
    pub tick_full_spawns: Option<u64>,
    /// The median milliseconds of a full pass.
    pub tick_full_ms: Option<u64>,
    /// The milliseconds of all full passes, per hour of the week in which at least one pass ran.
    pub tick_ms_per_hour: Option<u64>,
}

impl TickFigures {
    /// Works the figures out of one week's passes.
    #[must_use]
    pub fn of(passes: &[PassFact]) -> Self {
        let spawns: Vec<u64> = passes.iter().map(|pass| pass.spawns).collect();
        let ms: Vec<u64> = passes.iter().map(|pass| pass.ms).collect();
        let mut hours: Vec<i64> = passes.iter().map(|pass| pass.hour).collect();
        hours.sort_unstable();
        hours.dedup();
        let total = ms.iter().fold(0_u64, |sum, each| sum.saturating_add(*each));
        let ran = u64::try_from(hours.len()).unwrap_or(u64::MAX);
        Self {
            tick_full_spawns: median(&spawns),
            tick_full_ms: median(&ms),
            tick_ms_per_hour: total.checked_div(ran),
        }
    }
}

/// What the user did on one merged item, and what it cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemFact {
    /// Prompts typed and manual retries, restarts, drops and closes.
    pub touches: u64,
    /// Asks its workers opened.
    pub asks: u64,
    /// Its estimate, millionths of a dollar.
    pub micros: u64,
}

/// The figures of a set of merged items: one project in one week.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct ItemFigures {
    /// Code items merged.
    pub merged: u64,
    /// Of them, merged with no touch (answered asks do not count as one).
    pub untouched: u64,
    /// The share merged untouched, percent; none when nothing merged.
    pub untouched_pct: Option<u64>,
    /// Touches over all of them.
    pub touches: u64,
    /// Touches per merged item; none when nothing merged.
    pub touches_per_item: Option<f64>,
    /// Asks over all of them.
    pub asks: u64,
    /// Asks per merged item; none when nothing merged.
    pub asks_per_item: Option<f64>,
    /// Their estimate, millionths of a dollar.
    pub micros: u64,
    /// The estimate per merged item, millionths of a dollar; none when nothing merged.
    pub micros_per_item: Option<u64>,
}

fn per(total: u64, items: u64) -> Option<f64> {
    if items == 0 {
        return None;
    }
    let scaled = total.saturating_mul(100).saturating_add(items / 2) / items;
    Some(f64::from(u32::try_from(scaled).unwrap_or(u32::MAX)) / 100.0)
}

impl ItemFigures {
    /// Counts `items`.
    #[must_use]
    pub fn of(items: &[ItemFact]) -> Self {
        let merged = u64::try_from(items.len()).unwrap_or(u64::MAX);
        let untouched = u64::try_from(items.iter().filter(|item| item.touches == 0).count())
            .unwrap_or(u64::MAX);
        let touches = items.iter().map(|item| item.touches).sum();
        let asks = items.iter().map(|item| item.asks).sum();
        let micros: u64 = items.iter().map(|item| item.micros).sum();
        Self {
            merged,
            untouched,
            untouched_pct: percent(untouched, merged),
            touches,
            touches_per_item: per(touches, merged),
            asks,
            asks_per_item: per(asks, merged),
            micros,
            micros_per_item: micros.checked_div(merged),
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;

    #[test]
    fn tick_figures_take_medians_and_divide_by_the_hours_that_ran() {
        let pass = |spawns, ms, hour| PassFact { spawns, ms, hour };
        let figures = TickFigures::of(&[
            pass(70, 60_000, 10),
            pass(80, 70_000, 10),
            pass(90, 80_000, 12),
            pass(100, 200_000, 12),
        ]);
        assert_eq!(figures.tick_full_spawns, Some(85), "mean of the two middle");
        assert_eq!(figures.tick_full_ms, Some(75_000), "mean of the two middle");
        assert_eq!(
            figures.tick_ms_per_hour,
            Some(205_000),
            "410 s over 2 hours"
        );
        let one = TickFigures::of(&[pass(5, 9, 1)]);
        assert_eq!(one.tick_full_ms, Some(9), "a single pass");
        assert_eq!(
            TickFigures::of(&[]),
            TickFigures::default(),
            "no pass, no figure"
        );
    }

    #[test]
    fn utc_seconds_formats_known_instants() {
        assert_eq!(utc_seconds(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_seconds(1_766_134_056), "2025-12-19T08:47:36Z");
        assert_eq!(utc_seconds(1_797_670_056), "2026-12-19T08:47:36Z");
        assert_eq!(utc_seconds(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn weeks_follow_iso_8601() {
        let cases = [
            ("2026-12-18", "2026-12-14", "2026-W51"),
            ("2026-12-14", "2026-12-14", "2026-W51"),
            ("2026-12-13", "2026-12-07", "2026-W50"),
            ("2026-11-14", "2026-11-09", "2026-W46"),
            ("2027-01-01", "2026-12-28", "2026-W53"),
            ("2024-12-30", "2024-12-30", "2025-W01"),
            ("2026-01-01", "2025-12-29", "2026-W01"),
        ];
        for (day, monday, week) in cases {
            let day = Day::parse(day).expect("a date");
            assert_eq!(day.monday().text(), monday, "monday of {}", day.text());
            assert_eq!(day.iso_week(), week, "week of {}", day.text());
        }
    }

    #[test]
    fn days_round_trip_and_read_instants() {
        let day = Day::parse("2026-12-18T20:42:17.330Z").expect("an instant");
        assert_eq!(day.text(), "2026-12-18", "the date part");
        assert_eq!(Day::of_epoch(0).text(), "1970-01-01", "the epoch");
        assert_eq!(day.plus(14).text(), "2027-01-01", "across a year");
        assert_eq!(
            day.plus(-18).instant(),
            "2026-11-30T00:00:00.000Z",
            "an instant"
        );
        assert!(Day::parse("2026-13-01").is_none(), "a bad month");
        assert!(Day::parse("soon").is_none(), "words");
    }

    #[test]
    fn mondays_cover_the_range() {
        let first = Day::parse("2026-11-14").expect("a date");
        let last = Day::parse("2026-12-18").expect("a date");
        assert_eq!(
            mondays(first, last),
            [
                "2026-11-09",
                "2026-11-16",
                "2026-11-23",
                "2026-11-30",
                "2026-12-07",
                "2026-12-14"
            ],
            "one per week"
        );
    }

    #[test]
    fn figures_count_untouched_items() {
        let fact = |touches, asks, micros| ItemFact {
            touches,
            asks,
            micros,
        };
        let figures = ItemFigures::of(&[
            fact(0, 2, 1_000_000),
            fact(3, 0, 3_000_000),
            fact(0, 1, 2_000_000),
        ]);
        assert_eq!(figures.merged, 3, "merged");
        assert_eq!(figures.untouched, 2, "untouched");
        assert_eq!(figures.untouched_pct, Some(67), "share");
        assert_eq!(figures.touches_per_item, Some(1.0), "touches per item");
        assert_eq!(figures.asks_per_item, Some(1.0), "asks per item");
        assert_eq!(
            figures.micros_per_item,
            Some(2_000_000),
            "estimate per item"
        );
        assert_eq!(ItemFigures::of(&[]).untouched_pct, None, "nothing merged");
    }

    #[test]
    fn item_tools_and_direct_ticket_reads_are_told_apart() {
        for name in ["board", "item_show", "backlog_list", "plan_add"] {
            assert!(is_item_tool(name), "{name}");
        }
        for name in ["report", "inbox", "job_status"] {
            assert!(!is_item_tool(name), "{name}");
        }
        assert!(reads_ticket_tables(
            "sqlite3 ~/.headwork/state.db 'select * from item_outputs'"
        ));
        assert!(!reads_ticket_tables(
            "sqlite3 state.db 'select * from events'"
        ));
        assert!(!reads_ticket_tables("grep backlog_items crates"));
        for command in [
            "python3 -c \"import sqlite3; sqlite3.connect('state.db').execute('select * from item_tasks')\"",
            "python - <<'EOF'\nimport sqlite3\nsqlite3.connect('state.db').execute('select * from backlog_deps')\nEOF",
            "DB=state.db; sqlite3.exe \"$DB\" 'select * from backlog_items'",
            "echo 'select * from backlog_items' | sqlite3 ~/.headwork/state.db",
        ] {
            assert!(reads_ticket_tables(command), "{command}");
        }
        for command in [
            "grep -n backlog_items state.db",
            "git commit -m 'docs: state.db keeps backlog_items'",
            "git log --grep='sqlite3 state.db backlog_items'",
            "python scripts/check.py && grep backlog_items state.db",
        ] {
            assert!(!reads_ticket_tables(command), "{command}");
        }
    }
}

#[cfg(test)]
mod loop_tests {
    use super::*;

    fn cycle(week: &str, ended: i64, outcome: CycleOutcome, number: Option<i64>) -> CycleFact {
        CycleFact {
            item: 1,
            week: week.to_owned(),
            ended,
            outcome,
            pr_url: number.map(|number| format!("https://github.com/o/r/pull/{number}")),
            pr_number: number,
            touched: number == Some(2),
        }
    }

    fn commit(sha: &str, at: i64, message: &str) -> CommitFact {
        CommitFact {
            sha: sha.to_owned(),
            at,
            message: message.to_owned(),
        }
    }

    #[test]
    fn a_revert_names_a_pull_request_in_each_of_its_forms() {
        let commits = [
            commit("aa11", 1, "Merge pull request #5 from o/five\n\nfix: five"),
            commit("r1", 2, "Revert \"fix: one (#1)\""),
            commit("r2", 3, "Revert \"x\"\n\nReverts o/r#2"),
            commit("r3", 4, "Revert \"y\"\n\nThis reverts commit aa11."),
            commit("r4", 5, "Merge pull request #9 from o/revert-3-branch"),
            commit("r5", 6, "Revert \"Revert \"fix: four (#4)\"\""),
            commit("r6", 7, "fix: see #6"),
            commit("r7", 8, "Revert \"feat: x (#7)\" (#9)"),
        ];
        assert_eq!(
            reverted_pull_requests(&commits),
            [(1, 2), (2, 3), (5, 4), (3, 5), (7, 8)]
        );
    }

    #[test]
    fn loop_changes_count_once_and_reverts_only_within_30_days() {
        use CycleOutcome::{Abandoned, Failed, Merged, Reverted};
        let cycles = [
            cycle("w1", 0, Merged, Some(1)),
            cycle("w1", 10, Merged, Some(2)),
            cycle("w1", 20, Failed, None),
            cycle("w1", 30, Abandoned, None),
            cycle("w1", 40, Merged, Some(3)),
            cycle("w2", 50, Reverted, Some(1)),
        ];
        let reverts = [(2, REVERT_WINDOW_S + 11), (3, REVERT_WINDOW_S)];
        let found = loop_figures(&cycles, Some(&reverts));
        assert_eq!(
            found.get("w1"),
            Some(&LoopFigures {
                loop_cycles: 5,
                loop_merged: 3,
                loop_failed: 2,
                loop_untouched: 2,
                loop_reverted_30d: Some(2),
            })
        );
        assert_eq!(
            found
                .get("w2")
                .map(|week| (week.loop_cycles, week.loop_merged)),
            Some((1, 0))
        );
        assert_eq!(
            loop_figures(&cycles, None)
                .get("w1")
                .and_then(|week| week.loop_reverted_30d),
            None,
            "unread commits give no figure"
        );
    }
}

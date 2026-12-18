//! `headwork review yield`: what each review level caught, per level and per review.

use std::io::Write;

use anyhow::Result;
use headwork_core::usage::short_count;
use headwork_store::{CiAtStart, Store, YieldRow};
use serde::Serialize;

/// The reviews of one level, summed.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct LevelYield {
    /// The level's number.
    pub level: u8,
    /// Reviews asked for.
    pub runs: u32,
    /// Fresh tokens they spent.
    pub tokens: u64,
    /// Important findings fixed.
    pub fixed_important: u32,
    /// Of those, on pull requests whose checks were green when the review started: what CI missed.
    pub fixed_important_ci_green: u32,
    /// Important findings fixed on pull requests whose checks were red.
    pub fixed_important_ci_red: u32,
    /// Important findings fixed on pull requests whose checks were pending.
    pub fixed_important_ci_pending: u32,
    /// Important findings fixed where the checks state is unknown: no checks, no pull request yet, or a backfilled row.
    pub fixed_important_ci_unknown: u32,
    /// Reviews rebuilt from what the store held.
    pub backfilled: u32,
}

/// The report: the levels summed and every review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct YieldReport {
    /// The window's start; empty for all reviews.
    pub since: String,
    /// One row per level, 1 to 3.
    pub levels: Vec<LevelYield>,
    /// Every review in the window, oldest first.
    pub reviews: Vec<YieldRow>,
}

/// Sums the rows per level.
#[must_use]
pub fn summarize(since: &str, reviews: Vec<YieldRow>) -> YieldReport {
    let mut levels: Vec<LevelYield> = (1..=3)
        .map(|level| LevelYield {
            level,
            ..LevelYield::default()
        })
        .collect();
    for row in &reviews {
        let Some(sum) = levels
            .iter_mut()
            .find(|sum| sum.level == row.level.number())
        else {
            continue;
        };
        sum.runs += 1;
        sum.tokens += row.tokens;
        sum.fixed_important += row.fixed_important;
        sum.backfilled += u32::from(row.backfilled);
        match row.ci {
            Some(CiAtStart::Green) => sum.fixed_important_ci_green += row.fixed_important,
            Some(CiAtStart::Red) => sum.fixed_important_ci_red += row.fixed_important,
            Some(CiAtStart::Pending) => sum.fixed_important_ci_pending += row.fixed_important,
            Some(CiAtStart::None) | None => sum.fixed_important_ci_unknown += row.fixed_important,
        }
    }
    YieldReport {
        since: since.to_owned(),
        levels,
        reviews,
    }
}

/// Reads the reviews since `since` (`24h`, `7d`, a date; every review when `None`) and writes the report as text or JSON.
///
/// # Errors
///
/// Returns an error when `since` is not a time, or on a read or write failure.
pub fn show(store: &Store, since: Option<&str>, json: bool, out: &mut impl Write) -> Result<()> {
    let from = match since {
        Some(text) => super::instant(store, text)?,
        None => String::new(),
    };
    let report = summarize(&from, store.review_yield(&from)?);
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&report)?)?;
        return Ok(());
    }
    writeln!(
        out,
        "review yield since {}: {} review(s)",
        if from.is_empty() { "the start" } else { &from },
        report.reviews.len()
    )?;
    writeln!(
        out,
        "level  runs  tokens  fixed-important  ci-green (CI missed)  ci-red  ci-pending  ci-unknown  backfilled"
    )?;
    for sum in &report.levels {
        writeln!(
            out,
            "{:<5}  {:<4}  {:<6}  {:<15}  {:<20}  {:<6}  {:<10}  {:<10}  {}",
            sum.level,
            sum.runs,
            short_count(sum.tokens),
            sum.fixed_important,
            sum.fixed_important_ci_green,
            sum.fixed_important_ci_red,
            sum.fixed_important_ci_pending,
            sum.fixed_important_ci_unknown,
            sum.backfilled
        )?;
    }
    for row in &report.reviews {
        writeln!(
            out,
            "review {} level {} {} ci {} · {} tokens · findings {} important, {} nit, {} doubt · fixed important {}{}{}",
            row.review,
            row.level.number(),
            row.requested_at,
            row.ci.map_or("unknown", CiAtStart::as_str),
            short_count(row.tokens),
            row.important,
            row.nit,
            row.doubt,
            row.fixed_important,
            if row.ended_at.is_none() {
                " · running"
            } else {
                ""
            },
            if row.backfilled { " · backfilled" } else { "" },
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use headwork_core::review::Level;
    use headwork_store::{CiAtStart, YieldRow};

    use super::{show, summarize};

    fn row(review: i64, level: Level, ci: Option<CiAtStart>, fixed: u32) -> YieldRow {
        YieldRow {
            review,
            level,
            requested_at: "2026-12-19T00:00:00Z".to_owned(),
            ci,
            tokens: 1000,
            important: fixed,
            nit: 0,
            doubt: 0,
            fixed_important: fixed,
            ended_at: Some("2026-12-19T01:00:00Z".to_owned()),
            backfilled: ci.is_none(),
        }
    }

    #[test]
    fn findings_fixed_on_green_checks_are_counted_apart_per_level() {
        let report = summarize(
            "",
            vec![
                row(1, Level::Standard, Some(CiAtStart::Green), 2),
                row(2, Level::Standard, Some(CiAtStart::Red), 1),
                row(3, Level::Light, None, 1),
            ],
        );
        let standard = &report.levels[1];
        assert_eq!(
            (
                standard.runs,
                standard.fixed_important,
                standard.fixed_important_ci_green,
                standard.fixed_important_ci_red
            ),
            (2, 3, 2, 1),
            "{standard:?}"
        );
        let light = &report.levels[0];
        assert_eq!(
            (light.fixed_important_ci_unknown, light.backfilled),
            (1, 1),
            "{light:?}"
        );
    }

    #[test]
    fn the_text_report_lists_every_review() {
        let store = headwork_store::Store::open_in_memory().unwrap();
        let mut out = Vec::new();
        show(&store, None, false, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("0 review(s)"), "{text}");
    }
}

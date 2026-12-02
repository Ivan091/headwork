//! `headwork backlog refine` (`docs/backlog.md`, section 20): gathers what the detector reads, lists its findings, and
//! applies the safe ones through the existing verbs.

use std::fmt::Write as _;

use anyhow::{Result, bail};
use headwork_adapters::git::GitHost;
use headwork_core::backlog::{
    ItemStatus, MergedPr, RefineChange, RefineFacts, RefineFinding, RefineKind, refine,
};
use headwork_store::{
    BacklogEdit, BacklogFilter, EVENT_BACKLOG_REFINED, EVENT_REFINE_RAN, EVENT_REFINE_REVIEWED,
    Store,
};
use serde::Serialize;

use super::Env;
use super::backlog::{block_by_text, edit};

/// How many of the newest merged pull requests are read for what they name.
const PRS_READ: u32 = 30;

/// One change `--apply` made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Applied {
    /// The item.
    pub item: i64,
    /// The finding's kind.
    pub kind: RefineKind,
    /// What changed, in words the digest shows.
    pub summary: String,
}

/// What a refinement found and, with `--apply`, did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refined {
    /// Every finding, lowest item first.
    pub findings: Vec<RefineFinding>,
    /// The changes made; empty without `--apply`.
    pub applied: Vec<Applied>,
    /// The safe findings the store refused, one line each.
    pub failed: Vec<String>,
    /// The merged pull requests whose text the host could not give, so their findings may be missing.
    pub unread_prs: u32,
}

impl Refined {
    /// The report as text, one line per finding and one per change.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        if self.findings.is_empty() {
            out.push_str("nothing to refine\n");
        }
        for finding in &self.findings {
            out.push_str(&finding.line());
            out.push('\n');
        }
        for applied in &self.applied {
            let _ = writeln!(out, "applied #{}: {}", applied.item, applied.summary);
        }
        for failure in &self.failed {
            let _ = writeln!(out, "refused {failure}");
        }
        if self.unread_prs > 0 {
            let _ = writeln!(
                out,
                "partial: the host could not give {} merged pull request(s), so delivered items may be missing",
                self.unread_prs
            );
        }
        out
    }
}

/// The findings for the open backlog now, and how many merged pull requests could not be read.
///
/// With a git host, the newest merged pull requests are read for what they name; the first one the host cannot answer ends
/// the reading (the host is down or slow), and the rest count as unread. Without one, only the items' own words are read.
///
/// # Errors
///
/// Returns the store's failure.
pub fn detect(
    store: &Store,
    env: &Env<'_>,
    git: Option<&dyn GitHost>,
) -> Result<(Vec<RefineFinding>, u32)> {
    let open = store.backlog_items(&BacklogFilter {
        statuses: ItemStatus::OPEN.to_vec(),
        ..BacklogFilter::default()
    })?;
    let done = store.backlog_items(&BacklogFilter {
        statuses: vec![ItemStatus::Done],
        ..BacklogFilter::default()
    })?;
    let mut prs = Vec::new();
    let mut unread = 0;
    if let Some(git) = git {
        let merged = store.merged_prs(PRS_READ)?;
        for (at, (url, _task)) in merged.iter().enumerate() {
            let Ok(text) = git.pr_text_by_url(url) else {
                unread = u32::try_from(merged.len() - at).unwrap_or(u32::MAX);
                break;
            };
            prs.push(MergedPr {
                url: url.clone(),
                text,
            });
        }
    }
    let projects: Vec<String> = env
        .config
        .projects
        .keys()
        .map(ToString::to_string)
        .collect();
    let today = store.backlog_today()?;
    let findings = refine(&RefineFacts {
        today: &today,
        stale_days: env.config.backlog.stale_days,
        open: &open,
        done: &done,
        prs: &prs,
        projects: &projects,
    });
    Ok((findings, unread))
}

/// Lists the findings, and with `apply` makes the safe ones.
///
/// Applying reads no pull request, because only the safe kinds are applied and those need none.
///
/// # Errors
///
/// Returns the store's failure while reading.
pub fn run(store: &mut Store, env: &Env<'_>, git: &dyn GitHost, apply: bool) -> Result<Refined> {
    let (findings, unread_prs) = detect(store, env, (!apply).then_some(git))?;
    let (applied, failed) = if apply {
        apply_findings(store, env, &findings)?
    } else {
        (Vec::new(), Vec::new())
    };
    if !apply {
        store.append_event(
            env.actor,
            None,
            None,
            EVENT_REFINE_REVIEWED,
            &serde_json::json!({ "findings": findings.len() }),
        )?;
    }
    Ok(Refined {
        findings,
        applied,
        failed,
        unread_prs,
    })
}

/// The tick's daily run: nothing unless `[backlog] refine` is on and the digest hour has come with no run today; then
/// the safe findings are applied and `backlog-refine-ran` is logged.
///
/// # Errors
///
/// Returns the store's failure.
pub fn daily(store: &mut Store, env: &Env<'_>) -> Result<Option<Refined>> {
    if !env.config.backlog.refine || !store.refine_due(env.config.digest.push_hour)? {
        return Ok(None);
    }
    let (findings, _) = detect(store, env, None)?;
    let (applied, failed) = apply_findings(store, env, &findings)?;
    store.append_event(
        env.actor,
        None,
        None,
        EVENT_REFINE_RAN,
        &serde_json::json!({ "findings": findings.len(), "applied": applied.len(), "failed": failed.len() }),
    )?;
    Ok(Some(Refined {
        findings,
        applied,
        failed,
        unread_prs: 0,
    }))
}

/// Makes the changes of the safe findings, each at most once per item and kind: a change the user undid is not made again.
/// Each change logs `backlog-refined`.
///
/// A change the store refuses, or whose event cannot be logged, is listed in the second list and the others go on.
///
/// # Errors
///
/// Returns the store's failure while looking up what was refined before.
pub fn apply_findings(
    store: &mut Store,
    env: &Env<'_>,
    findings: &[RefineFinding],
) -> Result<(Vec<Applied>, Vec<String>)> {
    let mut applied = Vec::new();
    let mut failed = Vec::new();
    for finding in findings.iter().filter(|finding| finding.safe) {
        if store.refined_before(finding.item, finding.kind.as_str())? {
            continue;
        }
        let summary = match change(store, env, finding) {
            Ok(summary) => summary,
            Err(error) => {
                failed.push(format!("#{}: {error:#}", finding.item));
                continue;
            }
        };
        let logged = store.append_event(
            env.actor,
            None,
            None,
            EVENT_BACKLOG_REFINED,
            &serde_json::json!({
                "item": finding.item,
                "kind": finding.kind,
                "summary": summary,
                "evidence": finding.evidence,
            }),
        );
        if let Err(error) = logged {
            failed.push(format!(
                "#{}: changed, but the event was not logged: {error}",
                finding.item
            ));
        }
        applied.push(Applied {
            item: finding.item,
            kind: finding.kind,
            summary,
        });
    }
    Ok((applied, failed))
}

fn change(store: &mut Store, env: &Env<'_>, finding: &RefineFinding) -> Result<String> {
    match &finding.change {
        RefineChange::SetNotBefore { date } => {
            let request = BacklogEdit {
                not_before: Some(Some(date.clone())),
                ..BacklogEdit::default()
            };
            edit(store, env, finding.item, &request)?;
            Ok(format!("not before {date} (date in its text)"))
        }
        RefineChange::Block { reason, note } => {
            block_by_text(store, env, finding.item, *reason, note)?;
            Ok(format!("blocked {reason}: {note}"))
        }
        RefineChange::Done { .. }
        | RefineChange::Cancel { .. }
        | RefineChange::Group { .. }
        | RefineChange::MoveProject { .. }
        | RefineChange::Review { .. } => bail!("only the safe kinds are applied alone"),
    }
}

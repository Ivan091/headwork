//! Every log-only rule and every shadow stage carries a verdict date no more than 14 days after its introduction.

use headwork_core::verdict::{Verdict, deadlines};
use headwork_core::vocabulary::RuleId;
use headwork_core::watch::TickStage;

const EXISTING_RULES: &[&str] = &[
    "worker-edit-outside",
    "worker-default-branch",
    "worker-force-push",
    "worker-fable",
    "subagent-opus",
    "worker-long-job",
    "reset-soft-moving",
    "worker-backlog-cli",
    "worker-git-outside",
    "stop-wait-unwatched",
    "reviewer-write",
    "explore-write",
    "explore-questions-unasked",
    "review-unstarted",
    "merge-ask-unanswered",
    "merge-auto-deletes",
    "merge-auto-comment",
];

const EXISTING_STAGES: &[&str] = &[
    "reap-stray",
    "runaway-kill",
    "stuck-ladder",
    "dropped-close",
    "spawn-timeout",
    "review-watch",
];

fn allowed(verdict: Option<Verdict>, name: &str, grandfathered: &[&str]) -> bool {
    verdict.is_none_or(|v| {
        if v == Verdict::EXISTING {
            grandfathered.contains(&name)
        } else {
            v.within_limit()
        }
    })
}

#[test]
fn every_log_rule_has_a_date_within_the_limit() {
    for rule in RuleId::ALL {
        let verdict = rule.verdict();
        assert_eq!(
            rule.logs_only(),
            verdict.is_some(),
            "{} needs a date exactly when it only logs",
            rule.as_str()
        );
        assert!(
            allowed(verdict, rule.as_str(), EXISTING_RULES),
            "{} has a date more than 14 days after its introduction",
            rule.as_str()
        );
    }
}

#[test]
fn every_shadow_stage_has_a_date_within_the_limit() {
    for stage in TickStage::ALL {
        let verdict = stage.verdict();
        assert_eq!(
            !stage.acts(),
            verdict.is_some(),
            "{} needs a date exactly when it only shadows",
            stage.name()
        );
        assert!(
            allowed(verdict, stage.name(), EXISTING_STAGES),
            "{} has a date more than 14 days after its introduction",
            stage.name()
        );
    }
}

#[test]
fn the_shared_existing_date_is_refused_for_anything_new() {
    assert!(
        !allowed(Some(Verdict::EXISTING), "a-new-rule", EXISTING_RULES),
        "no bypass for a new rule"
    );
    assert!(
        allowed(Some(Verdict::EXISTING), "worker-fable", EXISTING_RULES),
        "an existing rule keeps it"
    );
}

#[test]
fn the_overdue_report_names_what_is_past_its_date() {
    let late = deadlines("2027-01-09");
    assert!(late.iter().all(|d| d.overdue), "all overdue after the date");
    assert!(
        deadlines("2027-01-08").iter().all(|d| !d.overdue),
        "none on the day"
    );
}

#[test]
fn a_new_date_may_be_at_most_14_days_out() {
    let ok = Verdict {
        introduced: "2027-02-01",
        by: "2027-02-15",
    };
    let late = Verdict {
        introduced: "2027-02-01",
        by: "2027-02-16",
    };
    let before = Verdict {
        introduced: "2027-02-01",
        by: "2027-01-31",
    };
    assert!(ok.within_limit(), "14 days");
    assert!(!late.within_limit(), "15 days");
    assert!(!before.within_limit(), "before the introduction");
}

#[test]
fn deadlines_name_the_overdue_ones() {
    let all = deadlines("2027-01-09");
    assert_eq!(all.len(), 23, "17 rules and 6 stages");
    assert!(
        all.iter().all(|deadline| deadline.overdue),
        "all past 2027-01-08"
    );
    assert!(
        deadlines("2027-01-08")
            .iter()
            .all(|deadline| !deadline.overdue),
        "on the day it is not yet overdue"
    );
}

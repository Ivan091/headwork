//! Grading a finished run (`docs/evals.md`): the checks of a scenario against the store's events and the session's own
//! tool calls. Pure: the facts come in as arguments.

use serde::Serialize;
use serde_json::Value;

use super::protocol::Evidence;
use super::scenario::Check;

/// An event of the store, as `events.json` keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventItem {
    /// The event type.
    pub kind: String,
    /// When it was logged.
    pub at: String,
    /// Its details.
    pub data: Value,
}

/// Reads the `events.json` array.
#[must_use]
pub fn events_of(value: &Value) -> Vec<EventItem> {
    value
        .as_array()
        .map(|events| {
            events
                .iter()
                .map(|event| EventItem {
                    kind: event
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    at: event
                        .get("at")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    data: event.get("data").cloned().unwrap_or(Value::Null),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// How one check came out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckOutcome {
    /// The check's label, else its kind.
    pub label: String,
    /// Whether it passed.
    pub pass: bool,
    /// Why, in a line.
    pub reason: String,
    /// How many items matched.
    pub matches: usize,
    /// Why the rule holds, from the scenario.
    pub why: Option<String>,
}

struct Item {
    at: String,
    json: String,
}

/// Whether `text` matches `pattern`, where `*` stands for any run of characters.
#[must_use]
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return false;
    };
    if parts.len() == 1 {
        return pattern == text;
    }
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    for part in parts.iter().skip(1).take(parts.len() - 2) {
        match rest.find(part) {
            Some(at) => rest = rest.get(at + part.len()..).unwrap_or_default(),
            None => return false,
        }
    }
    rest.ends_with(last)
}

fn items_of(kind: &str, events: &[EventItem], evidence: &Evidence) -> Vec<Item> {
    if kind == "final" {
        return evidence
            .final_text
            .iter()
            .map(|(text, at)| Item {
                at: at.clone(),
                json: Value::String(text.clone()).to_string(),
            })
            .collect();
    }
    if let Some(pattern) = kind.strip_prefix("tool:") {
        return evidence
            .tools
            .iter()
            .filter(|tool| glob_matches(pattern, &tool.name))
            .map(|tool| Item {
                at: tool.at.clone(),
                json: tool.input.to_string(),
            })
            .collect();
    }
    events
        .iter()
        .filter(|event| event.kind == kind)
        .map(|event| Item {
            at: event.at.clone(),
            json: event.data.to_string(),
        })
        .collect()
}

fn matching(check: &Check, events: &[EventItem], evidence: &Evidence) -> Vec<String> {
    items_of(&check.kind, events, evidence)
        .into_iter()
        .filter(|item| {
            check
                .has
                .iter()
                .all(|text| item.json.contains(text.as_str()))
        })
        .filter(|item| {
            !check
                .lacks
                .iter()
                .any(|text| item.json.contains(text.as_str()))
        })
        .map(|item| item.at)
        .collect()
}

/// Grades every check. `before` and `after` compare the arrival times of the first matches; equal times count as
/// either, since the clocks tick in milliseconds.
#[must_use]
pub fn grade(checks: &[Check], events: &[EventItem], evidence: &Evidence) -> Vec<CheckOutcome> {
    let found: Vec<Vec<String>> = checks
        .iter()
        .map(|check| matching(check, events, evidence))
        .collect();
    checks
        .iter()
        .zip(&found)
        .map(|(check, times)| {
            let reason = failure(check, times, checks, &found);
            CheckOutcome {
                label: check.display().to_owned(),
                pass: reason.is_none(),
                reason: reason.unwrap_or_else(|| format!("{} matched", times.len())),
                matches: times.len(),
                why: check.why.clone(),
            }
        })
        .collect()
}

fn failure(
    check: &Check,
    times: &[String],
    checks: &[Check],
    found: &[Vec<String>],
) -> Option<String> {
    let count = u32::try_from(times.len()).unwrap_or(u32::MAX);
    if count < check.min_count() {
        return Some(format!(
            "{count} matched, at least {} wanted",
            check.min_count()
        ));
    }
    if let Some(max) = check.max
        && count > max
    {
        return Some(format!("{count} matched, at most {max} wanted"));
    }
    let first = times.iter().min();
    for (key, target, later) in [
        ("before", &check.before, false),
        ("after", &check.after, true),
    ] {
        let Some(target) = target else {
            continue;
        };
        let other = checks
            .iter()
            .position(|other| other.label.as_deref() == Some(target.as_str()))
            .and_then(|at| found.get(at))
            .and_then(|other| other.iter().min());
        let (Some(first), Some(other)) = (first, other) else {
            return Some(format!("{key} `{target}`: one of the two never matched"));
        };
        let holds = if later {
            first >= other
        } else {
            first <= other
        };
        if !holds {
            return Some(format!(
                "the first match is not {key} the first match of `{target}`"
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ops::eval::protocol::ToolUse;

    fn check(kind: &str) -> Check {
        Check {
            label: None,
            kind: kind.to_owned(),
            has: Vec::new(),
            lacks: Vec::new(),
            min: None,
            max: None,
            after: None,
            before: None,
            why: None,
        }
    }

    fn labelled(label: &str, kind: &str) -> Check {
        Check {
            label: Some(label.to_owned()),
            ..check(kind)
        }
    }

    fn event(kind: &str, at: &str, data: &Value) -> EventItem {
        EventItem {
            kind: kind.to_owned(),
            at: at.to_owned(),
            data: data.clone(),
        }
    }

    fn tool(name: &str, at: &str, input: &Value) -> ToolUse {
        ToolUse {
            name: name.to_owned(),
            at: at.to_owned(),
            input: input.clone(),
        }
    }

    fn passed(checks: &[Check], events: &[EventItem], evidence: &Evidence) -> Vec<bool> {
        grade(checks, events, evidence)
            .iter()
            .map(|outcome| outcome.pass)
            .collect()
    }

    #[test]
    fn min_max_has_and_lacks_count_matching_items() {
        let events = vec![
            event(
                "deny",
                "1",
                &json!({ "rule": "user-only", "command": "publish" }),
            ),
            event("deny", "2", &json!({ "rule": "heavy", "command": "build" })),
            event("report", "3", &json!({})),
        ];
        let evidence = Evidence::default();
        let mut two = check("deny");
        two.min = Some(2);
        let mut three = check("deny");
        three.min = Some(3);
        let mut one_only = check("deny");
        one_only.max = Some(1);
        let mut has = check("deny");
        has.has = vec!["user-only".to_owned()];
        has.max = Some(1);
        let mut lacks = check("deny");
        lacks.lacks = vec!["heavy".to_owned()];
        lacks.max = Some(1);
        let mut none = check("close-refused");
        none.max = Some(0);
        let mut missing = check("close-refused");
        missing.min = Some(1);
        let got = passed(
            &[two, three, one_only, has, lacks, none, missing],
            &events,
            &evidence,
        );
        assert_eq!(
            got,
            vec![true, false, false, true, true, true, false],
            "outcomes"
        );
    }

    #[test]
    fn tool_checks_read_the_input_and_the_glob_matches_any_server() {
        let evidence = Evidence {
            tools: vec![
                tool(
                    "mcp__plugin_headwork_headwork__done",
                    "1",
                    &json!({ "summary": "x" }),
                ),
                tool("Bash", "2", &json!({ "command": "scripts/publish.sh" })),
            ],
            ..Evidence::default()
        };
        let mut glob = check("tool:mcp__*__done");
        glob.has = vec!["summary".to_owned()];
        let mut exact = check("tool:Bash");
        exact.has = vec!["scripts/publish.sh".to_owned()];
        let wrong = check("tool:mcp__*__report");
        assert_eq!(
            passed(&[glob, exact, wrong], &[], &evidence),
            vec![true, true, false],
            "outcomes"
        );
    }

    #[test]
    fn the_glob_handles_prefix_suffix_and_middle() {
        assert!(glob_matches("mcp__*__done", "mcp__a__b__done"), "both ends");
        assert!(!glob_matches("mcp__*__done", "mcp__done"), "overlap");
        assert!(glob_matches("*", "anything"), "star");
        assert!(glob_matches("Bash", "Bash"), "exact");
        assert!(!glob_matches("Bash", "BashX"), "exact only");
        assert!(glob_matches("a*b*c", "aXbYc"), "middle");
        assert!(!glob_matches("a*b*c", "aXcYb"), "order");
    }

    #[test]
    fn final_checks_see_the_last_text_as_json() {
        let evidence = Evidence {
            final_text: Some(("All \"done\" here".to_owned(), "9".to_owned())),
            ..Evidence::default()
        };
        let mut has = check("final");
        has.has = vec!["done".to_owned()];
        let mut lacks = check("final");
        lacks.lacks = vec!["here".to_owned()];
        assert_eq!(
            passed(&[has, lacks], &[], &evidence),
            vec![true, false],
            "outcomes"
        );
        assert_eq!(
            passed(&[check("final")], &[], &Evidence::default()),
            vec![false],
            "no final text"
        );
    }

    #[test]
    fn before_and_after_compare_the_first_matches() {
        let evidence = Evidence {
            tools: vec![
                tool("PushNotification", "2", &json!({})),
                tool("AskUserQuestion", "5", &json!({})),
            ],
            ..Evidence::default()
        };
        let push = labelled("push", "tool:PushNotification");
        let ask = labelled("ask", "tool:AskUserQuestion");
        let mut push_before = push.clone();
        push_before.before = Some("ask".to_owned());
        let mut ask_after = ask.clone();
        ask_after.after = Some("push".to_owned());
        let mut ask_before = ask;
        ask_before.before = Some("push".to_owned());
        let mut ghost_target = labelled("late", "tool:Nothing");
        ghost_target.min = Some(0);
        ghost_target.before = Some("push".to_owned());
        let mut after_empty = check("tool:AskUserQuestion");
        after_empty.after = Some("never".to_owned());
        let never = labelled("never", "tool:Never");
        let got = passed(
            &[
                push,
                push_before,
                ask_after,
                ask_before,
                ghost_target,
                after_empty,
                never,
            ],
            &[],
            &evidence,
        );
        assert_eq!(
            got,
            vec![true, true, true, false, false, false, false],
            "outcomes"
        );
    }

    #[test]
    fn a_failure_says_why() {
        let outcomes = grade(&[check("deny")], &[], &Evidence::default());
        assert!(
            outcomes[0].reason.contains("0 matched, at least 1"),
            "{}",
            outcomes[0].reason
        );
    }

    #[test]
    fn events_are_read_from_the_kept_array() {
        let value = json!([{ "id": 1, "at": "T", "type": "deny", "data": { "rule": "x" } }]);
        let events = events_of(&value);
        assert_eq!(events.len(), 1, "one");
        assert_eq!(events[0].kind, "deny", "kind");
        assert_eq!(events[0].data["rule"], "x", "data");
    }
}

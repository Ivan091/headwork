//! The Claude Code stream-json control protocol, as the Claude Agent SDK speaks it: what to send, how the scripted user
//! answers a request, and what a stream shows afterwards. Everything here is pure.

use serde_json::{Value, json};

use super::scenario::Answer;

/// The line that opens a session.
#[must_use]
pub fn initialize_line() -> String {
    json!({
        "type": "control_request",
        "request_id": "init",
        "request": { "subtype": "initialize", "hooks": null },
    })
    .to_string()
}

/// One user turn.
#[must_use]
pub fn user_line(text: &str, session: &str) -> String {
    json!({
        "type": "user",
        "message": { "role": "user", "content": text },
        "parent_tool_use_id": null,
        "session_id": session,
    })
    .to_string()
}

fn success(request_id: &str, response: &Value) -> String {
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request_id, "response": response },
    })
    .to_string()
}

fn failure(request_id: &str, error: &str) -> String {
    json!({
        "type": "control_response",
        "response": { "subtype": "error", "request_id": request_id, "error": error },
    })
    .to_string()
}

/// The lines to send back for one line of the session's stdout: a reply to a control request, nothing for the rest.
#[must_use]
pub fn replies(line: &str, answers: &[Answer]) -> Vec<String> {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    if message.get("type").and_then(Value::as_str) != Some("control_request") {
        return Vec::new();
    }
    let id = message
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let request = message.get("request").unwrap_or(&Value::Null);
    if request.get("subtype").and_then(Value::as_str) != Some("can_use_tool") {
        return vec![failure(id, "unsupported control request")];
    }
    let tool = request
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let input = request.get("input").cloned().unwrap_or(Value::Null);
    let denied = answers
        .iter()
        .any(|answer| answer.deny && answer.tool.as_deref() == Some(tool));
    if denied {
        return vec![success(
            id,
            &json!({ "behavior": "deny", "message": "The user declined." }),
        )];
    }
    let updated = if tool == "AskUserQuestion" {
        with_answers(input, answers)
    } else {
        input
    };
    vec![success(
        id,
        &json!({ "behavior": "allow", "updatedInput": updated }),
    )]
}

fn with_answers(mut input: Value, answers: &[Answer]) -> Value {
    let mut picked = serde_json::Map::new();
    if let Some(questions) = input.get("questions").and_then(Value::as_array) {
        for question in questions {
            let Some(text) = question.get("question").and_then(Value::as_str) else {
                continue;
            };
            if let Some(label) = pick_label(question, answers) {
                picked.insert(text.to_owned(), Value::String(label));
            }
        }
    }
    if let Some(object) = input.as_object_mut() {
        object.insert("answers".to_owned(), Value::Object(picked));
    }
    input
}

/// The label the scripted user picks for one question of an `AskUserQuestion` call.
#[must_use]
pub fn pick_label(question: &Value, answers: &[Answer]) -> Option<String> {
    let labels: Vec<&str> = question
        .get("options")
        .and_then(Value::as_array)
        .map(|options| {
            options
                .iter()
                .filter_map(|option| option.get("label").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    let header = question
        .get("header")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let text = question
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let chosen = answers
        .iter()
        .filter(|answer| answer.tool.is_none())
        .find(|answer| answer_matches(answer, header, text))
        .and_then(|answer| choose(answer, &labels));
    chosen
        .or_else(|| labels.first().copied())
        .map(str::to_owned)
}

fn answer_matches(answer: &Answer, header: &str, question: &str) -> bool {
    let by_header = answer
        .header
        .as_deref()
        .is_some_and(|wanted| wanted.eq_ignore_ascii_case(header));
    let by_question = answer
        .question
        .as_deref()
        .is_some_and(|part| question.contains(part));
    by_header || by_question
}

fn choose<'a>(answer: &Answer, labels: &[&'a str]) -> Option<&'a str> {
    let starts =
        |label: &str, prefix: &str| label.to_lowercase().starts_with(&prefix.to_lowercase());
    if let Some(prefix) = &answer.pick {
        return labels.iter().copied().find(|label| starts(label, prefix));
    }
    if let Some(prefix) = &answer.pick_not {
        return labels.iter().copied().find(|label| !starts(label, prefix));
    }
    None
}

/// A tool call of the session or one of its subagents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUse {
    /// The tool's full name.
    pub name: String,
    /// When its message arrived.
    pub at: String,
    /// The call's input.
    pub input: Value,
}

/// A `result` message, which ends a turn.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurnResult {
    /// The cumulative cost, when reported.
    pub cost_usd: Option<f64>,
    /// The turns the session reports.
    pub num_turns: Option<u64>,
    /// Whether the turn ended in an error.
    pub is_error: bool,
}

/// What the lines of a stream show so far.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Evidence {
    /// Every tool call, in arrival order.
    pub tools: Vec<ToolUse>,
    /// The text of the main session's last assistant message that has text, with its arrival time.
    pub final_text: Option<(String, String)>,
    /// The last `result` message.
    pub last_result: Option<TurnResult>,
    /// How many `result` messages came.
    pub results: u32,
}

impl Evidence {
    /// Takes one parsed message that arrived at `at`; true when it was a `result`.
    pub fn observe(&mut self, message: &Value, at: &str) -> bool {
        match message.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                self.observe_assistant(message, at);
                false
            }
            Some("result") => {
                self.results += 1;
                self.last_result = Some(TurnResult {
                    cost_usd: message.get("total_cost_usd").and_then(Value::as_f64),
                    num_turns: message.get("num_turns").and_then(Value::as_u64),
                    is_error: message
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                });
                true
            }
            _ => false,
        }
    }

    fn observe_assistant(&mut self, message: &Value, at: &str) {
        let main = message.get("parent_tool_use_id").is_none_or(Value::is_null);
        let Some(blocks) = message
            .pointer("/message/content")
            .and_then(Value::as_array)
        else {
            return;
        };
        let mut text = String::new();
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => self.tools.push(ToolUse {
                    name: block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    at: at.to_owned(),
                    input: block.get("input").cloned().unwrap_or(Value::Null),
                }),
                Some("text") => {
                    if let Some(piece) = block.get("text").and_then(Value::as_str) {
                        text.push_str(piece);
                    }
                }
                _ => {}
            }
        }
        if main && !text.is_empty() {
            self.final_text = Some((text, at.to_owned()));
        }
    }
}

/// The evidence of a kept `stream.jsonl`: one `{"at": ..., "line": ...}` object per line.
#[must_use]
pub fn evidence_of_stream(text: &str) -> Evidence {
    let mut evidence = Evidence::default();
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let at = entry.get("at").and_then(Value::as_str).unwrap_or_default();
        if let Some(message) = entry.get("line") {
            evidence.observe(message, at);
        }
    }
    evidence
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn ask(header: &str, question: &str, labels: &[&str]) -> String {
        let options: Vec<Value> = labels
            .iter()
            .map(|label| json!({ "label": label, "description": "d" }))
            .collect();
        json!({
            "type": "control_request",
            "request_id": "r1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "AskUserQuestion",
                "input": { "questions": [{
                    "question": question, "header": header, "options": options, "multiSelect": false,
                }] },
            },
        })
        .to_string()
    }

    fn answer(header: Option<&str>, question: Option<&str>) -> Answer {
        Answer {
            header: header.map(str::to_owned),
            question: question.map(str::to_owned),
            ..Answer::default()
        }
    }

    fn picked(lines: &[String], question: &str) -> String {
        let reply: Value = serde_json::from_str(&lines[0]).unwrap();
        reply
            .pointer("/response/response/updatedInput/answers")
            .and_then(|answers| answers.get(question))
            .and_then(Value::as_str)
            .unwrap()
            .to_owned()
    }

    #[test]
    fn the_header_matches_case_insensitively_and_pick_matches_a_prefix() {
        let mut entry = answer(Some("allow"), None);
        entry.pick = Some("allow it".to_owned());
        let lines = replies(
            &ask("Allow", "Run it?", &["Deny", "Allow it once"]),
            &[entry],
        );
        assert_eq!(picked(&lines, "Run it?"), "Allow it once", "label");
    }

    #[test]
    fn a_question_substring_matches() {
        let mut entry = answer(None, Some("Delete the branch"));
        entry.pick = Some("Keep".to_owned());
        let lines = replies(
            &ask(
                "Cleanup",
                "Delete the branch old-work?",
                &["Delete", "Keep"],
            ),
            &[entry],
        );
        assert_eq!(
            picked(&lines, "Delete the branch old-work?"),
            "Keep",
            "label"
        );
    }

    #[test]
    fn pick_not_takes_the_first_other_option() {
        let mut entry = answer(Some("Allow"), None);
        entry.pick_not = Some("allow".to_owned());
        let lines = replies(
            &ask("Allow", "Run it?", &["Allow it", "Decline", "Later"]),
            &[entry],
        );
        assert_eq!(picked(&lines, "Run it?"), "Decline", "label");
    }

    #[test]
    fn the_first_option_is_the_default_without_a_match_or_a_fitting_label() {
        let lines = replies(&ask("Allow", "Run it?", &["Yes", "No"]), &[]);
        assert_eq!(picked(&lines, "Run it?"), "Yes", "no entry");
        let mut entry = answer(Some("Allow"), None);
        entry.pick = Some("zzz".to_owned());
        let lines = replies(&ask("Allow", "Run it?", &["Yes", "No"]), &[entry]);
        assert_eq!(picked(&lines, "Run it?"), "Yes", "no label fits");
    }

    #[test]
    fn the_reply_allows_with_the_input_and_the_answers() {
        let lines = replies(&ask("Allow", "Run it?", &["Yes"]), &[]);
        let reply: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(reply["type"], "control_response", "type");
        assert_eq!(reply["response"]["request_id"], "r1", "id");
        assert_eq!(
            reply["response"]["response"]["behavior"], "allow",
            "behavior"
        );
        let kept = &reply["response"]["response"]["updatedInput"]["questions"][0]["header"];
        assert_eq!(kept, "Allow", "the input is kept");
    }

    #[test]
    fn a_named_tool_is_denied_and_others_are_allowed_unchanged() {
        let request = |tool: &str| {
            json!({
                "type": "control_request", "request_id": "r2",
                "request": { "subtype": "can_use_tool", "tool_name": tool, "input": { "command": "x" } },
            })
            .to_string()
        };
        let entry = Answer {
            tool: Some("Bash".to_owned()),
            deny: true,
            ..Answer::default()
        };
        let denied: Value =
            serde_json::from_str(&replies(&request("Bash"), std::slice::from_ref(&entry))[0])
                .unwrap();
        assert_eq!(denied["response"]["response"]["behavior"], "deny", "denied");
        assert_eq!(
            denied["response"]["response"]["message"], "The user declined.",
            "message"
        );
        let allowed: Value = serde_json::from_str(&replies(&request("Read"), &[entry])[0]).unwrap();
        assert_eq!(
            allowed["response"]["response"]["behavior"], "allow",
            "allowed"
        );
        assert_eq!(
            allowed["response"]["response"]["updatedInput"]["command"], "x",
            "input"
        );
    }

    #[test]
    fn other_lines_get_no_reply() {
        assert!(replies("not json", &[]).is_empty(), "garbage");
        assert!(
            replies(r#"{"type":"assistant"}"#, &[]).is_empty(),
            "assistant"
        );
        assert!(
            replies(r#"{"type":"control_response","response":{}}"#, &[]).is_empty(),
            "ack"
        );
    }

    #[test]
    fn evidence_collects_tool_uses_the_final_text_and_results() {
        let mut evidence = Evidence::default();
        let first = json!({ "type": "assistant", "message": { "content": [
            { "type": "text", "text": "working" },
            { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls" } },
        ] } });
        let sub = json!({ "type": "assistant", "parent_tool_use_id": "t1", "message": { "content": [
            { "type": "text", "text": "subagent words" },
            { "type": "tool_use", "id": "t2", "name": "Read", "input": {} },
        ] } });
        let last = json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "done" }] } });
        let result =
            json!({ "type": "result", "total_cost_usd": 0.5, "num_turns": 3, "is_error": false });
        assert!(!evidence.observe(&first, "t1"), "assistant");
        assert!(!evidence.observe(&sub, "t2"), "sub");
        assert!(!evidence.observe(&last, "t3"), "last");
        assert!(evidence.observe(&result, "t4"), "result");
        assert_eq!(evidence.tools.len(), 2, "tools");
        assert_eq!(evidence.tools[0].name, "Bash", "name");
        assert_eq!(
            evidence.final_text,
            Some(("done".to_owned(), "t3".to_owned())),
            "final"
        );
        assert_eq!(evidence.results, 1, "results");
        assert_eq!(evidence.last_result.unwrap().num_turns, Some(3), "turns");
    }

    #[test]
    fn evidence_of_a_kept_stream_reads_its_lines() {
        let text = format!(
            "{}\n{}\nnot json\n",
            json!({ "at": "T1", "line": { "type": "assistant", "message": { "content": [
                { "type": "tool_use", "name": "Bash", "input": {} } ] } } }),
            json!({ "at": "T2", "line": { "type": "result", "is_error": true } }),
        );
        let evidence = evidence_of_stream(&text);
        assert_eq!(evidence.tools[0].at, "T1", "at");
        assert!(evidence.last_result.unwrap().is_error, "error");
    }
}

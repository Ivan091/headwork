//! The desk's and console's tools that have no write action: each runs the same op as its command
//! (`docs/decisions/2027-01-01-cli-and-mcp-parity.md`).

use std::num::NonZeroU32;

use anyhow::{Result, anyhow, bail};
use headwork_core::wip::ColumnKey;
use serde_json::{Value, json};

use super::mcp::{Server, ToolDef, object, to_text};

pub(super) const PARITY_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "comment_list",
        description: "The comments the user left on tasks' pull requests, with their state. Read only.",
        schema: || {
            object(
                json!({
                    "task": { "type": "string", "description": "A task name; every task when absent." },
                    "all": { "type": "boolean", "description": "Also the ones that do not count." },
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "backlog_relate",
        description: "Note on both items that they relate: give `see_also` or `duplicate_of`. Only on the user's words.",
        schema: || {
            object(
                json!({
                    "id": { "type": "integer" },
                    "see_also": { "type": "integer" },
                    "duplicate_of": { "type": "integer", "description": "The item `id` repeats." },
                }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "backlog_done",
        description: "Mark an item no live task works on done. Only on the user's words.",
        schema: || {
            object(
                json!({ "id": { "type": "integer" }, "note": { "type": "string" } }),
                &["id"],
            )
        },
    },
    ToolDef {
        name: "doctor",
        description: "Check this machine's install (`headwork doctor`). Read only.",
        schema: || object(json!({}), &[]),
    },
    ToolDef {
        name: "limit",
        description: "The board columns' WIP limits: no input shows them; `column` with `limit` or `clear` changes one, only on \
                      the user's words.",
        schema: || {
            object(
                json!({
                    "column": {
                        "type": "string",
                        "description": "analyze, todo, in_progress, needs_you, on_hold, paused or standing.",
                    },
                    "limit": { "type": "integer", "minimum": 1 },
                    "clear": { "type": "boolean" },
                }),
                &[],
            )
        },
    },
    ToolDef {
        name: "numbers",
        description: "Headwork's leverage per project and week (`headwork numbers`).",
        schema: || {
            object(
                json!({
                    "since": { "type": "string", "description": "A span back, a date or an RFC 3339 time." },
                    "no_read": { "type": "boolean", "description": "Do not read the transcripts first." },
                    "record": {
                        "type": "integer",
                        "description": "Store the last finished week as a note on this item; only on the user's words.",
                    },
                }),
                &[],
            )
        },
    },
];

fn given<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|value| !value.is_null())
}

fn word<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn optional_id(args: &Value, key: &str) -> Result<Option<i64>> {
    given(args, key)
        .map(|value| {
            value
                .as_i64()
                .ok_or_else(|| anyhow!("`{key}` must be an integer"))
        })
        .transpose()
}

fn id(args: &Value) -> Result<i64> {
    optional_id(args, "id")?.ok_or_else(|| anyhow!("`id` is required and must be an integer"))
}

impl Server<'_> {
    /// `args` with a `task` given by name replaced by its row id, for the tools that act on one task.
    pub(super) fn task_by_name(&self, tool: &str, args: &Value) -> Result<Value> {
        let mut args = args.clone();
        if matches!(
            tool,
            "task_close" | "task_keep" | "task_drop" | "task_cancel"
        ) && let Some(name) = word(&args, "task")
        {
            let task = self
                .store
                .find_task(name)?
                .ok_or_else(|| anyhow!("no task named `{name}`"))?;
            args["task"] = json!(task.id.0);
        }
        Ok(args)
    }

    pub(super) fn console_comments(&self, args: &Value) -> Result<String> {
        let rows = super::pr_comments::listed(self.store, word(args, "task"), flag(args, "all"))?;
        to_text(&super::pr_comments::json_rows(&rows))
    }

    pub(super) fn console_relate(&mut self, args: &Value) -> Result<String> {
        let (other, relation) = super::backlog::relation_of(
            optional_id(args, "see_also")?,
            optional_id(args, "duplicate_of")?,
        )?;
        let done = super::backlog::relate(self.store, &self.env, id(args)?, other, relation)?;
        Ok(done.text())
    }

    pub(super) fn console_done(&mut self, args: &Value) -> Result<String> {
        let done = super::backlog::finish(self.store, &self.env, id(args)?, word(args, "note"))?;
        Ok(done.text())
    }

    pub(super) fn console_doctor(&self) -> Result<String> {
        super::sandbox::refuse_outside(self.env.home, "the `doctor` tool")?;
        to_text(&super::doctor::on_this_machine(
            self.env.home,
            self.env.exe,
            self.env.home.claude_dir(),
        ))
    }

    pub(super) fn console_limit(&mut self, args: &Value) -> Result<String> {
        let column = word(args, "column")
            .map(str::parse::<ColumnKey>)
            .transpose()?;
        let limit = optional_id(args, "limit")?;
        match (column, limit, flag(args, "clear")) {
            (None, None, false) => {
                let mut shown = Vec::new();
                super::limits::show(self.store, false, &mut shown)?;
                Ok(String::from_utf8(shown)?)
            }
            (Some(column), Some(limit), false) => {
                let limit = u32::try_from(limit)
                    .ok()
                    .and_then(NonZeroU32::new)
                    .ok_or_else(|| anyhow!("`limit` is at least 1"))?;
                super::limits::set(self.store, column, limit, self.env.actor)
            }
            (Some(column), None, true) => super::limits::clear(self.store, column, self.env.actor),
            _ => bail!(
                "give nothing to show, `column` with `limit` to set, or `column` with `clear`"
            ),
        }
    }

    pub(super) fn console_numbers(&mut self, args: &Value) -> Result<String> {
        let record = optional_id(args, "record")?;
        let report = super::numbers::read_and_report(
            self.store,
            self.env.home.claude_dir(),
            &self.env.config.usage,
            word(args, "since"),
            !flag(args, "no_read") && !self.env.home.is_sandbox(),
        )?;
        match record {
            Some(item) => super::numbers::record(self.store, &self.env, &report, item),
            None => Ok(super::numbers::markdown(&report)),
        }
    }
}

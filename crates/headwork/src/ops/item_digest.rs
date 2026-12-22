//! What `item_show` answers an agent: the item's fields and links, and its history only when asked for
//! (`docs/backlog.md`, "Tickets"). `backlog show` and the dashboard show the whole ticket instead.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use headwork_store::{ItemView, Store};
use serde_json::{Value, json};

use super::outputs::OutputsDigest;

/// The sections `item_show` leaves out unless `include` names them.
pub const SECTIONS: [&str; 7] = [
    "recaps", "asks", "reviews", "comments", "reports", "excerpts", "history",
];

/// The word of `include` that names every section.
pub const ALL: &str = "all";

/// The sections one call asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Include(Vec<&'static str>);

impl Include {
    /// The `include` argument of a call: a list of [`SECTIONS`] words or [`ALL`]; none when absent.
    ///
    /// # Errors
    ///
    /// Fails for anything else, naming the words it takes.
    pub fn parse(value: Option<&Value>) -> Result<Self> {
        let refusal = || anyhow!("`include` takes {}, {ALL}", SECTIONS.join(", "));
        let words = match value {
            None | Some(Value::Null) => return Ok(Self::default()),
            Some(Value::Array(words)) => words,
            Some(_) => return Err(refusal()),
        };
        let mut chosen = Vec::new();
        for word in words {
            let word = word.as_str().ok_or_else(refusal)?;
            if word == ALL {
                chosen.extend(SECTIONS);
            } else if let Some(section) = SECTIONS.iter().find(|section| **section == word) {
                chosen.push(*section);
            } else {
                bail!("{}, not `{word}`", refusal());
            }
        }
        Ok(Self(chosen))
    }

    fn has(&self, section: &str) -> bool {
        self.0.contains(&section)
    }
}

/// The JSON of `view`: every field of the item, the sections `include` names, and under `omitted` how many entries each
/// left out section holds. The newest report is always shown.
///
/// # Errors
///
/// Fails when the store does.
pub fn digest(store: &Store, view: &ItemView, include: &Include) -> Result<Value> {
    let item = store.backlog_item(view.id)?;
    let plan = store.backlog_plan(view.id)?;
    let mut outputs = OutputsDigest::of(&view.outputs);
    let mut omitted: BTreeMap<&str, usize> = BTreeMap::new();
    if !include.has("excerpts") {
        let cut = outputs
            .current
            .iter_mut()
            .filter_map(|output| output.excerpt.take())
            .count();
        omitted.insert("excerpts", cut);
    }
    if !include.has("history") {
        omitted.insert("history", outputs.history.len());
        outputs.history.clear();
    }
    let mut shown = serde_json::to_value(view)?;
    let Some(fields) = shown.as_object_mut() else {
        bail!("an item view is not a JSON object");
    };
    for (section, key) in [
        ("recaps", "recaps"),
        ("asks", "asks"),
        ("reviews", "reviews"),
        ("comments", "comments"),
        ("reports", "reports"),
    ] {
        if include.has(section) {
            continue;
        }
        let kept = usize::from(section == "reports");
        if let Some(Value::Array(entries)) = fields.get_mut(key) {
            let cut = entries.len().saturating_sub(kept);
            entries.drain(..cut);
            omitted.insert(section, cut);
        }
        if kept == 0 {
            fields.remove(key);
        }
    }
    omitted.retain(|_, count| *count > 0);
    for (key, value) in [
        (
            "merge",
            json!(plan.merge.map(headwork_core::MergeMode::as_str)),
        ),
        (
            "close",
            json!(plan.close.map(headwork_core::CloseMode::as_str)),
        ),
        (
            "effort",
            json!(plan.effort.map(headwork_core::Effort::as_str)),
        ),
        ("migration", json!(plan.migration)),
        ("scene", json!(plan.scene)),
        ("position", json!(item.position)),
        ("updated_at", json!(store.backlog_updated_at(view.id)?)),
        ("outputs", serde_json::to_value(outputs)?),
    ] {
        fields.insert(key.to_owned(), value);
    }
    if !omitted.is_empty() {
        fields.insert("omitted".to_owned(), serde_json::to_value(omitted)?);
    }
    Ok(shown)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use std::collections::BTreeMap;

    use headwork_core::Actor;
    use headwork_core::backlog::{BacklogActor, BacklogDraft};
    use headwork_store::{
        ItemAsk, ItemComment, ItemRecap, ItemReport, ItemReview, ItemShape, Store,
    };
    use serde_json::json;

    use super::{Include, digest};

    #[test]
    fn the_compact_view_keeps_the_newest_report_and_counts_what_it_left_out() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store
            .add_backlog_item_shaped(
                &BacklogDraft::from_line("demo", "Item"),
                Actor::User,
                BacklogActor::User,
                None,
                &ItemShape::default(),
            )
            .unwrap()
            .id;
        let mut view = store.item_view(id).unwrap();
        view.reports = ["oldest", "middle", "newest"]
            .map(|summary| ItemReport {
                at: String::new(),
                task: "demo-x".to_owned(),
                status: None,
                summary: Some(summary.to_owned()),
                pr: None,
                links: Vec::new(),
            })
            .to_vec();
        let recap = ItemRecap {
            task: "demo-x".to_owned(),
            kind: "done".to_owned(),
            body: String::new(),
            created_at: String::new(),
        };
        let ask = ItemAsk {
            id: 1,
            task: None,
            kind: "question".to_owned(),
            topic: None,
            question: String::new(),
            options: json!([]),
            state: "open".to_owned(),
            answer: None,
            created_at: String::new(),
            answered_at: None,
        };
        let review = ItemReview {
            id: 1,
            task: "demo-x".to_owned(),
            part: None,
            flow: "default".to_owned(),
            level: 1,
            round: 1,
            state: "done".to_owned(),
            requested_at: String::new(),
            finished_at: None,
            outcome: None,
            summary: String::new(),
            findings: BTreeMap::new(),
            findings_total: 0,
            decided: Vec::new(),
        };
        let comment = ItemComment {
            task: "demo-x".to_owned(),
            pr_number: 1,
            pr_url: String::new(),
            kind: "issue".to_owned(),
            author: String::new(),
            body: String::new(),
            path: None,
            line: None,
            created_at: String::new(),
            state: "new".to_owned(),
        };
        view.recaps = vec![recap.clone(), recap];
        view.asks = vec![ask.clone(), ask.clone(), ask];
        view.reviews = vec![review.clone(), review.clone(), review.clone(), review];
        view.comments = vec![
            comment.clone(),
            comment.clone(),
            comment.clone(),
            comment.clone(),
            comment,
        ];
        let shown = digest(&store, &view, &Include::default()).unwrap();
        assert_eq!(shown["reports"].as_array().unwrap().len(), 1, "{shown}");
        assert_eq!(shown["reports"][0]["summary"], "newest", "{shown}");
        assert_eq!(
            shown["omitted"],
            json!({ "reports": 2, "recaps": 2, "asks": 3, "reviews": 4, "comments": 5 }),
            "{shown}"
        );
    }
}

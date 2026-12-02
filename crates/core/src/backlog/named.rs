//! The items a pull request names: `backlog #N` in its title, body or commit messages (`docs/backlog.md`, section 10).

use std::collections::BTreeSet;

const WORD: &str = "backlog";

/// The ids of the items `text` names as `backlog #N`, in ascending order.
///
/// The word `backlog` (any case, not part of a longer word) may be followed by `item` or `items`, a colon, and then a
/// list of `#N` joined by commas, `and`, `&`, `+` or `/`: `backlog #273, #274`, `Backlog items #5 and #6`. A bare `#N`
/// elsewhere names a pull request or an issue, never an item.
#[must_use]
pub fn named_items(text: &str) -> BTreeSet<i64> {
    let lower = text.to_ascii_lowercase();
    let mut found = BTreeSet::new();
    let mut from = 0;
    while let Some(offset) = lower.get(from..).and_then(|rest| rest.find(WORD)) {
        let start = from + offset;
        let end = start + WORD.len();
        from = end;
        let before = lower.get(..start).and_then(|head| head.chars().next_back());
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let Some(tail) = lower.get(end..) else {
            continue;
        };
        found.extend(ids_after(tail));
    }
    found
}

pub(super) fn ids_after(tail: &str) -> Vec<i64> {
    let mut rest = tail.trim_start_matches([' ', '\t']);
    for noise in ["items", "item"] {
        if let Some(after) = rest.strip_prefix(noise) {
            rest = after.trim_start_matches([' ', '\t']);
            break;
        }
    }
    rest = rest
        .strip_prefix(':')
        .map_or(rest, |after| after.trim_start_matches([' ', '\t']));
    let mut ids = Vec::new();
    while let Some(after_hash) = rest.strip_prefix('#') {
        let digits: String = after_hash
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let Ok(id) = digits.parse::<i64>() else {
            break;
        };
        ids.push(id);
        rest = after_hash.get(digits.len()..).unwrap_or("");
        let Some(next) = separator(rest) else {
            break;
        };
        rest = next;
    }
    ids
}

fn separator(rest: &str) -> Option<&str> {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    let after = ["and", ",", "&", "+", "/"]
        .iter()
        .find_map(|joint| trimmed.strip_prefix(joint))?;
    Some(after.trim_start_matches([' ', '\t']))
}

#[cfg(test)]
mod tests {
    use super::named_items;

    fn ids(text: &str) -> Vec<i64> {
        named_items(text).into_iter().collect()
    }

    #[test]
    fn table_of_what_names_an_item() {
        let table: [(&str, Vec<i64>); 12] = [
            ("fix (backlog #273, #274)", vec![273, 274]),
            ("Backlog #5 and #6 and #7", vec![5, 6, 7]),
            ("BACKLOG ITEM #12", vec![12]),
            ("backlog items: #1, #2 & #3", vec![1, 2, 3]),
            ("backlog #9/#10", vec![9, 10]),
            ("closes #141 and fixes #5", vec![]),
            ("mybacklog #4", vec![]),
            ("the backlog is long", vec![]),
            ("backlog #", vec![]),
            ("backlog #4, then #5", vec![4]),
            ("one\nbacklog #8\ntwo\nbacklog #8, #9", vec![8, 9]),
            ("backlog #99999999999999999999", vec![]),
        ];
        for (text, want) in table {
            assert_eq!(ids(text), want, "{text}");
        }
    }
}

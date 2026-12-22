//! Forgiving tool arguments (`docs/backlog.md`, section "Arguments"): before a tool runs, the value of a call is reshaped to
//! what the tool's input schema asks, where only one reading exists.

use serde_json::{Value, json};

/// The list argument that stays as written: one command line string is not a one-word argument vector.
const AS_WRITTEN: &str = "argv";

/// Reshapes `args` by `schema`: a single value where the schema wants a list becomes a list of it, and a numeric string
/// where it wants an integer becomes that integer. Objects and list entries are reshaped the same way. Anything else is
/// left for the tool to refuse.
pub(super) fn shape(schema: &Value, args: &mut Value) {
    if wants(schema, "integer")
        && let Some(number) = args
            .as_str()
            .and_then(|text| text.trim().parse::<i64>().ok())
    {
        *args = json!(number);
    }
    if wants(schema, "array") {
        if !args.is_array() && !args.is_null() {
            *args = Value::Array(vec![args.take()]);
        }
        if let (Some(items), Some(entries)) = (schema.get("items"), args.as_array_mut()) {
            for entry in entries {
                shape(items, entry);
            }
        }
    }
    if let (Some(properties), Some(fields)) = (
        schema.get("properties").and_then(Value::as_object),
        args.as_object_mut(),
    ) {
        for (name, property) in properties {
            if name != AS_WRITTEN
                && let Some(value) = fields.get_mut(name)
            {
                shape(property, value);
            }
        }
    }
}

fn wants(schema: &Value, kind: &str) -> bool {
    match schema.get("type") {
        Some(Value::String(one)) => one == kind,
        Some(Value::Array(several)) => several.iter().any(|one| one == kind),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::shape;

    #[test]
    fn a_call_is_reshaped_only_where_the_schema_leaves_one_reading() {
        let schema = json!({ "type": "object", "properties": {
            "id": { "type": "integer" },
            "parent": { "type": ["integer", "null"] },
            "ids": { "type": "array", "items": { "type": "integer" } },
            "notes": { "type": "array", "items": { "type": "string" } },
            "argv": { "type": "array", "items": { "type": "string" } },
            "items": { "type": "array", "items": { "type": "object", "properties": { "id": { "type": "integer" } } } },
            "text": { "type": "string" },
        }});
        let cases = [
            (json!({ "id": "7" }), json!({ "id": 7 })),
            (json!({ "id": " 7 " }), json!({ "id": 7 })),
            (json!({ "id": "#7" }), json!({ "id": "#7" })),
            (json!({ "parent": "3" }), json!({ "parent": 3 })),
            (json!({ "parent": null }), json!({ "parent": null })),
            (json!({ "ids": 4 }), json!({ "ids": [4] })),
            (json!({ "ids": "4" }), json!({ "ids": [4] })),
            (json!({ "ids": ["4", 5] }), json!({ "ids": [4, 5] })),
            (json!({ "ids": null }), json!({ "ids": null })),
            (json!({ "notes": "one" }), json!({ "notes": ["one"] })),
            (
                json!({ "argv": "cargo test" }),
                json!({ "argv": "cargo test" }),
            ),
            (
                json!({ "items": { "id": "2" } }),
                json!({ "items": [{ "id": 2 }] }),
            ),
            (json!({ "text": "12" }), json!({ "text": "12" })),
        ];
        for (given, expected) in cases {
            let mut shaped = given.clone();
            shape(&schema, &mut shaped);
            assert_eq!(shaped, expected, "{given}");
        }
    }
}

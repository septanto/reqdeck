//! YAML response bodies: parse to a foldable tree and a normalized pretty form.
//!
//! YAML is converted to `serde_json::Value` so the response panel can reuse the
//! foldable [`JsonTree`] (folding, filtering, JSONPath copy, response refs).
//! Non-string mapping keys are stringified; duplicate keys after stringification
//! keep the last value, matching `serde_json`'s map semantics.

use crate::json_tree::JsonTree;
use serde::Deserialize as _;
use serde_json::Value as JsonValue;
use serde_yaml_ng::Value as YamlValue;
use std::sync::Arc;

/// Upper bound on YAML bodies prepared for inspection; larger bodies stay raw.
pub const MAX_YAML_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_YAML_PRETTY_BYTES: usize = 32 * 1024 * 1024;

fn key_to_string(value: &YamlValue) -> String {
    match value {
        YamlValue::Null => "null".to_owned(),
        YamlValue::Bool(flag) => flag.to_string(),
        YamlValue::Number(number) => number.to_string(),
        YamlValue::String(text) => text.clone(),
        // Composite keys are rendered as compact JSON so they stay on one line.
        other => serde_json::to_string(&yaml_to_json(other.clone())).unwrap_or_default(),
    }
}

fn number_to_json(number: &serde_yaml_ng::Number) -> JsonValue {
    if let Some(value) = number.as_i64() {
        JsonValue::from(value)
    } else if let Some(value) = number.as_u64() {
        JsonValue::from(value)
    } else if let Some(value) = number.as_f64() {
        serde_json::Number::from_f64(value)
            .map_or_else(|| JsonValue::String(number.to_string()), JsonValue::Number)
    } else {
        JsonValue::String(number.to_string())
    }
}

/// Convert a parsed YAML value into JSON, preserving mapping order.
pub fn yaml_to_json(value: YamlValue) -> JsonValue {
    match value {
        YamlValue::Null => JsonValue::Null,
        YamlValue::Bool(flag) => JsonValue::Bool(flag),
        YamlValue::Number(number) => number_to_json(&number),
        YamlValue::String(text) => JsonValue::String(text),
        YamlValue::Sequence(items) => {
            JsonValue::Array(items.into_iter().map(yaml_to_json).collect())
        }
        YamlValue::Mapping(mapping) => {
            let mut object = serde_json::Map::new();
            for (key, item) in mapping {
                object.insert(key_to_string(&key), yaml_to_json(item));
            }
            JsonValue::Object(object)
        }
        YamlValue::Tagged(tagged) => yaml_to_json(tagged.value),
    }
}

/// Parse a YAML body into a `serde_json::Value` matching [`prepare_yaml`]'s tree.
///
/// Multi-document streams become a JSON array of documents. Invalid, oversized,
/// or empty input returns `None`.
pub fn parse_yaml_to_json(body: &[u8]) -> Option<JsonValue> {
    let documents = parse_yaml_documents(body)?;
    if documents.len() == 1 {
        documents.into_iter().next().map(yaml_to_json)
    } else {
        Some(JsonValue::Array(
            documents.into_iter().map(yaml_to_json).collect(),
        ))
    }
}

fn parse_yaml_documents(body: &[u8]) -> Option<Vec<YamlValue>> {
    let body = crate::strip_utf8_bom_bytes(body);
    if body.is_empty() || body.len() > MAX_YAML_BYTES {
        return None;
    }
    let mut documents = Vec::new();
    for document in serde_yaml_ng::Deserializer::from_slice(body) {
        let Ok(value) = YamlValue::deserialize(document) else {
            return None;
        };
        documents.push(value);
    }
    (!documents.is_empty()).then_some(documents)
}

/// Parse a YAML body into `(pretty text, foldable tree)`.
///
/// Multi-document streams become a JSON array of documents. Invalid, oversized,
/// or empty input returns `(None, None)` so the caller can fall back to raw text.
pub fn prepare_yaml(body: &[u8]) -> (Option<String>, Option<Arc<JsonTree>>) {
    let Some(documents) = parse_yaml_documents(body) else {
        return (None, None);
    };

    let pretty = if documents.len() == 1 {
        serde_yaml_ng::to_string(&documents[0]).ok()
    } else {
        let mut text = String::new();
        for document in &documents {
            let Ok(rendered) = serde_yaml_ng::to_string(document) else {
                return (None, None);
            };
            text.push_str("---\n");
            text.push_str(&rendered);
            if text.len() > MAX_YAML_PRETTY_BYTES {
                return (None, None);
            }
        }
        Some(text)
    };
    if pretty
        .as_ref()
        .is_some_and(|text| text.len() > MAX_YAML_PRETTY_BYTES)
    {
        return (None, None);
    }

    let json = if documents.len() == 1 {
        yaml_to_json(documents.into_iter().next().unwrap_or(YamlValue::Null))
    } else {
        JsonValue::Array(documents.into_iter().map(yaml_to_json).collect())
    };
    (pretty, Some(Arc::new(JsonTree::from_value(json))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_yaml_into_a_foldable_tree_and_pretty_text() {
        let body = b"name: Ada\nuser:\n  id: 7\n  tags:\n    - admin\n    - ops\nactive: true\nmissing: null\n";
        let (pretty, tree) = prepare_yaml(body);
        let tree = tree.expect("yaml tree");
        assert!(tree.has_foldable_nodes());
        assert_eq!(tree.total_lines(), 12);
        let rows = tree.visible_rows(&Default::default(), "");
        let texts: Vec<String> = rows.iter().map(|row| tree.row_display_text(row)).collect();
        assert_eq!(texts[0], "{");
        assert_eq!(texts[1], "\"name\": \"Ada\",");
        assert_eq!(texts[2], "\"user\": {");
        assert_eq!(texts[3], "\"id\": 7,");
        assert_eq!(texts[4], "\"tags\": [");
        assert_eq!(texts[5], "\"admin\",");
        assert_eq!(texts[7], "]");
        assert_eq!(texts[9], "\"active\": true,");
        assert_eq!(texts[10], "\"missing\": null");
        assert!(pretty.unwrap().contains("name: Ada"));

        // JSONPath copy works on YAML trees too.
        let id_row = rows
            .iter()
            .find(|row| tree.row_display_text(row).contains("\"id\""))
            .unwrap();
        assert_eq!(tree.json_path(id_row.node_id), "$.user.id");
        assert_eq!(tree.copy_value(id_row.node_id), "7");
    }

    #[test]
    fn resolves_anchors_aliases_and_tags() {
        let body = b"base: &b\n  port: 8080\ncopy: *b\ntagged: !!str 7\n";
        let (_, tree) = prepare_yaml(body);
        let tree = tree.expect("yaml tree");
        let rows = tree.visible_rows(&Default::default(), "");
        let texts: Vec<String> = rows.iter().map(|row| tree.row_display_text(row)).collect();
        assert!(texts.iter().any(|text| text.contains("\"port\": 8080")));
        assert!(texts.iter().any(|text| text == "\"tagged\": \"7\""));
        // The alias resolves to the same structure as the anchor.
        let port_rows = texts.iter().filter(|text| text.contains("8080")).count();
        assert_eq!(port_rows, 2);
    }

    #[test]
    fn stringifies_non_string_keys_and_keeps_mapping_order() {
        let body = b"1: one\ntrue: yes\n[1, 2]: seq\nplain: last\n";
        let (_, tree) = prepare_yaml(body);
        let tree = tree.expect("yaml tree");
        let rows = tree.visible_rows(&Default::default(), "");
        let texts: Vec<String> = rows.iter().map(|row| tree.row_display_text(row)).collect();
        assert_eq!(texts[1], "\"1\": \"one\",");
        assert_eq!(texts[2], "\"true\": \"yes\",");
        assert_eq!(texts[3], "\"[1,2]\": \"seq\",");
        assert_eq!(texts[4], "\"plain\": \"last\"");
    }

    #[test]
    fn multi_document_streams_become_an_array() {
        let body = b"---\na: 1\n---\nb: 2\n";
        let (pretty, tree) = prepare_yaml(body);
        let tree = tree.expect("yaml tree");
        let rows = tree.visible_rows(&Default::default(), "");
        assert_eq!(tree.row_display_text(&rows[0]), "[");
        assert_eq!(tree.row_display_text(&rows[1]), "{");
        assert_eq!(tree.row_display_text(&rows[2]), "\"a\": 1");
        assert_eq!(pretty.unwrap().matches("---").count(), 2);
    }

    #[test]
    fn invalid_empty_and_oversized_input_falls_back_to_raw() {
        for body in [
            b"key: [unclosed".as_slice(),
            b"a:\n- b\n c: d\n".as_slice(),
            b"".as_slice(),
        ] {
            let (pretty, tree) = prepare_yaml(body);
            assert!(pretty.is_none() && tree.is_none(), "{body:?}");
        }
        let huge = format!("key: {}\n", "x".repeat(MAX_YAML_BYTES));
        let (pretty, tree) = prepare_yaml(huge.as_bytes());
        assert!(pretty.is_none() && tree.is_none());
    }

    #[test]
    fn scalar_documents_and_numbers_are_converted() {
        let (_, tree) = prepare_yaml(b"42");
        let tree = tree.expect("scalar tree");
        let rows = tree.visible_rows(&Default::default(), "");
        assert_eq!(tree.row_display_text(&rows[0]), "42");

        let (_, tree) = prepare_yaml(b"ratio: 1.5\nbig: 9007199254740993\n");
        let tree = tree.expect("tree");
        let rows = tree.visible_rows(&Default::default(), "");
        assert_eq!(tree.row_display_text(&rows[1]), "\"ratio\": 1.5,");
        assert_eq!(tree.row_display_text(&rows[2]), "\"big\": 9007199254740993");
    }
}

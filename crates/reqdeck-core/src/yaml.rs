//! YAML response bodies: parse to a foldable tree and a normalized pretty form.
//!
//! YAML is converted to `serde_json::Value` so the response panel can reuse the
//! foldable [`JsonTree`] (folding, filtering, JSONPath copy, response refs).
//! Non-string mapping keys are stringified; duplicate keys after stringification
//! keep the last value, matching `serde_json`'s map semantics.

use crate::json_tree::JsonTree;
use serde::de::{self, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde_json::Value as JsonValue;
use serde_yaml_ng::Value as YamlValue;
use serde_yaml_ng::value::{Tag, TaggedValue};
use std::fmt;
use std::io::Write;
use std::sync::Arc;

/// Upper bound on YAML bodies prepared for inspection; larger bodies stay raw.
pub const MAX_YAML_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_YAML_PRETTY_BYTES: usize = 32 * 1024 * 1024;
/// Upper bound on deserialized YAML nodes/bytes to defeat anchor/alias bombs.
pub const MAX_YAML_NODES: usize = 250_000;
pub const MAX_YAML_EXPANDED_BYTES: usize = 32 * 1024 * 1024;

struct YamlBudget {
    nodes_left: usize,
    bytes_left: usize,
}

impl YamlBudget {
    fn new() -> Self {
        Self {
            nodes_left: MAX_YAML_NODES,
            bytes_left: MAX_YAML_EXPANDED_BYTES,
        }
    }

    fn take_node<E: de::Error>(&mut self) -> Result<(), E> {
        if self.nodes_left == 0 {
            return Err(E::custom("YAML node expansion limit exceeded"));
        }
        self.nodes_left -= 1;
        Ok(())
    }

    fn take_bytes<E: de::Error>(&mut self, len: usize) -> Result<(), E> {
        if len > self.bytes_left {
            return Err(E::custom("YAML byte expansion limit exceeded"));
        }
        self.bytes_left -= len;
        Ok(())
    }
}

struct BoundedYamlSeed<'a>(&'a mut YamlBudget);

impl<'de> DeserializeSeed<'de> for BoundedYamlSeed<'_> {
    type Value = YamlValue;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(BoundedYamlVisitor(self.0))
    }
}

struct TagSeed<'a>(&'a mut YamlBudget);

impl<'de> DeserializeSeed<'de> for TagSeed<'_> {
    type Value = Tag;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct TagVisitor<'a>(&'a mut YamlBudget);
        impl Visitor<'_> for TagVisitor<'_> {
            type Value = Tag;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a YAML tag")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                self.0.take_bytes(v.len())?;
                Ok(Tag::new(v))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                self.0.take_bytes(v.len())?;
                Ok(Tag::new(v))
            }
        }
        deserializer.deserialize_identifier(TagVisitor(self.0))
    }
}

struct BoundedYamlVisitor<'a>(&'a mut YamlBudget);

impl<'de> Visitor<'de> for BoundedYamlVisitor<'_> {
    type Value = YamlValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any YAML value")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        self.0.take_node()?;
        Ok(YamlValue::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        self.0.take_node()?;
        Ok(YamlValue::Number(v.into()))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        self.0.take_node()?;
        Ok(YamlValue::Number(v.into()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        self.0.take_node()?;
        Ok(YamlValue::Number(v.into()))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        self.0.take_node()?;
        self.0.take_bytes(v.len())?;
        Ok(YamlValue::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        self.0.take_node()?;
        self.0.take_bytes(v.len())?;
        Ok(YamlValue::String(v))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        self.0.take_node()?;
        Ok(YamlValue::Null)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.0.take_node()?;
        Ok(YamlValue::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        self.0.take_node()?;
        let mut out = Vec::new();
        while let Some(elem) = seq.next_element_seed(BoundedYamlSeed(self.0))? {
            out.push(elem);
        }
        Ok(YamlValue::Sequence(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        self.0.take_node()?;
        let mut out = serde_yaml_ng::Mapping::new();
        while let Some(key) = map.next_key_seed(BoundedYamlSeed(self.0))? {
            let val = map.next_value_seed(BoundedYamlSeed(self.0))?;
            out.insert(key, val);
        }
        Ok(YamlValue::Mapping(out))
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Self::Value, A::Error> {
        self.0.take_node()?;
        let (tag, variant) = data.variant_seed(TagSeed(self.0))?;
        let value = variant.newtype_variant_seed(BoundedYamlSeed(self.0))?;
        Ok(YamlValue::Tagged(Box::new(TaggedValue { tag, value })))
    }
}

struct LimitedBuffer {
    buf: Vec<u8>,
    max_bytes: usize,
}

impl LimitedBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
        }
    }
}

impl Write for LimitedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.buf.len().saturating_add(bytes.len()) > self.max_bytes {
            return Err(std::io::Error::other("YAML pretty size limit exceeded"));
        }
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Parse a single YAML document into `serde_json::Value` under node/byte expansion budgets.
pub(crate) fn parse_yaml_str_to_json_bounded(
    source: &str,
) -> Result<JsonValue, serde_yaml_ng::Error> {
    let mut budget = YamlBudget::new();
    let yaml =
        BoundedYamlSeed(&mut budget).deserialize(serde_yaml_ng::Deserializer::from_str(source))?;
    Ok(yaml_to_json(yaml))
}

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
    let mut budget = YamlBudget::new();
    let mut documents = Vec::new();
    for document in serde_yaml_ng::Deserializer::from_slice(body) {
        let Ok(value) = BoundedYamlSeed(&mut budget).deserialize(document) else {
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

    let mut buffer = LimitedBuffer::new(MAX_YAML_PRETTY_BYTES);
    let write_ok = if documents.len() == 1 {
        serde_yaml_ng::to_writer(&mut buffer, &documents[0]).is_ok()
    } else {
        documents.iter().all(|document| {
            buffer.write_all(b"---\n").is_ok()
                && serde_yaml_ng::to_writer(&mut buffer, document).is_ok()
        })
    };
    let pretty = if write_ok {
        String::from_utf8(buffer.buf).ok()
    } else {
        return (None, None);
    };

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

    #[test]
    fn rejects_yaml_alias_bomb_within_budget() {
        let bomb = "\
a: &a [\"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\"]
b: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a]
c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b]
d: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c]
e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d]
f: &f [*e, *e, *e, *e, *e, *e, *e, *e, *e]
g: &g [*f, *f, *f, *f, *f, *f, *f, *f, *f]
";
        let (pretty, tree) = prepare_yaml(bomb.as_bytes());
        assert!(pretty.is_none() && tree.is_none());
        assert!(parse_yaml_to_json(bomb.as_bytes()).is_none());
    }

    #[test]
    fn rejects_tagged_anchor_byte_budget_bypass() {
        // 64 KiB tag aliased 600 times (~38.4 MiB > MAX_YAML_EXPANDED_BYTES) using ~1,200 nodes.
        let tag = "t".repeat(64 * 1024);
        let aliases = std::iter::repeat_n("*a", 600)
            .collect::<Vec<_>>()
            .join(", ");
        let bomb = format!("a: &a !{tag} 1\nb: [{aliases}]\n");

        let err = parse_yaml_str_to_json_bounded(&bomb).unwrap_err();
        assert!(
            format!("{err:#}").contains("YAML byte expansion limit exceeded"),
            "unexpected error: {err:#}"
        );
        let (pretty, tree) = prepare_yaml(bomb.as_bytes());
        assert!(pretty.is_none() && tree.is_none());

        // Normal tagged values still parse cleanly.
        let ok = parse_yaml_str_to_json_bounded("a: !custom 42\n").unwrap();
        assert_eq!(ok["a"], 42);
    }
}

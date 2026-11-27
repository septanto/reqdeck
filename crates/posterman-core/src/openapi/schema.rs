use super::resolve::Resolver;
use serde_json::{Map, Value, json};

pub const MAX_SCHEMA_DEPTH: usize = 16;

/// Synthesize a JSON value for a request body media type object (`content["application/json"]`).
pub fn synthesize_media_value(
    resolver: &mut Resolver<'_>,
    media_type: &Value,
    context: &str,
) -> Option<Value> {
    let obj = media_type.as_object()?;
    if let Some(example) = obj.get("example") {
        return Some(example.clone());
    }
    if let Some(examples) = obj.get("examples").and_then(Value::as_object) {
        for example_entry in examples.values() {
            let resolved = resolver.resolve(example_entry, context);
            if let Some(val) = resolved.get("value") {
                return Some(val.clone());
            }
        }
    }
    let schema = obj.get("schema")?;
    let mut visited = Vec::new();
    Some(synthesize_schema_inner(
        resolver,
        schema,
        0,
        &mut visited,
        true,
        context,
    ))
}

/// Synthesize a JSON value directly from an OpenAPI 3.0 / 3.1 schema.
pub fn synthesize_schema(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    skip_read_only: bool,
    context: &str,
) -> Value {
    let mut visited = Vec::new();
    synthesize_schema_inner(resolver, schema, 0, &mut visited, skip_read_only, context)
}

/// Synthesize a single-line string value for a path, query, header, or cookie parameter.
pub fn parameter_example(resolver: &mut Resolver<'_>, param: &Value, context: &str) -> String {
    if let Some(obj) = param.as_object() {
        if let Some(example) = obj.get("example") {
            return scalar_to_string(example);
        }
        if let Some(examples) = obj.get("examples").and_then(Value::as_object) {
            for entry in examples.values() {
                let resolved = resolver.resolve(entry, context);
                if let Some(val) = resolved.get("value") {
                    return scalar_to_string(val);
                }
            }
        }
        if let Some(schema) = obj.get("schema") {
            let mut visited = Vec::new();
            return parameter_schema_example(resolver, schema, 0, &mut visited, context);
        }
    }
    "example".into()
}

fn parameter_schema_example(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
) -> String {
    if depth >= MAX_SCHEMA_DEPTH {
        return "example".into();
    }
    if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            return "example".into();
        }
        let resolved = resolver.resolve(schema, context);
        visited.push(ref_str.to_owned());
        let out = parameter_schema_example(resolver, &resolved, depth + 1, visited, context);
        visited.pop();
        return out;
    }

    if let Some(val) = explicit_schema_value(schema) {
        return scalar_to_string(&val);
    }

    if let Some(obj) = schema.as_object() {
        for key in ["oneOf", "anyOf", "allOf"] {
            if let Some(branches) = obj.get(key).and_then(Value::as_array)
                && let Some(branch) = pick_non_null_branch(resolver, branches, context)
            {
                return parameter_schema_example(resolver, branch, depth + 1, visited, context);
            }
        }
        let ty = primary_type(obj);
        let format = obj.get("format").and_then(Value::as_str);
        return match ty {
            Some("integer") => "1".into(),
            Some("number") => "1.0".into(),
            Some("boolean") => "true".into(),
            Some("string") => string_for_format(format, "example").into(),
            Some("array") => {
                if let Some(items) = obj.get("items") {
                    parameter_schema_example(resolver, items, depth + 1, visited, context)
                } else {
                    "example".into()
                }
            }
            _ => "example".into(),
        };
    }

    "example".into()
}

fn synthesize_schema_inner(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    depth: usize,
    visited: &mut Vec<String>,
    skip_read_only: bool,
    context: &str,
) -> Value {
    if depth >= MAX_SCHEMA_DEPTH {
        return Value::Object(Map::new());
    }

    if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            // Recursive schema cycle: return empty object instead of infinite recursion.
            return Value::Object(Map::new());
        }
        let resolved = resolver.resolve(schema, context);
        visited.push(ref_str.to_owned());
        let out = synthesize_schema_inner(
            resolver,
            &resolved,
            depth + 1,
            visited,
            skip_read_only,
            context,
        );
        visited.pop();
        return out;
    }

    if let Some(val) = explicit_schema_value(schema) {
        return val;
    }

    let Some(obj) = schema.as_object() else {
        return Value::Null;
    };

    if let Some(all_of) = obj.get("allOf").and_then(Value::as_array) {
        return synthesize_all_of(
            resolver,
            all_of,
            obj,
            depth,
            visited,
            skip_read_only,
            context,
        );
    }

    for combinator in ["oneOf", "anyOf"] {
        if let Some(branches) = obj.get(combinator).and_then(Value::as_array)
            && let Some(branch) = pick_non_null_branch(resolver, branches, context)
        {
            return synthesize_schema_inner(
                resolver,
                branch,
                depth + 1,
                visited,
                skip_read_only,
                context,
            );
        }
    }

    let ty = primary_type(obj).or_else(|| {
        if obj.contains_key("properties") {
            Some("object")
        } else if obj.contains_key("items") {
            Some("array")
        } else {
            None
        }
    });

    match ty {
        Some("object") => {
            let mut result = Map::new();
            synthesize_object_properties(
                resolver,
                obj,
                depth,
                visited,
                skip_read_only,
                context,
                &mut result,
            );
            Value::Object(result)
        }
        Some("array") => {
            if depth + 1 >= MAX_SCHEMA_DEPTH {
                return Value::Array(Vec::new());
            }
            if let Some(items) = obj.get("items") {
                let item = synthesize_schema_inner(
                    resolver,
                    items,
                    depth + 1,
                    visited,
                    skip_read_only,
                    context,
                );
                Value::Array(vec![item])
            } else {
                Value::Array(Vec::new())
            }
        }
        Some("string") => {
            let format = obj.get("format").and_then(Value::as_str);
            Value::String(string_for_format(format, "string").into())
        }
        Some("integer") => json!(0),
        Some("number") => json!(0.0),
        Some("boolean") => json!(true),
        Some("null") => Value::Null,
        _ => Value::Object(Map::new()),
    }
}

fn synthesize_all_of(
    resolver: &mut Resolver<'_>,
    all_of: &[Value],
    parent_obj: &Map<String, Value>,
    depth: usize,
    visited: &mut Vec<String>,
    skip_read_only: bool,
    context: &str,
) -> Value {
    let mut merged = Map::new();
    let mut first_non_object = None;

    for branch in all_of {
        let synthesized = synthesize_schema_inner(
            resolver,
            branch,
            depth + 1,
            visited,
            skip_read_only,
            context,
        );
        match synthesized {
            Value::Object(map) => {
                for (k, v) in map {
                    merged.insert(k, v);
                }
            }
            other if first_non_object.is_none() => {
                first_non_object = Some(other);
            }
            _ => {}
        }
    }

    // Also include any sibling `properties` defined directly alongside `allOf`.
    synthesize_object_properties(
        resolver,
        parent_obj,
        depth,
        visited,
        skip_read_only,
        context,
        &mut merged,
    );

    if !merged.is_empty() {
        Value::Object(merged)
    } else if let Some(val) = first_non_object {
        val
    } else {
        Value::Object(Map::new())
    }
}

fn synthesize_object_properties(
    resolver: &mut Resolver<'_>,
    obj: &Map<String, Value>,
    depth: usize,
    visited: &mut Vec<String>,
    skip_read_only: bool,
    context: &str,
    out: &mut Map<String, Value>,
) {
    let Some(props) = obj.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (name, prop_schema) in props {
        if skip_read_only && is_read_only(resolver, prop_schema, context) {
            continue;
        }
        let val = synthesize_schema_inner(
            resolver,
            prop_schema,
            depth + 1,
            visited,
            skip_read_only,
            context,
        );
        out.insert(name.clone(), val);
    }
}

fn is_read_only(resolver: &mut Resolver<'_>, schema: &Value, context: &str) -> bool {
    if schema.get("readOnly").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if schema.get("$ref").is_some() {
        let resolved = resolver.resolve(schema, context);
        return resolved.get("readOnly").and_then(Value::as_bool) == Some(true);
    }
    false
}

fn explicit_schema_value(schema: &Value) -> Option<Value> {
    let obj = schema.as_object()?;
    if let Some(example) = obj.get("example") {
        return Some(example.clone());
    }
    if let Some(examples) = obj.get("examples").and_then(Value::as_array)
        && let Some(first) = examples.first()
    {
        return Some(first.clone());
    }
    if let Some(c) = obj.get("const") {
        return Some(c.clone());
    }
    if let Some(default) = obj.get("default") {
        return Some(default.clone());
    }
    if let Some(enum_vals) = obj.get("enum").and_then(Value::as_array)
        && let Some(first) = enum_vals.first()
    {
        return Some(first.clone());
    }
    None
}

fn pick_non_null_branch<'a>(
    resolver: &mut Resolver<'_>,
    branches: &'a [Value],
    context: &str,
) -> Option<&'a Value> {
    for branch in branches {
        let resolved = resolver.resolve(branch, context);
        if let Some(obj) = resolved.as_object()
            && primary_type(obj) == Some("null")
        {
            continue;
        }
        return Some(branch);
    }
    branches.first()
}

fn primary_type(obj: &Map<String, Value>) -> Option<&str> {
    match obj.get("type") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item.as_str()
                    && s != "null"
                {
                    return Some(s);
                }
            }
            arr.first().and_then(Value::as_str)
        }
        _ => None,
    }
}

fn string_for_format<'a>(format: Option<&str>, fallback: &'a str) -> &'a str {
    match format {
        Some("uuid") => "00000000-0000-0000-0000-000000000000",
        Some("email") => "user@example.com",
        Some("date") => "2026-01-01",
        Some("date-time") => "2026-01-01T00:00:00Z",
        Some("uri" | "url") => "https://example.com",
        Some("ipv4") => "127.0.0.1",
        _ => fallback,
    }
}

fn scalar_to_string(value: &Value) -> String {
    let raw = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    raw.replace(['\r', '\n'], " ").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_examples_const_default_enum_and_formats() {
        let doc = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "components": {
                "schemas": {
                    "User": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "format": "uuid", "readOnly": true },
                            "email": { "type": "string", "format": "email" },
                            "role": { "type": "string", "enum": ["admin", "member"] },
                            "kind": { "const": "account" },
                            "nickname": { "type": ["string", "null"], "examples": ["sip"] },
                            "age": { "type": "integer", "default": 30 },
                            "createdAt": { "type": "string", "format": "date-time" },
                            "website": { "type": "string", "format": "uri" },
                            "ip": { "type": "string", "format": "ipv4" },
                            "active": { "type": "boolean" },
                            "tags": { "type": "array", "items": { "type": "string" } }
                        }
                    }
                }
            }
        });
        let mut resolver = Resolver::new(&doc);
        let val = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/User" }),
            true,
            "POST /users",
        );
        assert!(
            val.get("id").is_none(),
            "readOnly property should be omitted"
        );
        assert_eq!(val["email"], "user@example.com");
        assert_eq!(val["role"], "admin");
        assert_eq!(val["kind"], "account");
        assert_eq!(val["nickname"], "sip");
        assert_eq!(val["age"], 30);
        assert_eq!(val["createdAt"], "2026-01-01T00:00:00Z");
        assert_eq!(val["website"], "https://example.com");
        assert_eq!(val["ip"], "127.0.0.1");
        assert_eq!(val["active"], true);
        assert_eq!(val["tags"], json!(["string"]));
    }

    #[test]
    fn merges_all_of_and_picks_non_null_one_of_any_of() {
        let doc = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "components": {
                "schemas": {
                    "Base": {
                        "type": "object",
                        "properties": { "name": { "type": "string" } }
                    },
                    "Extended": {
                        "allOf": [
                            { "$ref": "#/components/schemas/Base" },
                            {
                                "type": "object",
                                "properties": {
                                    "choice": {
                                        "oneOf": [
                                            { "type": "null" },
                                            { "type": "integer" }
                                        ]
                                    },
                                    "any": {
                                        "anyOf": [
                                            { "type": "null" },
                                            { "type": "boolean" }
                                        ]
                                    }
                                }
                            }
                        ]
                    }
                }
            }
        });
        let mut resolver = Resolver::new(&doc);
        let val = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/Extended" }),
            true,
            "POST /ext",
        );
        assert_eq!(val["name"], "string");
        assert_eq!(val["choice"], 0);
        assert_eq!(val["any"], true);
    }

    #[test]
    fn recursive_schema_terminates_cleanly() {
        let doc = json!({
            "openapi": "3.0.3",
            "info": { "title": "T", "version": "1" },
            "components": {
                "schemas": {
                    "Node": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string" },
                            "child": { "$ref": "#/components/schemas/Node" },
                            "children": {
                                "type": "array",
                                "items": { "$ref": "#/components/schemas/Node" }
                            }
                        }
                    }
                }
            }
        });
        let mut resolver = Resolver::new(&doc);
        let val = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/Node" }),
            true,
            "POST /nodes",
        );
        assert_eq!(val["label"], "string");
        assert_eq!(val["child"], json!({}));
        assert_eq!(val["children"], json!([{}]));
    }
}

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
    parameter_schema_example_opt(resolver, schema, depth, visited, context)
        .unwrap_or_else(|| "example".into())
}

fn parameter_schema_example_opt(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
) -> Option<String> {
    if depth >= MAX_SCHEMA_DEPTH {
        return None;
    }
    if let Some(val) = explicit_schema_value(schema) {
        return Some(scalar_to_string(&val));
    }
    if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            return None;
        }
        let resolved = resolver.resolve_one(schema, visited, context)?;
        visited.push(ref_str.to_owned());
        let out = parameter_schema_example_opt(resolver, &resolved, depth, visited, context);
        visited.pop();
        return out;
    }

    let obj = schema.as_object()?;

    if let Some(all_of) = obj.get("allOf").and_then(Value::as_array)
        && let Some(val) = parameter_all_of_example(resolver, all_of, obj, depth, visited, context)
    {
        return Some(val);
    }

    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = obj.get(key).and_then(Value::as_array)
            && let Some(branch) = pick_non_null_branch(resolver, branches, context)
        {
            return parameter_schema_example_opt(resolver, branch, depth + 1, visited, context);
        }
    }

    let ty = primary_type(obj);
    let format = obj.get("format").and_then(Value::as_str);
    scalar_example_for_type(resolver, obj, ty, format, depth, visited, context)
}

fn scalar_example_for_type(
    resolver: &mut Resolver<'_>,
    obj: &Map<String, Value>,
    ty: Option<&str>,
    format: Option<&str>,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
) -> Option<String> {
    match ty {
        Some("integer") => Some("1".into()),
        Some("number") => Some("1.0".into()),
        Some("boolean") => Some("true".into()),
        Some("string") => Some(string_for_format(format, "example").into()),
        Some("array") => obj
            .get("items")
            .and_then(|items| {
                parameter_schema_example_opt(resolver, items, depth + 1, visited, context)
            })
            .or_else(|| Some("example".into())),
        _ => format.map(|f| string_for_format(Some(f), "example").into()),
    }
}

fn parameter_all_of_example(
    resolver: &mut Resolver<'_>,
    branches: &[Value],
    parent_obj: &Map<String, Value>,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
) -> Option<String> {
    if depth >= MAX_SCHEMA_DEPTH {
        return None;
    }
    let mut ty: Option<String> = primary_type(parent_obj).map(str::to_owned);
    let mut format: Option<String> = parent_obj
        .get("format")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut items_example: Option<String> = None;
    let mut fallback_example: Option<String> = None;

    for branch in branches {
        let mut hints = ParamHints::default();
        if let Some(explicit) =
            collect_param_hints(resolver, branch, depth + 1, visited, context, &mut hints)
        {
            return Some(explicit);
        }
        if ty.is_none() {
            ty = hints.ty;
        }
        if format.is_none() {
            format = hints.format;
        }
        if items_example.is_none() {
            items_example = hints.items_example;
        }
        if fallback_example.is_none() {
            fallback_example = hints.fallback_example;
        }
    }

    match ty.as_deref() {
        Some("integer") => Some("1".into()),
        Some("number") => Some("1.0".into()),
        Some("boolean") => Some("true".into()),
        Some("string") => Some(string_for_format(format.as_deref(), "example").into()),
        Some("array") => items_example
            .or_else(|| {
                parent_obj.get("items").and_then(|items| {
                    parameter_schema_example_opt(resolver, items, depth + 1, visited, context)
                })
            })
            .or_else(|| Some("example".into())),
        _ => format
            .as_deref()
            .map(|f| string_for_format(Some(f), "example").into())
            .or(fallback_example),
    }
}

#[derive(Default)]
struct ParamHints {
    ty: Option<String>,
    format: Option<String>,
    items_example: Option<String>,
    fallback_example: Option<String>,
}

/// Inspect a single `allOf` branch for parameter synthesis. Returns `Some(val)` immediately
/// if an explicit value (`example`/`examples`/`const`/`default`/`enum`) is found; otherwise
/// populates merged type/format/items hints on `hints`.
fn collect_param_hints(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
    hints: &mut ParamHints,
) -> Option<String> {
    if depth >= MAX_SCHEMA_DEPTH {
        return None;
    }
    if let Some(val) = explicit_schema_value(schema) {
        return Some(scalar_to_string(&val));
    }
    if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            return None;
        }
        let resolved = resolver.resolve_one(schema, visited, context)?;
        visited.push(ref_str.to_owned());
        let out = collect_param_hints(resolver, &resolved, depth, visited, context, hints);
        visited.pop();
        return out;
    }
    let obj = schema.as_object()?;
    if hints.ty.is_none() {
        hints.ty = primary_type(obj).map(str::to_owned);
    }
    if hints.format.is_none() {
        hints.format = obj.get("format").and_then(Value::as_str).map(str::to_owned);
    }
    if hints.items_example.is_none()
        && let Some(items) = obj.get("items")
    {
        hints.items_example =
            parameter_schema_example_opt(resolver, items, depth + 1, visited, context);
    }
    if let Some(nested_all_of) = obj.get("allOf").and_then(Value::as_array) {
        for sub in nested_all_of {
            if let Some(explicit) =
                collect_param_hints(resolver, sub, depth + 1, visited, context, hints)
            {
                return Some(explicit);
            }
        }
    }
    for key in ["oneOf", "anyOf"] {
        if hints.fallback_example.is_none()
            && let Some(branches) = obj.get(key).and_then(Value::as_array)
            && let Some(branch) = pick_non_null_branch(resolver, branches, context)
        {
            hints.fallback_example =
                parameter_schema_example_opt(resolver, branch, depth + 1, visited, context);
        }
    }
    None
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

    if let Some(val) = explicit_schema_value(schema) {
        return val;
    }

    if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            // Recursive schema cycle: return empty object instead of infinite recursion.
            return Value::Object(Map::new());
        }
        let Some(resolved) = resolver.resolve_one(schema, visited, context) else {
            return Value::Object(Map::new());
        };
        visited.push(ref_str.to_owned());
        let out =
            synthesize_schema_inner(resolver, &resolved, depth, visited, skip_read_only, context);
        visited.pop();
        return out;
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

    #[test]
    fn tracks_chained_ref_cycles_preserves_31_siblings_and_inspects_all_all_of_param_branches() {
        let doc = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "components": {
                "schemas": {
                    "Alias1": { "$ref": "#/components/schemas/Alias2" },
                    "Alias2": { "$ref": "#/components/schemas/Node" },
                    "Node": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string" },
                            "backToNode": { "$ref": "#/components/schemas/Node" },
                            "backToAlias": { "$ref": "#/components/schemas/Alias2" }
                        }
                    },
                    "Status": {
                        "type": "string",
                        "enum": ["open", "closed"],
                        "example": "open"
                    },
                    "BodyWithSiblings": {
                        "type": "object",
                        "properties": {
                            "statusDefault": {
                                "$ref": "#/components/schemas/Status",
                                "default": "pending"
                            },
                            "statusExample": {
                                "$ref": "#/components/schemas/Status",
                                "example": "archived"
                            }
                        }
                    }
                }
            }
        });
        let mut resolver = Resolver::new(&doc);

        // Chained `$ref` records intermediate targets on `visited` so cycles terminate on first revisit.
        let chained = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/Alias1" }),
            true,
            "POST /chain",
        );
        assert_eq!(chained["label"], "string");
        assert_eq!(chained["backToNode"], json!({}));
        assert_eq!(chained["backToAlias"], json!({}));

        // OpenAPI 3.1 `default` / `example` siblings alongside `$ref` win over target defaults/enums.
        let siblings = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/BodyWithSiblings" }),
            true,
            "POST /siblings",
        );
        assert_eq!(siblings["statusDefault"], "pending");
        assert_eq!(siblings["statusExample"], "archived");

        // Parameter `allOf` inspects all branches (explicit values + merged type/format hints).
        let param_ref_in_second_branch = json!({
            "name": "status",
            "in": "query",
            "schema": {
                "allOf": [
                    { "description": "Filter status" },
                    { "$ref": "#/components/schemas/Status" }
                ]
            }
        });
        assert_eq!(
            parameter_example(&mut resolver, &param_ref_in_second_branch, "GET /items"),
            "open"
        );

        let param_split_type_format = json!({
            "name": "id",
            "in": "path",
            "schema": {
                "allOf": [
                    { "type": "string" },
                    { "format": "uuid" }
                ]
            }
        });
        assert_eq!(
            parameter_example(&mut resolver, &param_split_type_format, "GET /items/{id}"),
            "00000000-0000-0000-0000-000000000000"
        );

        let param_default_in_second_branch = json!({
            "name": "limit",
            "in": "query",
            "schema": {
                "allOf": [
                    { "type": "integer" },
                    { "default": 25 }
                ]
            }
        });
        assert_eq!(
            parameter_example(&mut resolver, &param_default_in_second_branch, "GET /items"),
            "25"
        );

        let param_sibling_default = json!({
            "name": "status",
            "in": "query",
            "schema": {
                "$ref": "#/components/schemas/Status",
                "default": "draft"
            }
        });
        assert_eq!(
            parameter_example(&mut resolver, &param_sibling_default, "GET /items"),
            "draft"
        );
    }
}

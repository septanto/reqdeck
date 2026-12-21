use super::resolve::Resolver;
use serde_json::{Map, Value, json};

pub const MAX_SCHEMA_DEPTH: usize = 16;
/// Upper bound on schema traversal steps / synthesized JSON nodes per request body
/// to defeat exponential `$ref` DAG amplification.
pub const MAX_SYNTH_NODES: usize = 4_096;
/// Upper bound on estimated raw string/key/scalar bytes per synthesized request body.
pub const MAX_SYNTH_BYTES: usize = 256 * 1024;
/// Upper bound on schema traversal steps per synthesized parameter example.
pub const MAX_PARAM_STEPS: usize = 512;
const MAX_PARAM_BYTES: usize = 16 * 1024;

pub(crate) struct SchemaBudget {
    nodes_left: usize,
    bytes_left: usize,
    exhausted: bool,
}

impl SchemaBudget {
    pub(crate) fn for_body() -> Self {
        Self {
            nodes_left: MAX_SYNTH_NODES,
            bytes_left: MAX_SYNTH_BYTES,
            exhausted: false,
        }
    }

    fn for_param() -> Self {
        Self {
            nodes_left: MAX_PARAM_STEPS,
            bytes_left: MAX_PARAM_BYTES,
            exhausted: false,
        }
    }

    fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    fn has_node(&self) -> bool {
        !self.exhausted && self.nodes_left > 0
    }

    fn take_node(&mut self, resolver: &mut Resolver<'_>, context: &str) -> bool {
        if self.exhausted {
            return false;
        }
        if self.nodes_left == 0 {
            self.mark_exhausted(resolver, context);
            return false;
        }
        self.nodes_left -= 1;
        true
    }

    fn take_bytes(&mut self, len: usize, resolver: &mut Resolver<'_>, context: &str) -> bool {
        if self.exhausted {
            return false;
        }
        if len > self.bytes_left {
            self.mark_exhausted(resolver, context);
            return false;
        }
        self.bytes_left -= len;
        true
    }

    /// Charge nodes and estimated bytes for an explicit schema value (`example`/`default`/etc.)
    /// *before* cloning it, defeating amplification of large examples across a `$ref` DAG.
    fn take_value(&mut self, value: &Value, resolver: &mut Resolver<'_>, context: &str) -> bool {
        let mut stack = vec![value];
        while let Some(current) = stack.pop() {
            if !self.take_node(resolver, context) {
                return false;
            }
            match current {
                Value::String(s) => {
                    if !self.take_bytes(s.len(), resolver, context) {
                        return false;
                    }
                }
                Value::Number(n) => {
                    if !self.take_bytes(n.to_string().len(), resolver, context) {
                        return false;
                    }
                }
                Value::Bool(_) | Value::Null => {
                    if !self.take_bytes(5, resolver, context) {
                        return false;
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        stack.push(item);
                    }
                }
                Value::Object(map) => {
                    for (k, v) in map {
                        if !self.take_bytes(k.len(), resolver, context) {
                            return false;
                        }
                        stack.push(v);
                    }
                }
            }
        }
        true
    }

    fn mark_exhausted(&mut self, resolver: &mut Resolver<'_>, context: &str) {
        self.exhausted = true;
        resolver.warn(format!(
            "Truncated synthesized schema in {context} (exceeded expansion limit)"
        ));
    }
}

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
    let mut budget = SchemaBudget::for_body();
    Some(synthesize_schema_with_budget(
        resolver,
        schema,
        true,
        context,
        &mut budget,
    ))
}

/// Synthesize a JSON value directly from an OpenAPI 3.0 / 3.1 schema.
pub fn synthesize_schema(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    skip_read_only: bool,
    context: &str,
) -> Value {
    let mut budget = SchemaBudget::for_body();
    synthesize_schema_with_budget(resolver, schema, skip_read_only, context, &mut budget)
}

pub(crate) fn synthesize_schema_with_budget(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    skip_read_only: bool,
    context: &str,
    budget: &mut SchemaBudget,
) -> Value {
    let mut visited = Vec::new();
    synthesize_schema_inner(
        resolver,
        schema,
        0,
        &mut visited,
        skip_read_only,
        context,
        budget,
    )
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
            let mut budget = SchemaBudget::for_param();
            return parameter_schema_example(
                resolver,
                schema,
                0,
                &mut visited,
                context,
                &mut budget,
            );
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
    budget: &mut SchemaBudget,
) -> String {
    parameter_schema_example_opt(resolver, schema, depth, visited, context, budget)
        .unwrap_or_else(|| "example".into())
}

fn parameter_schema_example_opt(
    resolver: &mut Resolver<'_>,
    schema: &Value,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
    budget: &mut SchemaBudget,
) -> Option<String> {
    if depth >= MAX_SCHEMA_DEPTH || !budget.take_node(resolver, context) {
        return None;
    }
    if let Some(val) = explicit_schema_value(schema) {
        if !budget.take_value(val, resolver, context) {
            return None;
        }
        return Some(scalar_to_string(val));
    }
    if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            return None;
        }
        let resolved = resolver.resolve_one(schema, visited, context)?;
        visited.push(ref_str.to_owned());
        let out =
            parameter_schema_example_opt(resolver, &resolved, depth, visited, context, budget);
        visited.pop();
        return out;
    }

    let obj = schema.as_object()?;

    if let Some(all_of) = obj.get("allOf").and_then(Value::as_array)
        && let Some(val) =
            parameter_all_of_example(resolver, all_of, obj, depth, visited, context, budget)
    {
        return Some(val);
    }

    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = obj.get(key).and_then(Value::as_array)
            && let Some(branch) = pick_non_null_branch(resolver, branches, context)
        {
            return parameter_schema_example_opt(
                resolver,
                branch,
                depth + 1,
                visited,
                context,
                budget,
            );
        }
    }

    let ty = primary_type(obj);
    let format = obj.get("format").and_then(Value::as_str);
    scalar_example_for_type(resolver, obj, ty, format, depth, visited, context, budget)
}

#[allow(clippy::too_many_arguments)]
fn scalar_example_for_type(
    resolver: &mut Resolver<'_>,
    obj: &Map<String, Value>,
    ty: Option<&str>,
    format: Option<&str>,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
    budget: &mut SchemaBudget,
) -> Option<String> {
    match ty {
        Some("integer") => Some("1".into()),
        Some("number") => Some("1.0".into()),
        Some("boolean") => Some("true".into()),
        Some("string") => Some(string_for_format(format, "example").into()),
        Some("array") => obj
            .get("items")
            .and_then(|items| {
                parameter_schema_example_opt(resolver, items, depth + 1, visited, context, budget)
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
    budget: &mut SchemaBudget,
) -> Option<String> {
    if depth >= MAX_SCHEMA_DEPTH || budget.is_exhausted() {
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
        if budget.is_exhausted() {
            break;
        }
        let mut hints = ParamHints::default();
        if let Some(explicit) = collect_param_hints(
            resolver,
            branch,
            depth + 1,
            visited,
            context,
            budget,
            &mut hints,
        ) {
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
                    parameter_schema_example_opt(
                        resolver,
                        items,
                        depth + 1,
                        visited,
                        context,
                        budget,
                    )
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
    budget: &mut SchemaBudget,
    hints: &mut ParamHints,
) -> Option<String> {
    if depth >= MAX_SCHEMA_DEPTH || !budget.take_node(resolver, context) {
        return None;
    }
    if let Some(val) = explicit_schema_value(schema) {
        if !budget.take_value(val, resolver, context) {
            return None;
        }
        return Some(scalar_to_string(val));
    }
    if let Some(ref_str) = schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            return None;
        }
        let resolved = resolver.resolve_one(schema, visited, context)?;
        visited.push(ref_str.to_owned());
        let out = collect_param_hints(resolver, &resolved, depth, visited, context, budget, hints);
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
            parameter_schema_example_opt(resolver, items, depth + 1, visited, context, budget);
    }
    if let Some(nested_all_of) = obj.get("allOf").and_then(Value::as_array) {
        for sub in nested_all_of {
            if budget.is_exhausted() {
                break;
            }
            if let Some(explicit) =
                collect_param_hints(resolver, sub, depth + 1, visited, context, budget, hints)
            {
                return Some(explicit);
            }
        }
    }
    for key in ["oneOf", "anyOf"] {
        if hints.fallback_example.is_none()
            && !budget.is_exhausted()
            && let Some(branches) = obj.get(key).and_then(Value::as_array)
            && let Some(branch) = pick_non_null_branch(resolver, branches, context)
        {
            hints.fallback_example =
                parameter_schema_example_opt(resolver, branch, depth + 1, visited, context, budget);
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
    budget: &mut SchemaBudget,
) -> Value {
    if depth >= MAX_SCHEMA_DEPTH || !budget.take_node(resolver, context) {
        return Value::Object(Map::new());
    }

    if let Some(val) = explicit_schema_value(schema) {
        if !budget.take_value(val, resolver, context) {
            return Value::Object(Map::new());
        }
        return val.clone();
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
        let out = synthesize_schema_inner(
            resolver,
            &resolved,
            depth,
            visited,
            skip_read_only,
            context,
            budget,
        );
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
            budget,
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
                budget,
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
                budget,
                &mut result,
            );
            Value::Object(result)
        }
        Some("array") => {
            if depth + 1 >= MAX_SCHEMA_DEPTH || !budget.has_node() {
                if !budget.has_node() && !budget.is_exhausted() {
                    budget.mark_exhausted(resolver, context);
                }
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
                    budget,
                );
                Value::Array(vec![item])
            } else {
                Value::Array(Vec::new())
            }
        }
        Some("string") => {
            let format = obj.get("format").and_then(Value::as_str);
            let s = string_for_format(format, "string");
            if !budget.take_bytes(s.len(), resolver, context) {
                return Value::String(String::new());
            }
            Value::String(s.into())
        }
        Some("integer") => json!(0),
        Some("number") => json!(0.0),
        Some("boolean") => json!(true),
        Some("null") => Value::Null,
        _ => Value::Object(Map::new()),
    }
}

#[allow(clippy::too_many_arguments)]
fn synthesize_all_of(
    resolver: &mut Resolver<'_>,
    all_of: &[Value],
    parent_obj: &Map<String, Value>,
    depth: usize,
    visited: &mut Vec<String>,
    skip_read_only: bool,
    context: &str,
    budget: &mut SchemaBudget,
) -> Value {
    let mut merged = Map::new();
    let mut first_non_object = None;

    for branch in all_of {
        if budget.is_exhausted() {
            break;
        }
        let synthesized = synthesize_schema_inner(
            resolver,
            branch,
            depth + 1,
            visited,
            skip_read_only,
            context,
            budget,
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
    if !budget.is_exhausted() {
        synthesize_object_properties(
            resolver,
            parent_obj,
            depth,
            visited,
            skip_read_only,
            context,
            budget,
            &mut merged,
        );
    }

    if !merged.is_empty() {
        Value::Object(merged)
    } else if let Some(val) = first_non_object {
        val
    } else {
        Value::Object(Map::new())
    }
}

#[allow(clippy::too_many_arguments)]
fn synthesize_object_properties(
    resolver: &mut Resolver<'_>,
    obj: &Map<String, Value>,
    depth: usize,
    visited: &mut Vec<String>,
    skip_read_only: bool,
    context: &str,
    budget: &mut SchemaBudget,
    out: &mut Map<String, Value>,
) {
    let Some(props) = obj.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (name, prop_schema) in props {
        if budget.is_exhausted() {
            break;
        }
        if skip_read_only && is_read_only(resolver, prop_schema, context) {
            if !budget.take_node(resolver, context) {
                break;
            }
            continue;
        }
        if !budget.has_node() {
            budget.mark_exhausted(resolver, context);
            break;
        }
        if !budget.take_bytes(name.len(), resolver, context) {
            break;
        }
        let val = synthesize_schema_inner(
            resolver,
            prop_schema,
            depth + 1,
            visited,
            skip_read_only,
            context,
            budget,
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

fn explicit_schema_value(schema: &Value) -> Option<&Value> {
    let obj = schema.as_object()?;
    if let Some(example) = obj.get("example") {
        return Some(example);
    }
    if let Some(examples) = obj.get("examples").and_then(Value::as_array)
        && let Some(first) = examples.first()
    {
        return Some(first);
    }
    if let Some(c) = obj.get("const") {
        return Some(c);
    }
    if let Some(default) = obj.get("default") {
        return Some(default);
    }
    if let Some(enum_vals) = obj.get("enum").and_then(Value::as_array)
        && let Some(first) = enum_vals.first()
    {
        return Some(first);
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

    fn count_json_nodes(value: &Value) -> usize {
        let mut count = 0;
        let mut stack = vec![value];
        while let Some(v) = stack.pop() {
            count += 1;
            match v {
                Value::Array(items) => stack.extend(items),
                Value::Object(map) => stack.extend(map.values()),
                _ => {}
            }
        }
        count
    }

    #[test]
    fn bounds_exponential_property_ref_dag() {
        // 15-level DAG with branching factor 4 would expand to 4^15 (~1.07 billion) nodes unguarded.
        let mut schemas = Map::new();
        for level in 0..15 {
            let next = format!("#/components/schemas/S{}", level + 1);
            schemas.insert(
                format!("S{level}"),
                json!({
                    "type": "object",
                    "properties": {
                        "a": { "$ref": next },
                        "b": { "$ref": next },
                        "c": { "$ref": next },
                        "d": { "$ref": next }
                    }
                }),
            );
        }
        schemas.insert("S15".into(), json!({ "type": "string" }));
        let doc = json!({
            "openapi": "3.0.3",
            "info": { "title": "DAG", "version": "1" },
            "components": { "schemas": schemas }
        });

        let mut resolver = Resolver::new(&doc);
        let val = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/S0" }),
            true,
            "POST /dag",
        );

        assert!(count_json_nodes(&val) <= MAX_SYNTH_NODES);
        assert!(
            resolver
                .warnings
                .iter()
                .any(|w| w.contains("Truncated synthesized schema in POST /dag")),
            "expected truncation warning, got {:?}",
            resolver.warnings
        );
    }

    #[test]
    fn bounds_exponential_all_of_ref_dag_for_body_and_parameter() {
        let mut schemas = Map::new();
        for level in 0..15 {
            let next = format!("#/components/schemas/A{}", level + 1);
            schemas.insert(
                format!("A{level}"),
                json!({
                    "allOf": [
                        { "$ref": next },
                        { "$ref": next },
                        { "$ref": next },
                        { "$ref": next }
                    ]
                }),
            );
        }
        schemas.insert(
            "A15".into(),
            json!({
                "type": "object",
                "properties": { "leaf": { "type": "string" } }
            }),
        );
        let doc = json!({
            "openapi": "3.0.3",
            "info": { "title": "AllOfDAG", "version": "1" },
            "components": { "schemas": schemas }
        });

        let mut resolver = Resolver::new(&doc);
        let _ = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/A0" }),
            true,
            "POST /allof",
        );
        assert!(
            resolver
                .warnings
                .iter()
                .any(|w| w.contains("Truncated synthesized schema in POST /allof")),
            "expected body allOf truncation warning, got {:?}",
            resolver.warnings
        );

        let mut param_resolver = Resolver::new(&doc);
        let param = json!({
            "name": "q",
            "in": "query",
            "schema": { "$ref": "#/components/schemas/A0" }
        });
        let example = parameter_example(&mut param_resolver, &param, "GET /allof");
        assert_eq!(example, "example");
        assert!(
            param_resolver
                .warnings
                .iter()
                .any(|w| w.contains("Truncated synthesized schema in GET /allof")),
            "expected param allOf truncation warning, got {:?}",
            param_resolver.warnings
        );
    }

    #[test]
    fn bounds_amplified_large_example_refs() {
        let big = "x".repeat(32 * 1024);
        let mut props = Map::new();
        for i in 0..32 {
            props.insert(
                format!("p{i}"),
                json!({ "$ref": "#/components/schemas/BigExample" }),
            );
        }
        let doc = json!({
            "openapi": "3.0.3",
            "info": { "title": "BigEx", "version": "1" },
            "components": {
                "schemas": {
                    "BigExample": { "type": "string", "example": big },
                    "Holder": { "type": "object", "properties": props }
                }
            }
        });

        let mut resolver = Resolver::new(&doc);
        let val = synthesize_schema(
            &mut resolver,
            &json!({ "$ref": "#/components/schemas/Holder" }),
            true,
            "POST /big",
        );

        let rendered = serde_json::to_string(&val).unwrap();
        assert!(
            rendered.len() <= MAX_SYNTH_BYTES + 4096,
            "rendered size {} exceeded budget",
            rendered.len()
        );
        assert!(
            resolver
                .warnings
                .iter()
                .any(|w| w.contains("Truncated synthesized schema in POST /big")),
            "expected byte-budget warning, got {:?}",
            resolver.warnings
        );
    }

    #[test]
    fn bounds_multipart_shared_body_budget() {
        let mut schemas = Map::new();
        for level in 0..12 {
            let next = format!("#/components/schemas/M{}", level + 1);
            schemas.insert(
                format!("M{level}"),
                json!({
                    "type": "object",
                    "properties": {
                        "a": { "$ref": next },
                        "b": { "$ref": next },
                        "c": { "$ref": next },
                        "d": { "$ref": next }
                    }
                }),
            );
        }
        schemas.insert("M12".into(), json!({ "type": "string" }));

        let spec_json = json!({
            "openapi": "3.0.3",
            "info": { "title": "MultipartDAG", "version": "1.0" },
            "paths": {
                "/upload": {
                    "post": {
                        "requestBody": {
                            "content": {
                                "multipart/form-data": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "part1": { "$ref": "#/components/schemas/M0" },
                                            "part2": { "$ref": "#/components/schemas/M0" },
                                            "part3": { "$ref": "#/components/schemas/M0" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "components": { "schemas": schemas }
        });

        let spec = crate::openapi::load_spec_str(&spec_json.to_string(), Some("mp"), true).unwrap();
        let plan = crate::openapi::plan_import(
            &spec,
            &crate::openapi::ImportOptions {
                target_folder: std::path::PathBuf::from("mp"),
                generate_env: false,
                env_path: std::path::PathBuf::from("env/mp.env"),
            },
        )
        .unwrap();

        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("Truncated synthesized schema in POST /upload")),
            "expected multipart truncation warning, got {:?}",
            plan.warnings
        );
        assert_eq!(plan.files.len(), 1);
        assert!(plan.files[0].contents.len() < 1024 * 1024);
    }
}

use crate::fs_safe;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{borrow::Cow, collections::HashSet, path::Path};

pub const MAX_SPEC_BYTES: u64 = fs_safe::MAX_TEXT_FILE_BYTES;
pub const MAX_REF_DEPTH: usize = 32;

/// A validated OpenAPI 3.0 / 3.1 specification loaded into memory.
#[derive(Clone, Debug)]
pub struct OpenApiSpec {
    pub title: String,
    pub version: String,
    pub default_slug: String,
    pub root: Value,
}

/// Load and validate an OpenAPI 3.0 / 3.1 file (JSON or YAML) from disk.
pub fn load_spec(path: &Path) -> Result<OpenApiSpec> {
    let source = fs_safe::read_utf8_bounded(
        path,
        MAX_SPEC_BYTES,
        &path.display().to_string(),
        "8 MiB OpenAPI specification limit",
    )?;
    let is_json = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    let hint_stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty());
    load_spec_str(&source, hint_stem, is_json)
}

/// Parse and validate an OpenAPI 3.0 / 3.1 specification from a UTF-8 string.
pub fn load_spec_str(source: &str, hint_stem: Option<&str>, is_json: bool) -> Result<OpenApiSpec> {
    if source.len() as u64 > MAX_SPEC_BYTES {
        bail!("OpenAPI specification exceeds the 8 MiB limit");
    }
    let trimmed = crate::strip_utf8_bom(source);
    let first_non_ws = trimmed.bytes().find(|b| !b.is_ascii_whitespace());

    let root: Value = if is_json {
        serde_json::from_str(trimmed).context("Invalid JSON in OpenAPI specification")?
    } else if first_non_ws == Some(b'{') {
        serde_json::from_str(trimmed)
            .or_else(|_| crate::yaml::parse_yaml_str_to_json_bounded(trimmed))
            .context("Invalid JSON/YAML in OpenAPI specification")?
    } else {
        crate::yaml::parse_yaml_str_to_json_bounded(trimmed)
            .context("Invalid YAML in OpenAPI specification")?
    };

    let Some(obj) = root.as_object() else {
        bail!("Not a valid OpenAPI 3.0/3.1 document (root must be an object)");
    };

    if obj.contains_key("swagger") && !obj.contains_key("openapi") {
        bail!(
            "Swagger 2.0 is not supported; convert the specification to OpenAPI 3.0 or 3.1 first."
        );
    }

    let Some(openapi_version) = obj.get("openapi").and_then(Value::as_str) else {
        bail!("Not a valid OpenAPI 3.0/3.1 document (missing 'openapi' version field)");
    };

    if !openapi_version.starts_with("3.0.") && !openapi_version.starts_with("3.1.") {
        bail!(
            "Unsupported OpenAPI version '{openapi_version}'; only OpenAPI 3.0.x and 3.1.x are supported"
        );
    }

    let info = obj.get("info").and_then(Value::as_object);
    let raw_title = info
        .and_then(|i| i.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title = raw_title.or(hint_stem).unwrap_or("API").to_owned();
    let version = info
        .and_then(|i| i.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let default_slug = super::slugify(raw_title.or(hint_stem).unwrap_or("api"), "api");

    Ok(OpenApiSpec {
        title,
        version,
        default_slug,
        root,
    })
}

/// Resolves local RFC 6901 JSON Pointer `$ref`s with cycle & depth guards.
pub struct Resolver<'a> {
    root: &'a Value,
    pub warnings: Vec<String>,
    seen_warnings: HashSet<String>,
}

impl<'a> Resolver<'a> {
    pub fn new(root: &'a Value) -> Self {
        Self {
            root,
            warnings: Vec::new(),
            seen_warnings: HashSet::new(),
        }
    }

    pub fn warn(&mut self, message: String) {
        if !self.seen_warnings.contains(&message) {
            self.seen_warnings.insert(message.clone());
            self.warnings.push(message);
        }
    }

    /// Resolve a value that may be a `$ref` object, returning the target value.
    /// OpenAPI 3.1 sibling keywords on a `$ref` object override matching fields on the
    /// resolved target object.
    pub fn resolve<'b>(&mut self, value: &'b Value, context: &str) -> Cow<'b, Value>
    where
        'a: 'b,
    {
        let mut visited = Vec::new();
        self.resolve_inner(value, &mut visited, context)
    }

    fn resolve_ref_target(
        &mut self,
        ref_str: &str,
        visited: &[String],
        warn_on_cycle: bool,
        context: &str,
    ) -> Option<&'a Value> {
        if !ref_str.starts_with('#') {
            self.warn(format!("Skipped external $ref '{ref_str}' in {context}"));
            return None;
        }
        if warn_on_cycle && visited.iter().any(|seen| seen == ref_str) {
            self.warn(format!("Skipped circular $ref '{ref_str}' in {context}"));
            return None;
        }
        if visited.len() >= MAX_REF_DEPTH {
            self.warn(format!(
                "Skipped $ref '{ref_str}' in {context} (exceeded max depth {MAX_REF_DEPTH})"
            ));
            return None;
        }
        let Some(target) = resolve_pointer(self.root, ref_str) else {
            self.warn(format!(
                "Could not resolve local $ref '{ref_str}' in {context}"
            ));
            return None;
        };
        Some(target)
    }

    /// Resolve a single `$ref` hop, preserving OpenAPI 3.1 sibling keywords (`default`,
    /// `example`, `examples`, `const`, `summary`, `description`, `readOnly`, etc.).
    /// Callers manage `visited` across chained `$ref`s and nested sub-schemas.
    pub(crate) fn resolve_one<'b>(
        &mut self,
        value: &'b Value,
        visited: &[String],
        context: &str,
    ) -> Option<Cow<'b, Value>>
    where
        'a: 'b,
    {
        let obj = value.as_object()?;
        let ref_str = obj.get("$ref").and_then(Value::as_str)?;
        let target = self.resolve_ref_target(ref_str, visited, false, context)?;
        Some(merge_ref_siblings(obj, Cow::Borrowed(target)))
    }

    /// If `value` is a `$ref`, guard against cycles and max depth, resolve one hop, push onto
    /// `visited`, run `f`, and pop `visited`. Returns `None` if `value` is not a `$ref`.
    pub(crate) fn try_follow_ref<R>(
        &mut self,
        value: &Value,
        visited: &mut Vec<String>,
        context: &str,
        on_blocked: impl FnOnce() -> R,
        f: impl FnOnce(&mut Self, &Value, &mut Vec<String>) -> R,
    ) -> Option<R> {
        let ref_str = value.get("$ref").and_then(Value::as_str)?;
        if visited.iter().any(|seen| seen == ref_str) {
            return Some(on_blocked());
        }
        let Some(resolved) = self.resolve_one(value, visited, context) else {
            return Some(on_blocked());
        };
        visited.push(ref_str.to_owned());
        let out = f(self, &resolved, visited);
        visited.pop();
        Some(out)
    }

    fn resolve_inner<'b>(
        &mut self,
        value: &'b Value,
        visited: &mut Vec<String>,
        context: &str,
    ) -> Cow<'b, Value>
    where
        'a: 'b,
    {
        let Some(obj) = value.as_object() else {
            return Cow::Borrowed(value);
        };
        let Some(ref_str) = obj.get("$ref").and_then(Value::as_str) else {
            return Cow::Borrowed(value);
        };
        let Some(target) = self.resolve_ref_target(ref_str, visited, true, context) else {
            return Cow::Owned(Value::Object(serde_json::Map::new()));
        };

        visited.push(ref_str.to_owned());
        let resolved = self.resolve_inner(target, visited, context);
        visited.pop();

        merge_ref_siblings(obj, resolved)
    }
}

/// Preserve OpenAPI 3.1 sibling keywords (`summary`, `description`, `default`, `example`,
/// `examples`, `const`, `readOnly`, etc.) placed alongside `$ref`.
fn merge_ref_siblings<'b>(
    ref_obj: &serde_json::Map<String, Value>,
    resolved: Cow<'b, Value>,
) -> Cow<'b, Value> {
    if ref_obj.len() <= 1 {
        return resolved;
    }
    let Some(target_obj) = resolved.as_object() else {
        return resolved;
    };
    let mut merged = target_obj.clone();
    for (key, val) in ref_obj {
        if key != "$ref" {
            merged.insert(key.clone(), val.clone());
        }
    }
    Cow::Owned(Value::Object(merged))
}

/// Look up an RFC 6901 JSON Pointer (`#` or `#/a/b/c`) inside `root`.
pub fn resolve_pointer<'a>(root: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer == "#" {
        return Some(root);
    }
    let rest = pointer.strip_prefix("#/")?;
    let mut current = root;
    for raw_segment in rest.split('/') {
        let segment = decode_pointer_segment(raw_segment);
        match current {
            Value::Object(map) => {
                current = map.get(&segment)?;
            }
            Value::Array(items) => {
                let index: usize = segment.parse().ok()?;
                current = items.get(index)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

fn decode_pointer_segment(segment: &str) -> String {
    let percent_decoded = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_else(|_| segment.to_owned());
    // RFC 6901: replace ~1 with / first, then ~0 with ~.
    percent_decoded.replace("~1", "/").replace("~0", "~")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn loads_valid_openapi_30_and_31_json_and_yaml_with_bom() {
        let json_spec = "\u{feff}{\"openapi\":\"3.0.3\",\"info\":{\"title\":\"Pet Store\",\"version\":\"1.0.0\"},\"paths\":{}}";
        let loaded = load_spec_str(json_spec, Some("petstore"), true).unwrap();
        assert_eq!(loaded.title, "Pet Store");
        assert_eq!(loaded.version, "1.0.0");
        assert_eq!(loaded.default_slug, "pet-store");

        let yaml_spec = "\u{feff}openapi: 3.1.0\ninfo:\n  title: Orders API\n  version: 2.1.0\n";
        let loaded = load_spec_str(yaml_spec, None, false).unwrap();
        assert_eq!(loaded.title, "Orders API");
        assert_eq!(loaded.default_slug, "orders-api");
    }

    #[test]
    fn rejects_swagger_20_missing_version_and_oversized_files() {
        let swagger = "swagger: '2.0'\ninfo:\n  title: Legacy\n  version: '1.0'\n";
        let err = load_spec_str(swagger, None, false).unwrap_err();
        assert!(format!("{err:#}").contains("Swagger 2.0 is not supported"));

        let missing = "info:\n  title: NoVersion\n";
        let err = load_spec_str(missing, None, false).unwrap_err();
        assert!(format!("{err:#}").contains("missing 'openapi' version field"));

        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.json");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_SPEC_BYTES + 1).unwrap();
        let err = load_spec(&big).unwrap_err();
        assert!(format!("{err:#}").contains("8 MiB"));
    }

    #[test]
    fn resolves_local_chained_and_escaped_refs_and_siblings() {
        let doc = json!({
            "openapi": "3.1.0",
            "info": { "title": "Test", "version": "1.0" },
            "components": {
                "schemas": {
                    "a/b~c": {
                        "type": "string",
                        "description": "original"
                    },
                    "Alias": {
                        "$ref": "#/components/schemas/a~1b~0c"
                    },
                    "WithSibling": {
                        "$ref": "#/components/schemas/Alias",
                        "description": "overridden"
                    }
                }
            }
        });
        let mut resolver = Resolver::new(&doc);
        let target = resolver.resolve(&doc["components"]["schemas"]["WithSibling"], "test");
        assert_eq!(target["type"], "string");
        assert_eq!(target["description"], "overridden");
        assert!(resolver.warnings.is_empty());
    }

    #[test]
    fn guards_circular_external_and_broken_refs_with_warnings() {
        let doc = json!({
            "openapi": "3.0.3",
            "info": { "title": "Test", "version": "1.0" },
            "components": {
                "schemas": {
                    "A": { "$ref": "#/components/schemas/B" },
                    "B": { "$ref": "#/components/schemas/A" },
                    "External": { "$ref": "./common.yaml#/Error" },
                    "Missing": { "$ref": "#/components/schemas/DoesNotExist" }
                }
            }
        });
        let mut resolver = Resolver::new(&doc);
        let _ = resolver.resolve(&doc["components"]["schemas"]["A"], "POST /a");
        let _ = resolver.resolve(&doc["components"]["schemas"]["External"], "POST /orders");
        let _ = resolver.resolve(&doc["components"]["schemas"]["Missing"], "GET /missing");

        assert!(resolver.warnings.iter().any(|w| w.contains("circular")));
        assert!(
            resolver
                .warnings
                .iter()
                .any(|w| w.contains("external $ref './common.yaml#/Error' in POST /orders"))
        );
        assert!(
            resolver
                .warnings
                .iter()
                .any(|w| w.contains("Could not resolve local $ref"))
        );
    }

    #[test]
    fn rejects_yaml_alias_bomb_in_openapi_spec() {
        let bomb = "\
openapi: \"3.0.3\"
info:
  title: Bomb
  version: \"1.0\"
paths: {}
x-a: &a [\"x\", \"x\", \"x\", \"x\", \"x\", \"x\", \"x\", \"x\", \"x\"]
x-b: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a]
x-c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b]
x-d: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c]
x-e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d]
x-f: &f [*e, *e, *e, *e, *e, *e, *e, *e, *e]
x-g: &g [*f, *f, *f, *f, *f, *f, *f, *f, *f]
";
        let err = load_spec_str(bomb, None, false).unwrap_err();
        assert!(format!("{err:#}").contains("Invalid YAML"), "{err:#}");
    }
}

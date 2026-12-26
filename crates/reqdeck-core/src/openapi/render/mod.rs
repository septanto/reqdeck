mod env;
mod http;

use super::{
    ImportOptions, ImportPlan, OpenApiSpec, PlannedFile, resolve::Resolver, slugify,
    validate_target_paths,
};
use anyhow::Result;
use env::render_env_file;
use http::{collect_parameters, merge_parameters, render_http_file};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

const HTTP_METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

pub(super) struct OperationEntry {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) operation: Value,
    parameters: Vec<Value>,
}

pub(super) enum AuthKind {
    Bearer,
    Basic,
    ApiKeyHeader(String),
    ApiKeyQuery(String),
    ApiKeyCookie(String),
}

const RESERVED_ENV_VARS: &[&str] = &["baseUrl", "token", "basicAuth", "apiKey"];

pub(super) fn is_reserved_env_var(name: &str) -> bool {
    RESERVED_ENV_VARS.contains(&name)
}

pub fn plan_import(spec: &OpenApiSpec, options: &ImportOptions) -> Result<ImportPlan> {
    validate_target_paths(
        &options.target_folder,
        options.generate_env,
        &options.env_path,
    )?;

    let mut resolver = Resolver::new(&spec.root);
    let mut grouped: BTreeMap<String, Vec<OperationEntry>> = BTreeMap::new();
    let mut encountered_tags: Vec<String> = Vec::new();

    if let Some(paths) = spec.root.get("paths").and_then(Value::as_object) {
        for (path_key, raw_path_item) in paths {
            if !path_key.starts_with('/') {
                continue;
            }
            let path_item = resolver.resolve(raw_path_item, path_key).into_owned();
            let Some(path_obj) = path_item.as_object() else {
                continue;
            };

            let path_params =
                collect_parameters(&mut resolver, path_obj.get("parameters"), path_key);

            for &method in HTTP_METHODS {
                let Some(raw_op) = path_obj.get(method) else {
                    continue;
                };
                let context = format!("{} {}", method.to_ascii_uppercase(), path_key);
                let op = resolver.resolve(raw_op, &context).into_owned();
                let Some(op_obj) = op.as_object() else {
                    continue;
                };

                let op_params =
                    collect_parameters(&mut resolver, op_obj.get("parameters"), &context);
                let merged_params = merge_parameters(path_params.clone(), op_params);

                let tag = op_obj
                    .get("tags")
                    .and_then(Value::as_array)
                    .and_then(|tags| tags.first())
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("default")
                    .to_owned();

                if !encountered_tags.contains(&tag) {
                    encountered_tags.push(tag.clone());
                }

                grouped.entry(tag).or_default().push(OperationEntry {
                    method: method.to_ascii_uppercase(),
                    path: path_key.clone(),
                    operation: op,
                    parameters: merged_params,
                });
            }
        }
    }

    // Order tags: declared top-level tags first, then undeclared encounter order, with "default" last.
    let mut ordered_tags: Vec<String> = Vec::new();
    if let Some(top_tags) = spec.root.get("tags").and_then(Value::as_array) {
        for tag_obj in top_tags {
            if let Some(name) = tag_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && name != "default"
                && grouped.contains_key(name)
                && !ordered_tags.iter().any(|t| t == name)
            {
                ordered_tags.push(name.to_owned());
            }
        }
    }
    for tag in encountered_tags {
        if tag != "default" && !ordered_tags.contains(&tag) {
            ordered_tags.push(tag);
        }
    }
    if grouped.contains_key("default") {
        ordered_tags.push("default".into());
    }

    let mut files = Vec::new();
    let mut used_slugs: HashSet<String> = HashSet::new();
    let mut total_endpoints = 0;

    for tag in ordered_tags {
        let Some(entries) = grouped.remove(&tag) else {
            continue;
        };
        let base_slug = slugify(&tag, "default");
        let slug = deduplicate_slug(&base_slug, &mut used_slugs);
        let file_path = options.target_folder.join(format!("{slug}.http"));
        let endpoint_count = entries.len();
        total_endpoints += endpoint_count;
        let contents = render_http_file(spec, &tag, &entries, &mut resolver);
        files.push(PlannedFile {
            path: file_path,
            contents,
            endpoint_count,
            is_env: false,
        });
    }

    if options.generate_env {
        let env_contents = render_env_file(spec, &options.env_path, &mut resolver);
        files.push(PlannedFile {
            path: options.env_path.clone(),
            contents: env_contents,
            endpoint_count: 0,
            is_env: true,
        });
    }

    Ok(ImportPlan {
        title: spec.title.clone(),
        version: spec.version.clone(),
        endpoint_count: total_endpoints,
        files,
        warnings: resolver.warnings,
    })
}

fn deduplicate_slug(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_ascii_lowercase()) {
        return base.to_owned();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}-{n}");
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}

pub(super) fn replace_brace_templates(
    input: &str,
    mut on_placeholder: impl FnMut(&str, &mut String),
) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            on_placeholder(after[..close].trim(), &mut out);
            rest = &after[close + 1..];
        } else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{env, openapi, parser};
    use std::path::Path;

    #[test]
    fn slugifies_and_handles_windows_reserved_names_and_collisions() {
        assert_eq!(slugify("Pet Store API!", "api"), "pet-store-api");
        assert_eq!(slugify("CON", "api"), "con-api");
        assert_eq!(slugify("nul", "api"), "nul-api");
        assert_eq!(slugify("COM1", "api"), "com1-api");
        assert_eq!(slugify("...", "default"), "default");

        let mut used = HashSet::new();
        assert_eq!(deduplicate_slug("user-admin", &mut used), "user-admin");
        assert_eq!(deduplicate_slug("user-admin", &mut used), "user-admin-2");
        assert_eq!(deduplicate_slug("User-Admin", &mut used), "User-Admin-3");
    }

    #[test]
    fn generates_valid_http_and_env_files_that_roundtrip_through_parser_and_env() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: Petstore API
  version: 1.0.0
servers:
  - url: https://{env}.example.com/v1
    variables:
      env:
        default: api
  - url: http://localhost:8080/v1
    description: Local dev
tags:
  - name: Pets
  - name: Store
security:
  - bearerAuth: []
components:
  securitySchemes:
    bearerAuth:
      type: http
      scheme: bearer
    apiKeyAuth:
      type: apiKey
      in: header
      name: X-API-Key
  parameters:
    StatusParam:
      name: status
      in: query
      required: true
      schema:
        type: string
        enum: [available, pending]
  schemas:
    NewPet:
      type: object
      properties:
        id:
          type: integer
          readOnly: true
        name:
          type: string
          example: Mochi
paths:
  /pets:
    get:
      tags: [Pets]
      summary: List pets
      description: Returns all pets matching the filter.
      parameters:
        - $ref: '#/components/parameters/StatusParam'
        - name: limit
          in: query
          required: false
          schema:
            type: integer
            default: 20
      responses:
        '200':
          description: ok
          content:
            application/json:
              schema:
                type: array
    post:
      tags: [Pets]
      summary: Create pet
      requestBody:
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/NewPet'
      responses:
        '201':
          description: created
  /pets/{petId}:
    parameters:
      - name: petId
        in: path
        required: true
        schema:
          type: integer
          example: 42
    delete:
      tags: [Pets]
      deprecated: true
      security:
        - apiKeyAuth: []
      responses:
        '204':
          description: deleted
  /health:
    get:
      summary: Health check
      security: []
      responses:
        '200':
          description: ok
"#;

        let spec = openapi::load_spec_str(yaml, Some("petstore"), false).unwrap();
        let options = openapi::default_options(&spec);
        let plan = openapi::plan_import(&spec, &options).unwrap();

        assert_eq!(plan.endpoint_count, 4);
        assert_eq!(plan.files.len(), 3); // pets.http, default.http, env/petstore-api.env

        let pets = &plan.files[0];
        assert_eq!(pets.path, Path::new("petstore-api/pets.http"));
        assert_eq!(pets.endpoint_count, 3);
        let blocks = parser::parse(&pets.contents);
        assert_eq!(blocks.len(), 3);
        for block in &blocks {
            assert!(
                block.request.is_ok(),
                "failed to parse: {:?}",
                block.request
            );
        }
        let vars = env::file_variables(&pets.contents).unwrap();
        assert_eq!(vars.get("status").map(String::as_str), Some("available"));
        assert_eq!(vars.get("petId").map(String::as_str), Some("42"));

        let list_req = blocks[0].request.as_ref().unwrap();
        assert_eq!(list_req.method, "GET");
        assert_eq!(list_req.url, "{{baseUrl}}/pets?status={{status}}");
        assert!(pets.contents.contains("# &limit=20"));
        assert!(
            list_req
                .headers
                .contains(&("Authorization".into(), "Bearer {{token}}".into()))
        );

        let create_req = blocks[1].request.as_ref().unwrap();
        assert_eq!(create_req.method, "POST");
        assert!(
            create_req
                .body
                .as_deref()
                .unwrap()
                .contains("\"name\": \"Mochi\"")
        );
        assert!(!create_req.body.as_deref().unwrap().contains("\"id\""));

        let delete_req = blocks[2].request.as_ref().unwrap();
        assert_eq!(delete_req.method, "DELETE");
        assert_eq!(delete_req.url, "{{baseUrl}}/pets/{{petId}}");
        assert!(
            delete_req
                .headers
                .contains(&("X-API-Key".into(), "{{apiKey}}".into()))
        );
        assert!(pets.contents.contains("# DEPRECATED"));

        let default_file = &plan.files[1];
        assert_eq!(default_file.path, Path::new("petstore-api/default.http"));
        let default_blocks = parser::parse(&default_file.contents);
        assert_eq!(default_blocks.len(), 1);
        let health_req = default_blocks[0].request.as_ref().unwrap();
        assert!(
            !health_req
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("authorization")),
            "security: [] should omit Authorization header"
        );

        let env_file = &plan.files[2];
        assert!(env_file.is_env);
        assert_eq!(env_file.path, Path::new("env/petstore-api.env"));
        let parsed_env = env::parse_env(&env_file.contents).unwrap();
        assert_eq!(
            parsed_env.get("baseUrl").map(String::as_str),
            Some("https://api.example.com/v1")
        );
        assert!(
            env_file
                .contents
                .contains("# baseUrl=http://localhost:8080/v1 # Local dev")
        );
    }

    #[test]
    fn relative_server_url_and_interpolation_hazard_emit_warnings() {
        let json = r#"{
            "openapi": "3.1.0",
            "info": { "title": "Hazard", "version": "1.0" },
            "servers": [{ "url": "/api/v1" }],
            "paths": {
                "/templates": {
                    "post": {
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "example": { "greeting": "Hello {{name}}" }
                                }
                            }
                        },
                        "responses": { "200": { "description": "ok" } }
                    }
                }
            }
        }"#;
        let spec = openapi::load_spec_str(json, None, true).unwrap();
        let options = openapi::default_options(&spec);
        let plan = openapi::plan_import(&spec, &options).unwrap();
        let env_file = plan.files.iter().find(|f| f.is_env).unwrap();
        let parsed = env::parse_env(&env_file.contents).unwrap();
        assert_eq!(parsed["baseUrl"], "http://localhost:8080/api/v1");
        assert!(plan.warnings.iter().any(|w| w.contains("relative")));
        assert!(plan.warnings.iter().any(|w| w.contains("{{")));
    }

    #[test]
    fn form_urlencoded_cookie_and_header_params_render_cleanly() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: Forms
  version: 1.0
paths:
  /login:
    post:
      parameters:
        - name: X-Trace
          in: header
          schema:
            type: string
            example: trace-1
        - name: session_id
          in: cookie
          schema:
            type: string
            example: abc
      requestBody:
        content:
          application/x-www-form-urlencoded:
            schema:
              type: object
              properties:
                username:
                  type: string
                  example: alice
                password:
                  type: string
                  example: secret
      responses:
        '200':
          description: ok
"#;
        let spec = openapi::load_spec_str(yaml, None, false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = &plan.files[0];
        let blocks = parser::parse(&http.contents);
        let req = blocks[0].request.as_ref().unwrap();
        assert!(
            req.headers
                .contains(&("X-Trace".into(), "{{X-Trace}}".into()))
        );
        assert!(
            req.headers
                .contains(&("Cookie".into(), "session_id={{session_id}}".into()))
        );
        assert!(req.headers.contains(&(
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into()
        )));
        assert_eq!(
            req.body.as_deref(),
            Some("username=alice&password=secret\n")
        );
    }

    #[test]
    fn sanitizes_multiline_metadata_and_urlencodes_form_bodies() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: "My\nInjected API"
  version: "1.0\nbeta"
servers:
  - url: "https://api.example.com/{stage}"
    variables:
      stage:
        default: "v1\nEXTRA=bad"
paths:
  /submit:
    post:
      tags: ["Auth\nHeader: evil"]
      requestBody:
        content:
          application/x-www-form-urlencoded:
            schema:
              type: object
              properties:
                note:
                  type: string
                  example: "a&b=c d"
      responses:
        '200':
          description: ok
"#;
        let spec = openapi::load_spec_str(yaml, None, false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = plan.files.iter().find(|f| !f.is_env).unwrap();
        let env_file = plan.files.iter().find(|f| f.is_env).unwrap();

        // No injected extra header/env lines from multiline metadata.
        assert!(!http.contents.contains("\nHeader: evil"));
        assert!(!env_file.contents.contains("\nEXTRA=bad"));
        let env_vars = env::parse_env(&env_file.contents).unwrap();
        assert!(env_vars.contains_key("baseUrl"));

        // Form body values are percent-encoded.
        let blocks = parser::parse(&http.contents);
        let req = blocks[0].request.as_ref().unwrap();
        assert_eq!(req.body.as_deref(), Some("note=a%26b%3Dc+d\n"));
    }

    #[test]
    fn deduplicates_security_query_cookie_params_and_falls_back_to_later_security_alternatives() {
        let yaml = r#"
openapi: 3.1.0
info:
  title: Auth Edge Cases
  version: 1.0.0
components:
  securitySchemes:
    mtls:
      type: mutualTLS
    apiKeyQuery:
      type: apiKey
      in: query
      name: api_key
    apiKeyCookie:
      type: apiKey
      in: cookie
      name: sid
    bearerAuth:
      type: http
      scheme: bearer
paths:
  /query-auth:
    get:
      summary: Query auth fallback
      security:
        - mtls: []
        - apiKeyQuery: []
      parameters:
        - name: api_key
          in: query
          required: true
          schema:
            type: string
            example: manual-key
        - name: page
          in: query
          required: true
          schema:
            type: integer
            example: 1
      responses:
        '200':
          description: ok
  /cookie-auth:
    get:
      summary: Cookie auth dedup
      security:
        - apiKeyCookie: []
      parameters:
        - name: sid
          in: cookie
          schema:
            type: string
            example: manual-sid
        - name: theme
          in: cookie
          schema:
            type: string
            example: dark
      responses:
        '200':
          description: ok
  /optional-bearer:
    get:
      summary: Optional bearer fallback
      security:
        - {}
        - bearerAuth: []
      responses:
        '200':
          description: ok
"#;
        let spec = openapi::load_spec_str(yaml, None, false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = plan.files.iter().find(|f| !f.is_env).unwrap();
        let blocks = parser::parse(&http.contents);
        assert_eq!(blocks.len(), 3);

        // Fallback past unsupported `mutualTLS` to `apiKeyQuery`, without duplicating `api_key`.
        let q_req = blocks[0].request.as_ref().unwrap();
        assert_eq!(
            q_req.url,
            "{{baseUrl}}/query-auth?page={{page}}&api_key={{apiKey}}"
        );
        assert_eq!(q_req.url.matches("api_key=").count(), 1);
        let file_vars = env::file_variables(&http.contents).unwrap();
        assert!(!file_vars.contains_key("api_key"));
        assert!(!file_vars.contains_key("sid"));

        // Cookie param matching `apiKeyCookie` is not duplicated.
        let c_req = blocks[1].request.as_ref().unwrap();
        let cookie_header = c_req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert_eq!(cookie_header, "theme={{theme}}; sid={{apiKey}}");

        // Fallback past empty `{}` security alternative picks `bearerAuth`.
        let b_req = blocks[2].request.as_ref().unwrap();
        assert!(
            b_req
                .headers
                .contains(&("Authorization".into(), "Bearer {{token}}".into()))
        );
    }

    #[test]
    fn imports_multipart_and_binary_request_bodies_with_placeholder_warnings() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: Upload API
  version: 1.0.0
servers:
  - url: https://api.example.com
paths:
  /avatar:
    post:
      summary: Upload avatar
      requestBody:
        required: true
        content:
          multipart/form-data:
            schema:
              type: object
              properties:
                title:
                  type: string
                  example: Profile Photo
                file:
                  type: string
                  format: binary
      responses:
        '200':
          description: ok
  /raw:
    put:
      summary: Upload raw bytes
      requestBody:
        required: true
        content:
          application/octet-stream:
            schema:
              type: string
              format: binary
      responses:
        '200':
          description: ok
"#;
        let spec = openapi::load_spec_str(yaml, None, false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = plan.files.iter().find(|f| !f.is_env).unwrap();
        let blocks = parser::parse(&http.contents);
        assert_eq!(blocks.len(), 2);

        let multi = blocks[0].request.as_ref().unwrap();
        let boundary = crate::body::extract_multipart_boundary(&multi.headers).unwrap();
        assert_eq!(boundary, "ReqDeckBoundary");
        let parts =
            crate::body::parse_multipart_body(multi.body.as_deref().unwrap(), &boundary).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0].content,
            crate::body::MultipartPartContent::Text("Profile Photo".into())
        );
        assert_eq!(
            parts[1].content,
            crate::body::MultipartPartContent::BinaryFile("./file.bin".into())
        );

        let raw = blocks[1].request.as_ref().unwrap();
        assert!(
            raw.headers
                .contains(&("Content-Type".into(), "application/octet-stream".into()))
        );
        let directive =
            crate::body::parse_whole_body_file_directive(raw.body.as_deref().unwrap()).unwrap();
        assert_eq!(directive.kind, crate::body::FileDirectiveKind::Binary);
        assert_eq!(directive.path, "./payload.bin");

        assert!(plan.warnings.iter().any(|w| w.contains("./file.bin")));
        assert!(plan.warnings.iter().any(|w| w.contains("./payload.bin")));
    }

    #[test]
    fn multipart_openapi_import_avoids_boundary_collision_and_sanitizes_names_and_separators() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: Collision API
  version: "1.0"
paths:
  /notes:
    post:
      tags: [notes]
      summary: Submit notes
      requestBody:
        required: true
        content:
          multipart/form-data:
            schema:
              type: object
              properties:
                "bad\n\"name\"":
                  type: string
                  example: |
                    line1
                    --ReqDeckBoundary
                    ### Fake Block
                    line2
"#;
        let spec = openapi::load_spec_str(yaml, Some("col"), false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = plan.files.iter().find(|f| !f.is_env).unwrap();
        let blocks = parser::parse(&http.contents);
        // `### Fake Block` was escaped so the file still has exactly 1 request block.
        assert_eq!(blocks.len(), 1);
        let req = blocks[0].request.as_ref().unwrap();
        let boundary = crate::body::extract_multipart_boundary(&req.headers).unwrap();
        assert_ne!(boundary, "ReqDeckBoundary");
        let parts = crate::body::parse_multipart_body(req.body.as_deref().unwrap(), &boundary)
            .expect("generated multipart body must parse cleanly");
        assert_eq!(parts.len(), 1);
        assert!(parts[0].headers[0].1.contains(r#"name="bad \"name\"""#));
        assert!(plan.warnings.iter().any(|w| w.contains("###")));
    }

    #[test]
    fn recursive_array_schema_in_schema_is_binary_does_not_overflow_and_hardens_http_output() {
        let yaml = r##"
openapi: 3.0.3
info:
  title: Safety Test
  version: "1.0"
components:
  schemas:
    NestedArray:
      type: array
      items:
        $ref: '#/components/schemas/NestedArray'
paths:
  /upload:
    post:
      operationId: uploadNested
      description: "@name bad name with spaces"
      parameters:
        - name: "#evil"
          in: header
          schema:
            type: string
        - name: "X-Good"
          in: header
          schema:
            type: string
            example: ok
      requestBody:
        content:
          application/xml:
            schema:
              $ref: '#/components/schemas/NestedArray'
            example: "<root>\n### split\n</root>"
      responses:
        "200":
          description: ok
  /form:
    post:
      operationId: submitForm
      requestBody:
        content:
          application/x-www-form-urlencoded:
            schema:
              type: string
            example: "a=1\n### split"
      responses:
        "200":
          description: ok
"##;
        let spec = openapi::load_spec_str(yaml, Some("safety"), false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("Skipped invalid header parameter '#evil'"))
        );
        let http_file = plan.files.iter().find(|f| !f.is_env).unwrap();
        let parsed = crate::parser::parse_document(&http_file.contents);
        assert_eq!(parsed.blocks.len(), 2, "body ### must not split blocks");
        for block in &parsed.blocks {
            assert!(
                block.request.is_ok(),
                "unexpected error: {:?}",
                block.request
            );
        }
        let req = parsed.blocks[0].request.as_ref().unwrap();
        assert!(req.headers.iter().any(|(k, _)| k == "X-Good"));
        assert!(!req.headers.iter().any(|(k, _)| k == "#evil"));
    }

    #[test]
    fn replace_brace_templates_preserves_unclosed_and_handles_empty_braces() {
        let replace = |input: &str| {
            replace_brace_templates(input, |name, out| {
                out.push('<');
                out.push_str(name);
                out.push('>');
            })
        };
        assert_eq!(replace("/items/{id"), "/items/{id");
        assert_eq!(replace("/a/{id}/b/{rest"), "/a/<id>/b/{rest");
        assert_eq!(replace("/items/{}"), "/items/<>");
        assert_eq!(replace("/items/{ }/next"), "/items/<>/next");
    }
}

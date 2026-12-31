pub mod parse;
pub mod render;

use crate::importer::validate_target_paths;
use anyhow::Result;
use std::path::{Path, PathBuf};

pub use parse::{
    MAX_COLLECTION_BYTES, MAX_FOLDER_DEPTH, PostmanCollection, PostmanEnvironment, load_collection,
    load_collection_str, load_environment, load_environment_str,
};
pub use render::plan_import;

/// User-configurable options for planning a Postman collection import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanImportOptions {
    pub target_folder: PathBuf,
    pub generate_env: bool,
    pub env_path: PathBuf,
    pub blank_secrets: bool,
    pub generate_scripts: bool,
}

/// Kind of file produced by a Postman collection import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlannedFileKind {
    Http,
    Env,
    Script,
}

/// A single `.http`, `.http.js`, or `.env` file to be created by a Postman import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanPlannedFile {
    pub path: PathBuf,
    /// Path relative to `target_folder` for `.http` and `.http.js` files; empty for `.env`.
    pub(crate) relative_path: PathBuf,
    pub contents: String,
    pub request_count: usize,
    pub kind: PlannedFileKind,
}

/// Complete, UI-agnostic plan produced from a Postman collection (+ optional environment).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanImportPlan {
    pub title: String,
    pub environment_name: Option<String>,
    pub request_count: usize,
    pub files: Vec<PostmanPlannedFile>,
    pub warnings: Vec<String>,
}

impl PostmanImportPlan {
    /// Retarget planned `.http`, `.http.js`, and `.env` file paths without re-rendering.
    pub fn retarget(
        &self,
        target_folder: &Path,
        generate_env: bool,
        env_path: &Path,
    ) -> Result<Self> {
        validate_target_paths(target_folder, generate_env, env_path)?;
        let mut files = Vec::with_capacity(self.files.len());
        for base in &self.files {
            match base.kind {
                PlannedFileKind::Env => {
                    if generate_env {
                        let mut env_file = base.clone();
                        env_file.path = env_path.to_path_buf();
                        files.push(env_file);
                    }
                }
                PlannedFileKind::Http | PlannedFileKind::Script => {
                    let mut next = base.clone();
                    next.path = target_folder.join(&base.relative_path);
                    files.push(next);
                }
            }
        }
        Ok(Self {
            title: self.title.clone(),
            environment_name: self.environment_name.clone(),
            request_count: self.request_count,
            files,
            warnings: self.warnings.clone(),
        })
    }
}

/// Result metadata returned after a workspace executes a [`PostmanImportPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanImportSummary {
    pub request_count: usize,
    pub http_file_count: usize,
    pub script_file_count: usize,
    pub env_file: Option<PathBuf>,
    pub first_http_file: Option<PathBuf>,
    pub warning: Option<String>,
}

/// Build default import options for a loaded Postman collection and optional environment.
pub fn default_options(
    collection: &PostmanCollection,
    environment: Option<&PostmanEnvironment>,
) -> PostmanImportOptions {
    let env_slug = environment
        .map(|e| e.default_slug.as_str())
        .unwrap_or(&collection.default_slug);
    PostmanImportOptions {
        target_folder: PathBuf::from(&collection.default_slug),
        generate_env: environment.is_some() || collection.has_variables(),
        env_path: PathBuf::from("env").join(format!("{env_slug}.env")),
        blank_secrets: true,
        generate_scripts: collection.has_scripts(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{env, parser};

    const SAMPLE_COLLECTION: &str = r#"{
      "info": {
        "name": "Petstore API",
        "description": "Sample collection",
        "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
      },
      "auth": {
        "type": "bearer",
        "bearer": [{ "key": "token", "value": "hardcoded-secret-token", "type": "string" }]
      },
      "variable": [
        { "key": "baseUrl", "value": "https://api.petstore.test" },
        { "key": "api_token", "value": "top-secret-123" },
        { "key": "disabledVar", "value": "off", "disabled": true }
      ],
      "event": [
        {
          "listen": "prerequest",
          "script": { "exec": ["pm.environment.set('ts', Date.now());"] }
        }
      ],
      "item": [
        {
          "name": "Health",
          "request": {
            "method": "GET",
            "auth": { "type": "noauth" },
            "url": "{{baseUrl}}/health"
          }
        },
        {
          "name": "Users",
          "item": [
            {
              "name": "Get user",
              "request": {
                "method": "GET",
                "header": [
                  { "key": "Accept", "value": "application/json" },
                  { "key": "X-Debug", "value": "1", "disabled": true }
                ],
                "url": {
                  "raw": "{{baseUrl}}/users/:userId?active=true&role={{role}}",
                  "query": [
                    { "key": "active", "value": "true" },
                    { "key": "role", "value": "{{role}}" },
                    { "key": "includeDeleted", "value": "false", "disabled": true }
                  ],
                  "variable": [
                    { "key": "userId", "value": "42" }
                  ]
                }
              },
              "event": [
                {
                  "listen": "test",
                  "script": {
                    "exec": [
                      "pm.test('status 200', () => {",
                      "  pm.response.to.have.status(200);",
                      "});"
                    ]
                  }
                }
              ]
            },
            {
              "name": "Create user",
              "request": {
                "method": "POST",
                "url": "{{baseUrl}}/users",
                "body": {
                  "mode": "raw",
                  "raw": "{\"name\":\"Ada\",\"role\":\"{{role}}\"}",
                  "options": { "raw": { "language": "json" } }
                }
              }
            }
          ]
        },
        {
          "name": "Admin",
          "auth": {
            "type": "apikey",
            "apikey": [
              { "key": "key", "value": "X-Admin-Key" },
              { "key": "value", "value": "{{adminKey}}" },
              { "key": "in", "value": "header" }
            ]
          },
          "item": [
            {
              "name": "Audit ping",
              "request": { "method": "GET", "url": "{{baseUrl}}/admin/ping" }
            },
            {
              "name": "Roles",
              "item": [
                {
                  "name": "Upload avatar",
                  "request": {
                    "method": "POST",
                    "url": "{{baseUrl}}/admin/roles/avatar",
                    "body": {
                      "mode": "formdata",
                      "formdata": [
                        { "key": "label", "value": "ops", "type": "text" },
                        { "key": "file", "src": "/tmp/avatar.png", "type": "file" }
                      ]
                    }
                  }
                }
              ]
            }
          ]
        },
        {
          "name": "Empty Folder",
          "item": []
        }
      ]
    }"#;

    const SAMPLE_ENV: &str = r#"{
      "name": "Staging",
      "_postman_variable_scope": "environment",
      "values": [
        { "key": "baseUrl", "value": "https://staging.petstore.test", "enabled": true },
        { "key": "api_token", "value": "staging-secret-xyz", "enabled": true, "type": "secret" },
        { "key": "customSecret", "value": "hidden-value", "enabled": true, "type": "secret" },
        { "key": "role", "value": "admin", "enabled": true },
        { "key": "bad var", "value": "ignored", "enabled": true }
      ]
    }"#;

    #[test]
    fn parses_and_plans_nested_folders_env_and_commented_scripts() {
        let col = load_collection_str(SAMPLE_COLLECTION, None).unwrap();
        let pm_env = load_environment_str(SAMPLE_ENV, None).unwrap();
        let options = default_options(&col, Some(&pm_env));
        assert_eq!(options.target_folder, PathBuf::from("petstore-api"));
        assert_eq!(options.env_path, PathBuf::from("env/staging.env"));
        assert!(options.generate_env);
        assert!(options.blank_secrets);
        assert!(options.generate_scripts);

        let plan = plan_import(&col, Some(&pm_env), &options).unwrap();
        assert_eq!(plan.request_count, 5);

        let paths: Vec<String> = plan
            .files
            .iter()
            .map(|f| crate::fs_safe::format_posix_path(&f.path))
            .collect();
        assert!(
            paths.contains(&"petstore-api/requests.http".to_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"petstore-api/users.http".to_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"petstore-api/users.http.js".to_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"petstore-api/admin/requests.http".to_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"petstore-api/admin/roles.http".to_owned()),
            "{paths:?}"
        );
        assert!(paths.contains(&"env/staging.env".to_owned()), "{paths:?}");

        // Every generated `.http` file must parse cleanly with zero errors.
        for file in plan
            .files
            .iter()
            .filter(|f| f.kind == PlannedFileKind::Http)
        {
            let blocks = parser::parse(&file.contents);
            assert_eq!(blocks.len(), file.request_count, "{}", file.path.display());
            for block in &blocks {
                assert!(
                    block.request.is_ok(),
                    "failed to parse {}:\n{}\nerr: {:?}",
                    file.path.display(),
                    file.contents,
                    block.request
                );
            }
        }

        // Users file: path variable `:userId` -> `{{userId}}` + `@userId = 42`,
        // query params preserve `{{role}}`, disabled query/header commented out,
        // hardcoded bearer token replaced with `{{token}}`, `# @name get_user` emitted.
        let users = plan
            .files
            .iter()
            .find(|f| f.path == Path::new("petstore-api/users.http"))
            .unwrap();
        assert!(
            users.contents.contains("@userId = 42"),
            "{}",
            users.contents
        );
        assert!(
            users.contents.contains("# @name get_user"),
            "{}",
            users.contents
        );
        assert!(
            users.contents.contains("GET {{baseUrl}}/users/{{userId}}"),
            "{}",
            users.contents
        );
        assert!(
            users.contents.contains("?active=true"),
            "{}",
            users.contents
        );
        assert!(
            users.contents.contains("&role={{role}}"),
            "{}",
            users.contents
        );
        assert!(
            users.contents.contains("# &includeDeleted=false"),
            "{}",
            users.contents
        );
        assert!(
            users.contents.contains("Authorization: Bearer {{token}}"),
            "{}",
            users.contents
        );
        assert!(
            users.contents.contains("# X-Debug: 1"),
            "{}",
            users.contents
        );
        assert!(!users.contents.contains("hardcoded-secret-token"));

        // Health request used `noauth` so it has no Authorization header.
        let root_http = plan
            .files
            .iter()
            .find(|f| f.path == Path::new("petstore-api/requests.http"))
            .unwrap();
        assert!(!root_http.contents.contains("Authorization:"));

        // Admin folder inherited apikey header `X-Admin-Key: {{adminKey}}` without blanking placeholder.
        let admin_http = plan
            .files
            .iter()
            .find(|f| f.path == Path::new("petstore-api/admin/requests.http"))
            .unwrap();
        assert!(admin_http.contents.contains("X-Admin-Key: {{adminKey}}"));

        // Roles multipart file upload uses `< ./avatar.png`.
        let roles_http = plan
            .files
            .iter()
            .find(|f| f.path == Path::new("petstore-api/admin/roles.http"))
            .unwrap();
        assert!(
            roles_http
                .contents
                .contains("Content-Type: multipart/form-data; boundary=ReqDeckBoundary")
        );
        assert!(roles_http.contents.contains("< ./avatar.png"));

        // Every generated `.http.js` stub has every non-blank line commented out.
        for script_file in plan
            .files
            .iter()
            .filter(|f| f.kind == PlannedFileKind::Script)
        {
            for line in script_file.contents.lines() {
                let trimmed = line.trim();
                assert!(
                    trimmed.is_empty() || trimmed.starts_with("//"),
                    "uncommented line in {}: {line}",
                    script_file.path.display()
                );
            }
        }
        let users_js = plan
            .files
            .iter()
            .find(|f| f.path == Path::new("petstore-api/users.http.js"))
            .unwrap();
        assert!(users_js.contents.contains("// request(\"get_user\", {"));
        assert!(users_js.contents.contains("// beforeEach((req) => {"));

        // Generated `.env` parses cleanly, environment overrides collection, secrets blanked.
        let env_file = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Env)
            .unwrap();
        let parsed_env = env::parse_env(&env_file.contents).unwrap();
        assert_eq!(
            parsed_env.get("baseUrl").map(String::as_str),
            Some("https://staging.petstore.test")
        );
        assert_eq!(parsed_env.get("role").map(String::as_str), Some("admin"));
        assert_eq!(parsed_env.get("api_token").map(String::as_str), Some(""));
        assert_eq!(parsed_env.get("customSecret").map(String::as_str), Some(""));
        assert!(!env_file.contents.contains("staging-secret-xyz"));
        assert!(!env_file.contents.contains("hidden-value"));
        assert!(env_file.contents.contains("# disabledVar=off"));
        assert!(env_file.contents.contains("# bad var=ignored"));
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("Blanked 2 secret-named"))
        );
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("Skipped empty folder 'Empty Folder'"))
        );
    }

    #[test]
    fn supports_urlencoded_graphql_file_and_basic_auth_and_retarget() {
        let json = r#"{
          "info": { "name": "Bodies", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json" },
          "item": [
            {
              "name": "Form login",
              "request": {
                "method": "POST",
                "url": "{{baseUrl}}/login",
                "auth": {
                  "type": "basic",
                  "basic": { "username": "alice", "password": "secret" }
                },
                "body": {
                  "mode": "urlencoded",
                  "urlencoded": [
                    { "key": "user", "value": "{{user}}" },
                    { "key": "scope", "value": "read write" }
                  ]
                }
              }
            },
            {
              "name": "GQL query",
              "request": {
                "method": "POST",
                "url": "{{baseUrl}}/graphql",
                "body": {
                  "mode": "graphql",
                  "graphql": {
                    "query": "query { viewer { id } }",
                    "variables": "{\"limit\": 5}"
                  }
                }
              }
            },
            {
              "name": "Binary upload",
              "request": {
                "method": "PUT",
                "url": "{{baseUrl}}/blob",
                "body": { "mode": "file", "file": { "src": "C:\\temp\\report.pdf" } }
              }
            }
          ]
        }"#;
        let col = load_collection_str(json, None).unwrap();
        let mut opts = default_options(&col, None);
        opts.blank_secrets = false;
        let plan = plan_import(&col, None, &opts).unwrap();
        let http = &plan.files[0];
        assert_eq!(http.path, Path::new("bodies/bodies.http"));
        assert!(
            http.contents
                .contains("Authorization: Basic YWxpY2U6c2VjcmV0")
        );
        assert!(http.contents.contains("user={{user}}&scope=read%20write"));
        assert!(
            http.contents
                .contains("\"query\": \"query { viewer { id } }\"")
        );
        assert!(http.contents.contains("< ./report.pdf"));

        let retargeted = plan
            .retarget(Path::new("custom/dir"), false, Path::new("env/x.env"))
            .unwrap();
        assert_eq!(
            retargeted.files[0].path,
            Path::new("custom/dir/bodies.http")
        );
    }

    #[test]
    fn rejects_invalid_v1_and_swapped_environment_files() {
        assert!(load_collection_str("not json", None).is_err());
        assert!(load_collection_str("[]", None).is_err());
        assert!(
            load_collection_str(r#"{"requests":[],"order":[]}"#, None)
                .unwrap_err()
                .to_string()
                .contains("v1.0")
        );
        assert!(
            load_collection_str(SAMPLE_ENV, None)
                .unwrap_err()
                .to_string()
                .contains("Postman Environment")
        );
        assert!(
            load_environment_str(SAMPLE_COLLECTION, None)
                .unwrap_err()
                .to_string()
                .contains("Postman Collection")
        );
    }

    #[test]
    fn enforces_max_folder_depth_and_escapes_triple_hash_in_body() {
        let mut deep = serde_json::json!({
            "name": "Deep request",
            "request": { "method": "POST", "url": "https://example.test", "body": { "mode": "raw", "raw": "line1\n### injected\nline3" } }
        });
        for i in 0..=MAX_FOLDER_DEPTH {
            deep = serde_json::json!({ "name": format!("f{i}"), "item": [deep] });
        }
        let col_json = serde_json::json!({
            "info": { "name": "Deep" },
            "item": [
                deep,
                {
                    "name": "Safe",
                    "request": {
                        "method": "POST",
                        "url": "https://example.test",
                        "body": { "mode": "raw", "raw": "hello\n### not a separator" }
                    }
                }
            ]
        })
        .to_string();
        let col = load_collection_str(&col_json, None).unwrap();
        assert!(col.warnings.iter().any(|w| w.contains("maximum depth")));
        let opts = default_options(&col, None);
        let plan = plan_import(&col, None, &opts).unwrap();
        let http = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Http)
            .unwrap();
        assert!(http.contents.contains("## # not a separator"));
        let blocks = parser::parse(&http.contents);
        assert_eq!(blocks.len(), 1);
    }

    #[test]
    fn sanitizes_basic_comment_script_terminators_env_quotes_and_multipart_ct() {
        let col_json = serde_json::json!({
            "info": { "name": "Sec" },
            "variable": [
                { "key": "colSecret", "value": "from-col", "type": "secret" },
                { "key": "leadSingle", "value": "'hello" },
                { "key": "leadDouble", "value": "\"a\" b" },
                { "key": "bothQuotes", "value": "\"a'b" },
                { "key": "withNul", "value": "a\0b" }
            ],
            "item": [
                {
                    "name": "Auth and multipart",
                    "request": {
                        "method": "POST",
                        "url": "https://example.test/upload",
                        "auth": {
                            "type": "basic",
                            "basic": {
                                "username": "{{user}}",
                                "password": "super-secret\nINJECTED: 1"
                            }
                        },
                        "body": {
                            "mode": "formdata",
                            "formdata": [
                                {
                                    "key": "note",
                                    "value": "ok",
                                    "type": "text",
                                    "contentType": "text/plain\nX-Injected: yes"
                                }
                            ]
                        }
                    },
                    "event": [
                        {
                            "listen": "test",
                            "script": {
                                "exec": ["// a\u{2028}pwn1();\u{2029}pwn2();\rpwn3();"]
                            }
                        }
                    ]
                }
            ]
        })
        .to_string();

        // Environment overrides `colSecret` without `type: "secret"`; secret flag must persist.
        let env_json = serde_json::json!({
            "name": "Override",
            "values": [
                { "key": "colSecret", "value": "overridden-secret-value", "enabled": true }
            ]
        })
        .to_string();

        // Non-ASCII stem where `len - ".postman_collection".len()` falls mid-codepoint.
        let tricky_stem = format!("é{}", "a".repeat(18));
        assert!(!tricky_stem.is_char_boundary(tricky_stem.len() - ".postman_collection".len()));
        assert_eq!(parse::strip_postman_suffix(&tricky_stem), tricky_stem);

        let col = load_collection_str(&col_json, Some(&tricky_stem)).unwrap();
        let pm_env = load_environment_str(&env_json, None).unwrap();
        let opts = default_options(&col, Some(&pm_env));
        let plan = plan_import(&col, Some(&pm_env), &opts).unwrap();

        let http = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Http)
            .unwrap();
        assert!(!http.contents.contains("super-secret"));
        assert!(!http.contents.contains("\nINJECTED: 1"));
        assert!(
            http.contents
                .contains("# Basic auth (base64 of {{user}}:<redacted>)")
        );
        assert!(
            !http.contents.contains("\nX-Injected: yes"),
            "{}",
            http.contents
        );

        let js = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Script)
            .unwrap();
        for segment in parse::split_js_lines(&js.contents) {
            let trimmed = segment.trim();
            assert!(
                trimmed.is_empty() || trimmed.starts_with("//"),
                "uncommented JS segment: {segment:?}"
            );
        }

        let env_file = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Env)
            .unwrap();
        assert!(!env_file.contents.contains("overridden-secret-value"));
        let parsed = env::parse_env(&env_file.contents).expect(&env_file.contents);
        assert_eq!(parsed.get("colSecret").map(String::as_str), Some(""));
        assert_eq!(parsed.get("leadSingle").map(String::as_str), Some("'hello"));
        assert_eq!(
            parsed.get("leadDouble").map(String::as_str),
            Some("\"a\" b")
        );
        assert_eq!(parsed.get("withNul").map(String::as_str), Some("ab"));
        assert!(!parsed.contains_key("bothQuotes"));
        assert!(env_file.contents.contains("# bothQuotes=\"a'b"));
    }

    #[test]
    fn skips_invalid_headers_and_guards_at_name_descriptions() {
        let col_json = r####"{
            "info": { "name": "Edge Cases", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json" },
            "item": [{
                "name": "### Tricky Request",
                "request": {
                    "method": "GET",
                    "description": "@name hijacked_id",
                    "header": [
                        { "key": "Bad Header:Name", "value": "oops" },
                        { "key": "X-Valid", "value": "" }
                    ],
                    "url": {
                        "protocol": "https",
                        "host": ["api", "example", "test"],
                        "path": ["v1", "items"],
                        "hash": "section-2"
                    }
                }
            }]
        }"####;
        let col = load_collection_str(col_json, None).unwrap();
        let opts = default_options(&col, None);
        let plan = plan_import(&col, None, &opts).unwrap();
        let http = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Http)
            .unwrap();
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("Skipped invalid header name")),
            "{:?}",
            plan.warnings
        );
        assert!(
            http.contents.contains("# - @name hijacked_id"),
            "{}",
            http.contents
        );
        assert!(
            http.contents
                .contains("https://api.example.test/v1/items#section-2"),
            "{}",
            http.contents
        );
        let doc = crate::parser::parse_document(&http.contents);
        assert_eq!(doc.blocks.len(), 1);
        assert!(doc.blocks[0].request.is_ok(), "{:?}", doc.blocks[0].request);
        assert_eq!(doc.blocks[0].request_id, None);
    }
}

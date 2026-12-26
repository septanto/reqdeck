//! Canonical metadata for ReqDeck's `.http` syntax, HTTP methods, standard headers,
//! directives, and snippets.
//!
//! Powers hover tooltips, the Raw-mode `Snippets` menu, the searchable `Syntax`
//! quick-reference popover, and context-aware `.http` autocomplete.

pub use crate::code_editor::snippet::{ExpandedSnippet, expand_snippet};
use crate::parser::Document;
use std::collections::BTreeSet;

/// Logical section used to organize entries in the searchable `.http` Syntax reference popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HttpRefSection {
    Methods,
    Headers,
    VariablesAndChaining,
    DirectivesAndFiles,
    StructureAndQuery,
}

impl HttpRefSection {
    pub const ALL: [Self; 5] = [
        Self::Methods,
        Self::Headers,
        Self::VariablesAndChaining,
        Self::DirectivesAndFiles,
        Self::StructureAndQuery,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Methods => "HTTP Methods",
            Self::Headers => "Common Headers",
            Self::VariablesAndChaining => "Variables & Chaining",
            Self::DirectivesAndFiles => "Directives & Files",
            Self::StructureAndQuery => "Structure & Query",
        }
    }
}

/// Documentation entry for a `.http` method, directive, variable syntax, or structural construct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpSyntaxDoc {
    pub section: HttpRefSection,
    pub name: &'static str,
    pub signature: &'static str,
    pub summary: &'static str,
    pub note: Option<&'static str>,
    pub insert_template: &'static str,
    pub top_level: bool,
}

/// Documentation entry for a common HTTP header, including context-aware value completions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpHeaderDoc {
    pub name: &'static str,
    pub summary: &'static str,
    pub example: &'static str,
    pub values: &'static [(&'static str, &'static str)],
}

/// Category used to group recipes in the `.http` editor Snippets menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HttpSnippetCategory {
    Requests,
    HeadersAndAuth,
    VariablesAndChaining,
    BodyAndFiles,
}

impl HttpSnippetCategory {
    pub const ALL: [Self; 4] = [
        Self::Requests,
        Self::HeadersAndAuth,
        Self::VariablesAndChaining,
        Self::BodyAndFiles,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Requests => "Requests",
            Self::HeadersAndAuth => "Headers & Auth",
            Self::VariablesAndChaining => "Variables & Chaining",
            Self::BodyAndFiles => "Body & Files",
        }
    }
}

/// Reusable `.http` snippet with a single cursor marker (`$0`) or selected placeholder (`${0:default}`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpSnippetTemplate {
    pub id: &'static str,
    pub label: &'static str,
    pub trigger: &'static str,
    pub category: HttpSnippetCategory,
    pub description: &'static str,
    pub body: &'static str,
    pub top_level: bool,
}

pub fn all_syntax_docs() -> &'static [HttpSyntaxDoc] {
    SYNTAX_DOCS
}

pub fn all_headers() -> &'static [HttpHeaderDoc] {
    HEADER_DOCS
}

pub fn all_snippets() -> &'static [HttpSnippetTemplate] {
    SNIPPETS
}

pub fn all_http_versions() -> &'static [(&'static str, &'static str)] {
    HTTP_VERSIONS
}

pub fn lookup_method(name: &str) -> Option<&'static HttpSyntaxDoc> {
    SYNTAX_DOCS
        .iter()
        .find(|doc| doc.section == HttpRefSection::Methods && doc.name.eq_ignore_ascii_case(name))
}

pub fn lookup_header(name: &str) -> Option<&'static HttpHeaderDoc> {
    HEADER_DOCS
        .iter()
        .find(|doc| doc.name.eq_ignore_ascii_case(name))
}

pub fn lookup_syntax(name: &str) -> Option<&'static HttpSyntaxDoc> {
    SYNTAX_DOCS
        .iter()
        .find(|doc| doc.section != HttpRefSection::Methods && doc.name == name)
}

/// Deduplicated `# @name` request IDs declared in `doc`, preserving file order.
pub fn named_request_ids(doc: &Document) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for block in &doc.blocks {
        if let Some(id) = &block.request_id
            && seen.insert(id.as_str())
        {
            out.push(id.clone());
        }
    }
    out
}

/// Build an unexpanded response-body reference template for a `# @name` ID.
pub fn response_ref_template(id: &str) -> String {
    format!("{{{{{id}.response.body.${{0:id}}}}}}")
}

const HTTP_VERSIONS: &[(&str, &str)] = &[
    ("HTTP/1.1", "Standard HTTP/1.1 protocol version"),
    ("HTTP/2", "HTTP/2 multiplexed protocol version"),
    ("HTTP/1.0", "Legacy HTTP/1.0 protocol version"),
];

const SYNTAX_DOCS: &[HttpSyntaxDoc] = &[
    // ── HTTP Methods ──────────────────────────────────────────────────────────
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "GET",
        signature: "GET <url> [HTTP/1.1]",
        summary: "Retrieves a representation of the target resource without modifying server state.",
        note: Some("Safe · Idempotent · Typically no request body"),
        insert_template: "GET ${0:https://api.example.com/resource}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "POST",
        signature: "POST <url> [HTTP/1.1]",
        summary: "Submits an entity to the target resource, often creating a new resource or triggering a state change.",
        note: Some("Not idempotent · Usually paired with Content-Type and body"),
        insert_template: "POST ${0:https://api.example.com/resource}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "PUT",
        signature: "PUT <url> [HTTP/1.1]",
        summary: "Replaces the target resource completely with the request payload.",
        note: Some("Idempotent · Usually paired with Content-Type and body"),
        insert_template: "PUT ${0:https://api.example.com/resource/1}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "PATCH",
        signature: "PATCH <url> [HTTP/1.1]",
        summary: "Applies partial modifications to an existing resource.",
        note: Some("Usually paired with Content-Type: application/json and body"),
        insert_template: "PATCH ${0:https://api.example.com/resource/1}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "DELETE",
        signature: "DELETE <url> [HTTP/1.1]",
        summary: "Deletes the specified resource.",
        note: Some("Idempotent"),
        insert_template: "DELETE ${0:https://api.example.com/resource/1}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "HEAD",
        signature: "HEAD <url> [HTTP/1.1]",
        summary: "Requests only the response status and headers identical to GET, without the response body.",
        note: Some("Safe · Idempotent"),
        insert_template: "HEAD ${0:https://api.example.com/resource}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "OPTIONS",
        signature: "OPTIONS <url> [HTTP/1.1]",
        summary: "Describes communication options and CORS capabilities for the target resource.",
        note: Some("Safe · Idempotent"),
        insert_template: "OPTIONS ${0:https://api.example.com/resource}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "TRACE",
        signature: "TRACE <url> [HTTP/1.1]",
        summary: "Performs a message loop-back test along the path to the target resource.",
        note: Some("Safe · Idempotent"),
        insert_template: "TRACE ${0:https://api.example.com/resource}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::Methods,
        name: "CONNECT",
        signature: "CONNECT <authority> [HTTP/1.1]",
        summary: "Establishes a tunnel to the server identified by the target resource.",
        note: None,
        insert_template: "CONNECT ${0:example.com:443}",
        top_level: false,
    },
    // ── Variables & Chaining ──────────────────────────────────────────────────
    HttpSyntaxDoc {
        section: HttpRefSection::VariablesAndChaining,
        name: "@var",
        signature: "@name = value",
        summary: "Declares a file-scoped variable in the preamble. Available via `{{name}}` across this `.http` file.",
        note: Some("Precedence: Session (vars.set) > File @var > env/*.env"),
        insert_template: "@${0:baseUrl} = https://api.example.com",
        top_level: true,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::VariablesAndChaining,
        name: "{{var}}",
        signature: "{{variable}}",
        summary: "Expands a variable from Session (`vars.set`), File (`@var`), or selected `env/*.env` at send time.",
        note: Some("Hover any placeholder to inspect its winning layer and preview"),
        insert_template: "{{${0:baseUrl}}}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::VariablesAndChaining,
        name: "$env",
        signature: "{{$env.NAME}}",
        summary: "Explicitly reads an OS process environment variable (inserted literally, never re-expanded).",
        note: Some("Secret-named OS env values are masked in tooltips and logs"),
        insert_template: "{{$env.${0:API_KEY}}}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::VariablesAndChaining,
        name: "response.body",
        signature: "{{req.response.body.$.path}}",
        summary: "Extracts a JSON value (or raw body via `{{req.response.body}}`) from a cached `# @name req` response.",
        note: Some("Supports cross-file refs: `{{auth.http#login.response.body.token}}`"),
        insert_template: "{{${0:login}.response.body.token}}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::VariablesAndChaining,
        name: "response.headers",
        signature: "{{req.response.headers.Name}}",
        summary: "Reads a response header (case-insensitive) from a cached `# @name req` response.",
        note: Some("Cached in memory for this session only"),
        insert_template: "{{${0:login}.response.headers.x-request-id}}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::VariablesAndChaining,
        name: "response.status",
        signature: "{{req.response.status}}",
        summary: "Expands to the numeric HTTP status code of a cached `# @name req` response.",
        note: Some("Cached in memory for this session only"),
        insert_template: "{{${0:login}.response.status}}",
        top_level: false,
    },
    // ── Directives & Files ────────────────────────────────────────────────────
    HttpSyntaxDoc {
        section: HttpRefSection::DirectivesAndFiles,
        name: "@name",
        signature: "# @name <request_id>",
        summary: "Names a request block so its latest response can be chained via `{{<id>.response.body.path}}` and targeted by `request(\"<id>\", ...)` in `.http.js`.",
        note: Some(
            "Must appear in the block preamble before the request line · letters, digits, `_`, `-`",
        ),
        insert_template: "# @name ${0:request_id}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::DirectivesAndFiles,
        name: "<",
        signature: "< ./path/to/file.bin",
        summary: "Sends raw file bytes as the request body (or multipart part) without `{{variable}}` interpolation.",
        note: Some(
            "Resolved relative to this `.http` file · must stay inside workspace · 32 MiB cap",
        ),
        insert_template: "< ${0:./payload.bin}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::DirectivesAndFiles,
        name: "<@",
        signature: "<@ ./path/to/template.json",
        summary: "Reads a UTF-8 text file and interpolates `{{variable}}` placeholders before sending.",
        note: Some(
            "Resolved relative to this `.http` file · must stay inside workspace · 8 MiB cap",
        ),
        insert_template: "<@ ${0:./template.json}",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::DirectivesAndFiles,
        name: "boundary",
        signature: "--<boundary> ... --<boundary>--",
        summary: "Delimit parts inside a `multipart/form-data; boundary=<boundary>` request body. Each part has headers, a blank line, then text or `< path`.",
        note: Some("Must close with `--<boundary>--`"),
        insert_template: "--${0:boundary}\nContent-Disposition: form-data; name=\"field\"\n\nvalue\n--boundary--",
        top_level: false,
    },
    // ── Structure & Query ─────────────────────────────────────────────────────
    HttpSyntaxDoc {
        section: HttpRefSection::StructureAndQuery,
        name: "###",
        signature: "### Request Title",
        summary: "Separates independent request blocks in a `.http` file and sets the title shown in Cards view, Quick Finder (`Ctrl+P`), and `ctx.requestName`.",
        note: Some("Blocks parse independently so an error in one does not block sending others"),
        insert_template: "### ${0:New request}\nGET {{baseUrl}}/",
        top_level: true,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::StructureAndQuery,
        name: "query",
        signature: "  ?key=value / &key=value",
        summary: "Multi-line query parameter continuation appended to the request URL before headers. Prefix with `#` to comment out optional parameters.",
        note: Some("Checked before header parsing so values containing `:` stay part of the URL"),
        insert_template: "  ?${0:limit}=25",
        top_level: false,
    },
    HttpSyntaxDoc {
        section: HttpRefSection::StructureAndQuery,
        name: "http_version",
        signature: "HTTP/1.1 | HTTP/2",
        summary: "Optional HTTP protocol version token at the end of a request line.",
        note: Some("Supported: HTTP/1.0, HTTP/1.1, HTTP/2, HTTP/2.0"),
        insert_template: "HTTP/${0:1.1}",
        top_level: false,
    },
];

const HEADER_DOCS: &[HttpHeaderDoc] = &[
    HttpHeaderDoc {
        name: "Authorization",
        summary: "Credentials for authenticating the user agent with the server.",
        example: "Authorization: Bearer {{token}}",
        values: &[
            ("Bearer {{token}}", "Bearer token authentication"),
            (
                "Basic {{credentials}}",
                "Base64-encoded user:pass credentials",
            ),
        ],
    },
    HttpHeaderDoc {
        name: "Content-Type",
        summary: "Indicates the media type (and optional charset/boundary) of the request body.",
        example: "Content-Type: application/json",
        values: &[
            ("application/json", "JSON request payload"),
            (
                "application/x-www-form-urlencoded",
                "URL-encoded form fields",
            ),
            (
                "multipart/form-data; boundary=boundary",
                "Multipart file upload with `--boundary` delimiters",
            ),
            ("text/plain", "Plain UTF-8 text payload"),
            ("application/xml", "XML payload"),
            (
                "application/octet-stream",
                "Raw binary stream (pair with `< ./file.bin`)",
            ),
            ("text/html", "HTML payload"),
        ],
    },
    HttpHeaderDoc {
        name: "Accept",
        summary: "Advertises which response content types the client expects.",
        example: "Accept: application/json",
        values: &[
            ("application/json", "Prefer JSON responses"),
            ("*/*", "Accept any response media type"),
            ("text/event-stream", "Server-Sent Events (SSE) stream"),
            ("application/xml", "Prefer XML responses"),
            ("text/html", "Prefer HTML responses"),
            ("text/plain", "Prefer plain text responses"),
        ],
    },
    HttpHeaderDoc {
        name: "Cache-Control",
        summary: "Directives for caching mechanisms in both requests and responses.",
        example: "Cache-Control: no-cache",
        values: &[
            (
                "no-cache",
                "Revalidate with origin before using cached copy",
            ),
            (
                "no-store",
                "Do not store any part of the request or response",
            ),
            ("max-age=0", "Do not accept a cached response older than 0s"),
            (
                "no-transform",
                "Forbid intermediaries from transforming payload",
            ),
        ],
    },
    HttpHeaderDoc {
        name: "Accept-Encoding",
        summary: "Content encodings (compression algorithms) the client understands.",
        example: "Accept-Encoding: gzip, deflate, br",
        values: &[
            ("gzip, deflate, br", "Standard compressed encodings"),
            ("identity", "Disable response compression"),
        ],
    },
    HttpHeaderDoc {
        name: "Accept-Language",
        summary: "Preferred natural languages and locales for the response.",
        example: "Accept-Language: en-US, en;q=0.9",
        values: &[("en-US, en;q=0.9", "US English preferred")],
    },
    HttpHeaderDoc {
        name: "Cookie",
        summary: "Sends stored HTTP cookies (`name=value; name2=value2`) back to the server.",
        example: "Cookie: session={{sessionId}}",
        values: &[],
    },
    HttpHeaderDoc {
        name: "If-None-Match",
        summary: "Makes the request conditional on the resource's ETag not matching (returns `304` if unchanged).",
        example: "If-None-Match: \"{{etag}}\"",
        values: &[],
    },
    HttpHeaderDoc {
        name: "If-Modified-Since",
        summary: "Makes a GET/HEAD request conditional on the resource being modified after the given HTTP date.",
        example: "If-Modified-Since: Wed, 21 Oct 2026 07:28:00 GMT",
        values: &[],
    },
    HttpHeaderDoc {
        name: "Origin",
        summary: "Indicates the scheme, host, and port that initiated a CORS request.",
        example: "Origin: https://app.example.com",
        values: &[],
    },
    HttpHeaderDoc {
        name: "Referer",
        summary: "Address of the previous web page from which a request was initiated.",
        example: "Referer: https://app.example.com/",
        values: &[],
    },
    HttpHeaderDoc {
        name: "User-Agent",
        summary: "Identifies the client software making the HTTP request.",
        example: "User-Agent: ReqDeck",
        values: &[("ReqDeck", "ReqDeck client identifier")],
    },
    HttpHeaderDoc {
        name: "X-Api-Key",
        summary: "Common custom header for passing an API key token.",
        example: "X-Api-Key: {{apiKey}}",
        values: &[("{{apiKey}}", "API key from variable")],
    },
    HttpHeaderDoc {
        name: "X-Request-Id",
        summary: "Correlates HTTP requests between client and server logs.",
        example: "X-Request-Id: {{requestId}}",
        values: &[],
    },
    HttpHeaderDoc {
        name: "X-Correlation-Id",
        summary: "Propagates a distributed tracing correlation identifier across services.",
        example: "X-Correlation-Id: {{correlationId}}",
        values: &[],
    },
    HttpHeaderDoc {
        name: "Host",
        summary: "Specifies the host and optional port number of the server to which the request is being sent.",
        example: "Host: api.example.com",
        values: &[],
    },
    HttpHeaderDoc {
        name: "Connection",
        summary: "Controls whether the network connection stays open after the current transaction.",
        example: "Connection: keep-alive",
        values: &[
            ("keep-alive", "Reuse persistent HTTP connection"),
            ("close", "Close connection after response"),
        ],
    },
    HttpHeaderDoc {
        name: "Content-Disposition",
        summary: "Declares the field name (and optional filename) of a part inside a `multipart/form-data` body.",
        example: "Content-Disposition: form-data; name=\"file\"; filename=\"upload.bin\"",
        values: &[
            ("form-data; name=\"field\"", "Multipart form text field"),
            (
                "form-data; name=\"file\"; filename=\"upload.bin\"",
                "Multipart file upload field",
            ),
        ],
    },
];

const SNIPPETS: &[HttpSnippetTemplate] = &[
    // ── Requests ──────────────────────────────────────────────────────────────
    HttpSnippetTemplate {
        id: "req_get",
        label: "GET request",
        trigger: "get",
        category: HttpSnippetCategory::Requests,
        description: "New GET request block with Accept header",
        body: "### ${0:Get resource}\nGET {{baseUrl}}/items\nAccept: application/json",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "req_post_json",
        label: "POST JSON request",
        trigger: "postJson",
        category: HttpSnippetCategory::Requests,
        description: "New POST request with JSON Content-Type and body",
        body: "### ${0:Create resource}\nPOST {{baseUrl}}/items\nContent-Type: application/json\nAccept: application/json\n\n{\n  \"name\": \"example\"\n}",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "req_put_json",
        label: "PUT JSON request",
        trigger: "putJson",
        category: HttpSnippetCategory::Requests,
        description: "New PUT request replacing a JSON resource",
        body: "### ${0:Update resource}\nPUT {{baseUrl}}/items/1\nContent-Type: application/json\n\n{\n  \"name\": \"updated\"\n}",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "req_patch_json",
        label: "PATCH JSON request",
        trigger: "patchJson",
        category: HttpSnippetCategory::Requests,
        description: "New PATCH request partially updating a JSON resource",
        body: "### ${0:Patch resource}\nPATCH {{baseUrl}}/items/1\nContent-Type: application/json\n\n{\n  \"status\": \"active\"\n}",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "req_delete",
        label: "DELETE request",
        trigger: "delete",
        category: HttpSnippetCategory::Requests,
        description: "New DELETE request block",
        body: "### ${0:Delete resource}\nDELETE {{baseUrl}}/items/1",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "req_form_urlencoded",
        label: "POST Form URL-encoded",
        trigger: "postForm",
        category: HttpSnippetCategory::Requests,
        description: "POST request with application/x-www-form-urlencoded body",
        body: "### ${0:Submit form}\nPOST {{baseUrl}}/login\nContent-Type: application/x-www-form-urlencoded\n\nusername={{username}}&password={{password}}",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "req_multipart",
        label: "POST Multipart file upload",
        trigger: "multipart",
        category: HttpSnippetCategory::Requests,
        description: "Multipart form-data upload with metadata field and binary file include",
        body: "### ${0:Upload file}\nPOST {{baseUrl}}/upload\nContent-Type: multipart/form-data; boundary=boundary\n\n--boundary\nContent-Disposition: form-data; name=\"label\"\n\nexample\n--boundary\nContent-Disposition: form-data; name=\"file\"; filename=\"sample.bin\"\nContent-Type: application/octet-stream\n\n< ./sample.bin\n--boundary--",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "req_graphql",
        label: "POST GraphQL query",
        trigger: "graphql",
        category: HttpSnippetCategory::Requests,
        description: "POST request sending a JSON-encoded GraphQL query and variables",
        body: "### ${0:GraphQL query}\nPOST {{baseUrl}}/graphql\nContent-Type: application/json\n\n{\n  \"query\": \"query { viewer { id name } }\",\n  \"variables\": {}\n}",
        top_level: true,
    },
    // ── Headers & Auth ────────────────────────────────────────────────────────
    HttpSnippetTemplate {
        id: "hdr_bearer",
        label: "Authorization: Bearer {{token}}",
        trigger: "bearer",
        category: HttpSnippetCategory::HeadersAndAuth,
        description: "Bearer token Authorization header",
        body: "Authorization: Bearer {{${0:token}}}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "hdr_basic",
        label: "Authorization: Basic",
        trigger: "basicAuth",
        category: HttpSnippetCategory::HeadersAndAuth,
        description: "Basic authentication header",
        body: "Authorization: Basic {{${0:credentials}}}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "hdr_api_key",
        label: "X-Api-Key header",
        trigger: "apiKey",
        category: HttpSnippetCategory::HeadersAndAuth,
        description: "Custom X-Api-Key authentication header",
        body: "X-Api-Key: {{${0:apiKey}}}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "hdr_json",
        label: "JSON Content-Type & Accept",
        trigger: "jsonHeaders",
        category: HttpSnippetCategory::HeadersAndAuth,
        description: "Standard JSON request and response media type headers",
        body: "Content-Type: application/json\nAccept: application/json$0",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "hdr_no_cache",
        label: "Cache-Control: no-cache",
        trigger: "noCache",
        category: HttpSnippetCategory::HeadersAndAuth,
        description: "Bypass cached responses on intermediaries",
        body: "Cache-Control: no-cache$0",
        top_level: false,
    },
    // ── Variables & Chaining ──────────────────────────────────────────────────
    HttpSnippetTemplate {
        id: "var_file",
        label: "File @variable declaration",
        trigger: "@var",
        category: HttpSnippetCategory::VariablesAndChaining,
        description: "Declare a file-scoped @var = value in the preamble",
        body: "@${0:baseUrl} = https://api.example.com",
        top_level: true,
    },
    HttpSnippetTemplate {
        id: "var_os_env",
        label: "OS env placeholder ({{$env.NAME}})",
        trigger: "$env",
        category: HttpSnippetCategory::VariablesAndChaining,
        description: "Read an explicit OS process environment variable",
        body: "{{$env.${0:API_KEY}}}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "dir_name",
        label: "# @name directive",
        trigger: "@name",
        category: HttpSnippetCategory::VariablesAndChaining,
        description: "Name a request block for response chaining and .http.js hooks",
        body: "# @name ${0:login}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "ref_response_body",
        label: "Response body reference",
        trigger: "resBody",
        category: HttpSnippetCategory::VariablesAndChaining,
        description: "Reference a JSON field from a named request's cached response",
        body: "{{${0:login}.response.body.token}}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "ref_response_header",
        label: "Response header reference",
        trigger: "resHeader",
        category: HttpSnippetCategory::VariablesAndChaining,
        description: "Reference a header from a named request's cached response",
        body: "{{${0:login}.response.headers.x-request-id}}",
        top_level: false,
    },
    // ── Body & Files ──────────────────────────────────────────────────────────
    HttpSnippetTemplate {
        id: "body_binary_file",
        label: "Binary file include (< path)",
        trigger: "fileBin",
        category: HttpSnippetCategory::BodyAndFiles,
        description: "Send raw file bytes without variable interpolation",
        body: "< ${0:./payload.bin}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "body_template_file",
        label: "Template file include (<@ path)",
        trigger: "fileTemplate",
        category: HttpSnippetCategory::BodyAndFiles,
        description: "Send UTF-8 file contents with {{variable}} interpolation",
        body: "<@ ${0:./template.json}",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "body_multipart_part",
        label: "Multipart form part",
        trigger: "part",
        category: HttpSnippetCategory::BodyAndFiles,
        description: "Append a multipart/form-data part section",
        body: "--boundary\nContent-Disposition: form-data; name=\"${0:field}\"\n\nvalue",
        top_level: false,
    },
    HttpSnippetTemplate {
        id: "query_params",
        label: "Multi-line query parameters",
        trigger: "query",
        category: HttpSnippetCategory::BodyAndFiles,
        description: "Multi-line ? and & query continuations",
        body: "  ?${0:limit}=25\n  &offset=0",
        top_level: false,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_document;

    #[test]
    fn every_known_method_has_syntax_doc_and_all_snippets_expand_cleanly() {
        for method in [
            "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT",
        ] {
            let doc = lookup_method(method).expect("method doc must exist");
            assert_eq!(doc.name, method);
            assert!(lookup_method(&method.to_ascii_lowercase()).is_some());
        }

        for snippet in all_snippets() {
            let expanded = expand_snippet(snippet.body, "", "\n");
            let (start, len) = expanded.cursor_byte_span();
            assert!(expanded.text.is_char_boundary(start));
            assert!(expanded.text.is_char_boundary(start + len));
            assert!(start + len <= expanded.text.len());
        }

        for doc in all_syntax_docs() {
            let expanded = expand_snippet(doc.insert_template, "", "\n");
            let (start, len) = expanded.cursor_byte_span();
            assert!(expanded.text.is_char_boundary(start));
            assert!(expanded.text.is_char_boundary(start + len));
        }
    }

    #[test]
    fn named_request_ids_deduplicates_preserving_file_order() {
        let src = "### A\n# @name login\nPOST /a\n\n### B\n# @name list\nGET /b\n\n### C\n# @name login\nPOST /c\n";
        let doc = parse_document(src);
        assert_eq!(named_request_ids(&doc), vec!["login", "list"]);
        assert_eq!(
            response_ref_template("login"),
            "{{login.response.body.${0:id}}}"
        );
    }
}

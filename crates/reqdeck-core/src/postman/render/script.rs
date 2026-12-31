use super::super::parse::{PostmanEvent, PostmanEventKind, split_js_lines};
use crate::importer::collapse_whitespace;
use std::path::Path;

pub(super) fn render_script_stub(
    collection_name: &str,
    rel_http: &Path,
    inherited_events: &[(&str, &PostmanEvent)],
    request_scripts: &[(String, &str, &[PostmanEvent])],
) -> String {
    let mut out = String::new();
    let title = collapse_whitespace(collection_name);
    let http_posix = crate::fs_safe::format_posix_path(rel_http);
    out.push_str(&format!(
        "// Commented Postman script stub for {http_posix} (imported from '{title}')\n"
    ));
    out.push_str(
        "// Port Postman pm.* calls to ReqDeck's synchronous JS API before uncommenting:\n",
    );
    out.push_str("//   pm.environment.get/set(k, v) -> vars.get/set(k, v)\n");
    out.push_str("//   pm.response.json()           -> res.json()\n");
    out.push_str("//   pm.test(name, fn)            -> test(name, fn)\n");
    out.push_str("//   pm.expect(v).to.eql(x)       -> expect(v).toEqual(x)\n");

    let pre_inherited: Vec<(&str, &PostmanEvent)> = inherited_events
        .iter()
        .copied()
        .filter(|(_, ev)| ev.listen == PostmanEventKind::PreRequest)
        .collect();
    let test_inherited: Vec<(&str, &PostmanEvent)> = inherited_events
        .iter()
        .copied()
        .filter(|(_, ev)| ev.listen == PostmanEventKind::Test)
        .collect();

    if !pre_inherited.is_empty() {
        out.push_str("\n// beforeEach((req) => {\n");
        for (scope, ev) in pre_inherited {
            out.push_str(&format!(
                "//   // Postman prerequest from '{}':\n",
                collapse_whitespace(scope)
            ));
            for line in &ev.lines {
                push_commented_js_line(&mut out, "//   ", line);
            }
        }
        out.push_str("// });\n");
    }

    if !test_inherited.is_empty() {
        out.push_str("\n// afterEach((res) => {\n");
        for (scope, ev) in test_inherited {
            out.push_str(&format!(
                "//   // Postman test script from '{}':\n",
                collapse_whitespace(scope)
            ));
            for line in &ev.lines {
                push_commented_js_line(&mut out, "//   ", line);
            }
        }
        out.push_str("// });\n");
    }

    for (req_id, req_name, events) in request_scripts {
        let pre: Vec<&PostmanEvent> = events
            .iter()
            .filter(|ev| ev.listen == PostmanEventKind::PreRequest)
            .collect();
        let tests: Vec<&PostmanEvent> = events
            .iter()
            .filter(|ev| ev.listen == PostmanEventKind::Test)
            .collect();
        if pre.is_empty() && tests.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "\n// Request: {}\n// request(\"{req_id}\", {{\n",
            collapse_whitespace(req_name)
        ));
        if !pre.is_empty() {
            out.push_str("//   before(req) {\n");
            for ev in pre {
                for line in &ev.lines {
                    push_commented_js_line(&mut out, "//     ", line);
                }
            }
            out.push_str("//   },\n");
        }
        if !tests.is_empty() {
            out.push_str("//   after(res) {\n");
            for ev in tests {
                for line in &ev.lines {
                    push_commented_js_line(&mut out, "//     ", line);
                }
            }
            out.push_str("//   },\n");
        }
        out.push_str("// });\n");
    }

    out
}

fn push_commented_js_line(out: &mut String, prefix: &str, raw_line: &str) {
    let segments = split_js_lines(raw_line);
    if segments.is_empty() {
        out.push_str(prefix);
        out.push('\n');
        return;
    }
    for segment in segments {
        out.push_str(prefix);
        out.push_str(&segment);
        out.push('\n');
    }
}

pub(super) fn sanitize_request_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !out.is_empty() && !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_').to_owned();
    if trimmed.is_empty() {
        return "request".into();
    }
    if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("req_{trimmed}")
    } else {
        trimmed
    }
}

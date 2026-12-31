mod cache;
mod parse;

pub use cache::{
    CachedResponse, MAX_CACHE_ENTRIES, MAX_CACHE_TOTAL_BYTES, MAX_EXTRACTED_BYTES, ResponseCache,
};
pub(crate) use parse::parse_cached_structured_body;
pub use parse::{JsonSegment, ResponseRef, ResponseSelector};

/// Returns `true` if `prefix` (the slice before `#`) is outside any JSON bracket selector
/// or single/double-quoted key, meaning `#` separates `<file>#<request_id>.response...`.
pub(crate) fn is_cross_file_hash_prefix(prefix: &str) -> bool {
    let mut in_quote: Option<u8> = None;
    let mut escaped = false;
    let mut bracket_depth: usize = 0;
    for b in prefix.bytes() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b'"' | b'\'' if bracket_depth > 0 => in_quote = Some(b),
                _ => {}
            }
        }
    }
    in_quote.is_none() && bracket_depth == 0
}

/// Request identifier used with `# @name <id>` and `{{<id>.response...}}`.
/// Disallows dots, spaces, and `#` so `.response.` parsing is unambiguous.
pub fn is_valid_request_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
}

/// Point the `{{<old>.response...}}` placeholders in `text` to `new`. Returns how many changed.
/// References to requests in other files are left alone.
pub fn rename_references(text: &mut String, old: &str, new: &str) -> usize {
    if old.is_empty() || old == new {
        return 0;
    }
    let mut output = String::with_capacity(text.len());
    let mut copied = 0;
    let mut cursor = 0;
    let mut count = 0;
    while let Some(rel_open) = text[cursor..].find("{{") {
        let open = cursor + rel_open;
        let after_open = open + 2;
        let Some(rel_close) = text[after_open..].find("}}") else {
            break;
        };
        let close = after_open + rel_close;
        let inner = &text[after_open..close];
        let trimmed = inner.trim();
        let matches = matches!(
            ResponseRef::parse(trimmed),
            Ok(Some(parsed)) if parsed.file.is_none() && parsed.request_id == old
        );
        if matches {
            let trimmed_start = inner.len() - inner.trim_start().len();
            let start = after_open + trimmed_start;
            output.push_str(&text[copied..start]);
            output.push_str(new);
            copied = start + old.len();
            count += 1;
        }
        cursor = close + 2;
    }
    if count > 0 {
        output.push_str(&text[copied..]);
        *text = output;
    }
    count
}

/// A valid request identifier made from a request's title, such as `get_token` for "Get token".
/// Adds a number when `is_taken` already knows the plain one.
pub fn suggest_request_id(title: &str, is_taken: impl Fn(&str) -> bool) -> String {
    const MAX_CHARS: usize = 40;
    let mut id = String::new();
    for ch in title.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            id.push(ch);
        } else if !id.is_empty() && !id.ends_with('_') {
            id.push('_');
        }
    }
    let short: String = id.chars().take(MAX_CHARS).collect();
    let mut id = short.trim_end_matches('_').to_owned();
    if id.is_empty() {
        id.push_str("request");
    } else if !is_valid_request_id(&id) {
        id.insert_str(0, "request_");
    }
    if !is_taken(&id) {
        return id;
    }
    (2..)
        .map(|n| format!("{id}_{n}"))
        .find(|numbered| !is_taken(numbered))
        .expect("some number is free")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::PathMutation;
    use anyhow::Result;
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
    };

    #[test]
    fn renaming_references_touches_only_that_request_in_this_file() {
        let mut text =
            "{{a.response.body}} {{ a.response.status }} {\"k\":{{a.response.body.$.x}}} \
            {{ab.response.body}} {{a}} {{a.responses}} {{b.http#a.response.body}} a.response.body é"
                .to_owned();
        assert_eq!(rename_references(&mut text, "a", "néw"), 3);
        assert_eq!(
            text,
            "{{néw.response.body}} {{ néw.response.status }} {\"k\":{{néw.response.body.$.x}}} \
            {{ab.response.body}} {{a}} {{a.responses}} {{b.http#a.response.body}} a.response.body é"
        );
        assert_eq!(rename_references(&mut text, "a", "b"), 0);
    }

    #[test]
    fn suggested_request_ids_are_valid_and_unique() {
        let suggest =
            |title: &str| suggest_request_id(title, |id| id == "taken" || id == "taken_2");
        assert_eq!(
            suggest("Get token – Management API"),
            "get_token_management_api"
        );
        assert_eq!(suggest("Taken!"), "taken_3");
        assert_eq!(suggest("2FA"), "request_2fa");
        assert_eq!(suggest("Événement"), "événement");
        for title in ["", " - ", "a\u{301}b", "İ", &"long ".repeat(30)] {
            let id = suggest(title);
            assert!(is_valid_request_id(&id) && id.chars().count() <= 48, "{id}");
        }
    }

    fn json_response(status: u16, body: &str) -> CachedResponse {
        CachedResponse {
            status,
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("X-Auth-Token".into(), "hdr-secret-123".into()),
                ("X-Multi".into(), "first".into()),
                ("X-Multi".into(), "second".into()),
            ],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn parses_same_file_and_cross_file_response_refs() {
        assert_eq!(ResponseRef::parse("baseUrl").unwrap(), None);
        assert_eq!(ResponseRef::parse("foo.bar").unwrap(), None);

        let same = ResponseRef::parse("getToken.response.body.$.access_token")
            .unwrap()
            .unwrap();
        assert_eq!(same.file, None);
        assert_eq!(same.request_id, "getToken");
        assert_eq!(
            same.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("access_token".into())])
        );

        let cross = ResponseRef::parse(
            "auth/login.http#getToken.response.body.data.items[0][\"access-token\"]",
        )
        .unwrap()
        .unwrap();
        assert_eq!(cross.file, Some(PathBuf::from("auth/login.http")));
        assert_eq!(cross.request_id, "getToken");
        assert_eq!(
            cross.selector,
            ResponseSelector::BodyJson(vec![
                JsonSegment::Key("data".into()),
                JsonSegment::Key("items".into()),
                JsonSegment::Index(0),
                JsonSegment::Key("access-token".into()),
            ])
        );

        let root_index = ResponseRef::parse("list.response.body[2].id")
            .unwrap()
            .unwrap();
        assert_eq!(
            root_index.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Index(2), JsonSegment::Key("id".into()),])
        );

        let dollar_index = ResponseRef::parse("list.response.body.$[0].id")
            .unwrap()
            .unwrap();
        assert_eq!(
            dollar_index.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Index(0), JsonSegment::Key("id".into()),])
        );

        let header = ResponseRef::parse("getToken.response.headers.X-Auth-Token")
            .unwrap()
            .unwrap();
        assert_eq!(
            header.selector,
            ResponseSelector::Header("X-Auth-Token".into())
        );

        assert_eq!(
            ResponseRef::parse("getToken.response.body")
                .unwrap()
                .unwrap()
                .selector,
            ResponseSelector::BodyRaw
        );
        assert_eq!(
            ResponseRef::parse("getToken.response.status")
                .unwrap()
                .unwrap()
                .selector,
            ResponseSelector::Status
        );
    }

    #[test]
    fn rejects_invalid_paths_names_and_selectors() {
        for bad in [
            "getToken.response",
            "getToken.response.",
            "getToken.response.unknown",
            "getToken.response.body.",
            "getToken.response.body.$.",
            "getToken.response.body..a",
            "getToken.response.body.a.",
            "getToken.response.body[abc]",
            "getToken.response.body[0",
            "getToken.response.body[\"unclosed]",
            "getToken.response.headers.",
            "getToken.response.headers.Bad Header",
            "1bad.response.body.token",
            "bad.name.response.body.token",
            "../outside.http#getToken.response.body.token",
            "/abs/login.http#getToken.response.body.token",
            "auth\\login.http#getToken.response.body.token",
            "auth/login.txt#getToken.response.body.token",
            "auth//login.http#getToken.response.body.token",
            "#getToken.response.body.token",
        ] {
            assert!(ResponseRef::parse(bad).is_err(), "expected error for {bad}");
        }
    }

    fn extract_uncached(reference: &ResponseRef, response: &CachedResponse) -> Result<String> {
        let mut json_cache = HashMap::new();
        reference.extract_with_json_cache(response, Path::new("test.http"), &mut json_cache)
    }

    #[test]
    fn extracts_json_headers_body_and_status_safely() {
        let resp = json_response(
            200,
            r#"{"access_token":"jwt-secret","count":42,"ok":true,"empty":null,"nested":{"items":[{"access-token":"nested-val"}]}}"#,
        );
        let extract =
            |expr: &str| extract_uncached(&ResponseRef::parse(expr).unwrap().unwrap(), &resp);
        assert_eq!(
            extract("r.response.body.access_token").unwrap(),
            "jwt-secret"
        );
        assert_eq!(
            extract("r.response.body.$.access_token").unwrap(),
            "jwt-secret"
        );
        assert_eq!(extract("r.response.body.count").unwrap(), "42");
        assert_eq!(extract("r.response.body.ok").unwrap(), "true");
        assert_eq!(
            extract("r.response.body.nested.items[0][\"access-token\"]").unwrap(),
            "nested-val"
        );
        assert_eq!(
            extract("r.response.headers.x-auth-token").unwrap(),
            "hdr-secret-123"
        );
        assert_eq!(extract("r.response.headers.X-Multi").unwrap(), "first");
        assert_eq!(extract("r.response.status").unwrap(), "200");
        assert!(extract("r.response.body").unwrap().starts_with('{'));

        // Missing, null, out-of-bounds, and binary errors never leak values.
        let err = format!("{:#}", extract("r.response.body.missing").unwrap_err());
        assert!(
            err.contains("missing") && !err.contains("jwt-secret"),
            "{err}"
        );
        assert!(extract("r.response.body.empty").is_err());
        assert!(extract("r.response.body.nested.items[5]").is_err());
        assert!(extract("r.response.headers.X-Missing").is_err());

        let binary = CachedResponse {
            status: 200,
            headers: vec![],
            body: vec![0xff, 0x00, 0x01],
        };
        assert!(
            extract_uncached(
                &ResponseRef::parse("r.response.body").unwrap().unwrap(),
                &binary
            )
            .is_err()
        );
    }

    #[test]
    fn cache_evicts_oldest_and_updates_on_file_and_dir_mutations() {
        let mut cache = ResponseCache::default();
        cache.insert(
            PathBuf::from("auth/login.http"),
            "getToken".into(),
            json_response(200, r#"{"token":"one"}"#),
        );
        cache.insert(
            PathBuf::from("auth/other.http"),
            "other".into(),
            json_response(200, r#"{"token":"two"}"#),
        );
        assert_eq!(cache.len(), 2);

        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("auth/login.http"),
            new: Path::new("auth/token.http"),
        });
        assert!(!cache.contains(Path::new("auth/login.http"), "getToken"));
        assert!(cache.contains(Path::new("auth/token.http"), "getToken"));

        cache.apply_path_mutation(PathMutation::DirRenamed {
            old: Path::new("auth"),
            new: Path::new("identity"),
        });
        assert!(cache.contains(Path::new("identity/token.http"), "getToken"));
        assert!(cache.contains(Path::new("identity/other.http"), "other"));

        cache.apply_path_mutation(PathMutation::FileDeleted(Path::new("identity/other.http")));
        assert_eq!(cache.len(), 1);

        cache.apply_path_mutation(PathMutation::DirDeleted(Path::new("identity")));
        assert!(cache.is_empty());

        // Entry count cap evicts oldest entries.
        for i in 0..(MAX_CACHE_ENTRIES + 5) {
            cache.insert(
                PathBuf::from("a.http"),
                format!("req_{i}"),
                json_response(200, "{}"),
            );
        }
        assert_eq!(cache.len(), MAX_CACHE_ENTRIES);
        assert!(!cache.contains(Path::new("a.http"), "req_0"));
        assert!(cache.contains(
            Path::new("a.http"),
            &format!("req_{}", MAX_CACHE_ENTRIES + 4)
        ));
    }

    #[test]
    fn parses_dot_response_filenames_root_dollar_and_dollar_keys() {
        let parsed = ResponseRef::parse("api.response.http#getToken.response.body.id")
            .unwrap()
            .unwrap();
        assert_eq!(parsed.file, Some(PathBuf::from("api.response.http")));
        assert_eq!(parsed.request_id, "getToken");
        assert_eq!(
            parsed.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("id".into())])
        );

        let hash_in_key = ResponseRef::parse(r#"getToken.response.body["a#b.response.c"]"#)
            .unwrap()
            .unwrap();
        assert_eq!(hash_in_key.file, None);
        assert_eq!(
            hash_in_key.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("a#b.response.c".into())])
        );

        let single_quoted_bracket_hash =
            ResponseRef::parse("getToken.response.body['a]b#c.response.d']")
                .unwrap()
                .unwrap();
        assert_eq!(single_quoted_bracket_hash.file, None);
        assert_eq!(
            single_quoted_bracket_hash.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("a]b#c.response.d".into())])
        );

        let double_quoted_bracket_hash =
            ResponseRef::parse(r#"getToken.response.body["a]b#c.response.d"]"#)
                .unwrap()
                .unwrap();
        assert_eq!(double_quoted_bracket_hash.file, None);
        assert_eq!(
            double_quoted_bracket_hash.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("a]b#c.response.d".into())])
        );

        let root_ref = ResponseRef::parse("getToken.response.body.$")
            .unwrap()
            .unwrap();
        let resp = json_response(200, r#"{"$id":"abc"}"#);
        assert_eq!(
            extract_uncached(&root_ref, &resp).unwrap(),
            r#"{"$id":"abc"}"#
        );

        let dollar_key = ResponseRef::parse("getToken.response.body.$id")
            .unwrap()
            .unwrap();
        assert_eq!(extract_uncached(&dollar_key, &resp).unwrap(), "abc");
    }

    #[test]
    fn rename_collision_keeps_total_bytes_and_order_consistent() {
        let mut cache = ResponseCache::default();
        cache.insert(
            PathBuf::from("a.http"),
            "r".into(),
            json_response(200, "12345"),
        );
        cache.insert(
            PathBuf::from("b.http"),
            "r".into(),
            json_response(200, "1234567890"),
        );
        assert_eq!(cache.total_bytes, 15);

        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("a.http"),
            new: Path::new("b.http"),
        });
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes, 5);
        assert_eq!(cache.order.len(), 1);
        assert_eq!(cache.get(Path::new("b.http"), "r").unwrap().body, b"12345");
    }

    #[test]
    fn revision_advances_only_on_actual_cache_mutations() {
        let mut cache = ResponseCache::default();
        let r0 = cache.revision();
        cache.clear();
        assert_eq!(cache.revision(), r0);
        assert!(!cache.remove(Path::new("missing.http"), "r"));
        assert_eq!(cache.revision(), r0);

        cache.insert(
            PathBuf::from("a.http"),
            "login".into(),
            json_response(200, "{}"),
        );
        let r1 = cache.revision();
        assert!(r1 > r0);
        assert!(
            cache
                .keys_arc()
                .contains(&(PathBuf::from("a.http"), "login".into()))
        );

        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("other.http"),
            new: Path::new("other2.http"),
        });
        assert_eq!(cache.revision(), r1);
        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("a.http"),
            new: Path::new("b.http"),
        });
        assert!(cache.revision() > r1);
    }

    #[test]
    fn extracts_selectors_from_yaml_responses_and_reports_invalid_yaml() {
        let yaml_resp = CachedResponse {
            status: 200,
            headers: vec![(
                "Content-Type".into(),
                "application/yaml; charset=utf-8".into(),
            )],
            body: b"user:\n  id: 42\n  handle: ada\nalias_user: &u\n  role: admin\ncopy: *u\n"
                .to_vec(),
        };
        let extract =
            |expr: &str| extract_uncached(&ResponseRef::parse(expr).unwrap().unwrap(), &yaml_resp);
        assert_eq!(extract("profile.response.body.$.user.id").unwrap(), "42");
        assert_eq!(extract("profile.response.body.user.handle").unwrap(), "ada");
        assert_eq!(extract("profile.response.body.copy.role").unwrap(), "admin");

        let mut json_cache = HashMap::new();
        let cached_ref = ResponseRef::parse("profile.response.body.$.user.handle")
            .unwrap()
            .unwrap();
        assert_eq!(
            cached_ref
                .extract_with_json_cache(&yaml_resp, Path::new("profile.http"), &mut json_cache)
                .unwrap(),
            "ada"
        );
        assert_eq!(json_cache.len(), 1);

        let multi_doc = CachedResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/yaml".into())],
            body: b"---\nid: first\n---\nid: second\n".to_vec(),
        };
        let second = ResponseRef::parse("stream.response.body.$[1].id")
            .unwrap()
            .unwrap();
        assert_eq!(extract_uncached(&second, &multi_doc).unwrap(), "second");

        let broken_yaml = CachedResponse {
            status: 200,
            headers: vec![("Content-Type".into(), "application/yaml".into())],
            body: b"key: [unclosed".to_vec(),
        };
        let err = format!("{:#}", extract_uncached(&second, &broken_yaml).unwrap_err());
        assert!(err.contains("not valid YAML"), "err={err}");
    }

    #[test]
    fn rename_references_rewrites_only_balanced_same_file_placeholders() {
        let mut text = concat!(
            "Authorization: Bearer {{ old.response.body.token }}\n",
            "X-Multi: {{\n  old.response.headers.X-Id\n}}\n",
            "X-Other: {{other.http#old.response.body.token}}\n",
            "X-FilePrefix: {{old.response.http#x.response.body.token}}\n",
            "X-Unclosed: {{old.response.body.token\n",
        )
        .to_owned();
        assert_eq!(rename_references(&mut text, "", "ignored"), 0);
        assert_eq!(rename_references(&mut text, "old", "new_id"), 2);
        assert!(text.contains("{{ new_id.response.body.token }}"));
        assert!(text.contains("{{\n  new_id.response.headers.X-Id\n}}"));
        assert!(text.contains("{{other.http#old.response.body.token}}"));
        assert!(text.contains("{{old.response.http#x.response.body.token}}"));
        assert!(text.contains("X-Unclosed: {{old.response.body.token\n"));
    }
}

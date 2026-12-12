use super::model::{ApiKeyConfig, ApiKeyLocation, AuthConfig, BasicCredentials, DetectedAuth};
use crate::parser::{
    self, Request, RequestBlock, add_request_header, remove_request_header, set_request_header,
    set_request_url,
};

/// Detect `Authorization: Bearer ...` or `Authorization: Basic ...` directly from a parsed
/// [`Request`] without storing any hidden metadata.
///
/// API Key schemes are explicit-only and are not heuristically inferred from arbitrary headers
/// or query parameters.
pub fn detect_auth_from_request(request: &Request) -> Option<DetectedAuth> {
    let (header_index, (_, value)) = request
        .headers
        .iter()
        .enumerate()
        .find(|(_, (name, _))| name.eq_ignore_ascii_case("authorization"))?;

    let trimmed = value.trim();
    if let Some(rest) = strip_scheme_prefix(trimmed, "bearer") {
        return Some(DetectedAuth {
            config: AuthConfig::Bearer {
                token_expr: rest.trim().to_owned(),
            },
            header_index: Some(header_index),
        });
    }
    if let Some(rest) = strip_scheme_prefix(trimmed, "basic") {
        let rest = rest.trim();
        let creds = if let Some((user, pass)) = rest.split_once(char::is_whitespace) {
            BasicCredentials::UserPass {
                username_expr: user.trim().to_owned(),
                password_expr: pass.trim_start().to_owned(),
            }
        } else if let Some((user, pass)) = rest.split_once(':') {
            BasicCredentials::UserPass {
                username_expr: user.trim().to_owned(),
                password_expr: pass.trim().to_owned(),
            }
        } else {
            BasicCredentials::Encoded {
                token_expr: rest.to_owned(),
            }
        };
        return Some(DetectedAuth {
            config: AuthConfig::Basic(creds),
            header_index: Some(header_index),
        });
    }
    None
}

fn strip_scheme_prefix<'a>(value: &'a str, scheme: &str) -> Option<&'a str> {
    let prefix = value.get(..scheme.len())?;
    if !prefix.eq_ignore_ascii_case(scheme) {
        return None;
    }
    let after = &value[scheme.len()..];
    if after.is_empty() {
        Some("")
    } else if after.starts_with(char::is_whitespace) {
        Some(after.trim_start())
    } else {
        None
    }
}

/// Find the header index matching an explicit [`ApiKeyConfig`] (case-insensitive header name).
pub fn find_api_key_header_index(request: &Request, api_key: &ApiKeyConfig) -> Option<usize> {
    if api_key.location != ApiKeyLocation::Header {
        return None;
    }
    let target = api_key.name.trim();
    if target.is_empty() {
        return None;
    }
    request
        .headers
        .iter()
        .position(|(name, _)| name.eq_ignore_ascii_case(target))
}

/// Read the raw value of a query parameter from a URL string (preserving `{{...}}` placeholders).
pub fn get_query_param(url: &str, param_name: &str) -> Option<String> {
    let target = param_name.trim();
    if target.is_empty() {
        return None;
    }
    let (base_and_query, _fragment) = split_fragment(url);
    let (_base, query) = base_and_query.split_once('?')?;
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == target {
            return Some(v.to_owned());
        }
    }
    None
}

/// Apply or remove authentication in `source` for `block`, preserving formatting and line endings.
///
/// `previous` describes the auth configuration currently represented in `.http` (including an
/// explicit API key if one was active) so switching schemes or removing auth cleans up the old
/// `Authorization` header, API key header, or query parameter atomically.
pub fn apply_auth(
    source: &mut String,
    block: &RequestBlock,
    previous: Option<&AuthConfig>,
    next: Option<&AuthConfig>,
) -> bool {
    let Ok(req) = block.request.as_ref() else {
        return false;
    };

    let mut working = source.clone();
    let mut changed = false;

    // 1. Clean up previous auth artifacts that are no longer target artifacts.
    match (previous, next) {
        (
            Some(AuthConfig::Bearer { .. } | AuthConfig::Basic(_)),
            Some(AuthConfig::ApiKey(_)) | None,
        ) => {
            if let Some(idx) = find_authorization_header_index(req)
                && remove_request_header(&mut working, block, idx)
            {
                changed = true;
            }
        }
        (Some(AuthConfig::ApiKey(old_key)), Some(AuthConfig::ApiKey(new_key))) => {
            let location_changed = old_key.location != new_key.location;
            let name_changed = match old_key.location {
                ApiKeyLocation::Header => !old_key
                    .name
                    .trim()
                    .eq_ignore_ascii_case(new_key.name.trim()),
                ApiKeyLocation::Query => old_key.name.trim() != new_key.name.trim(),
            };
            if location_changed || name_changed {
                changed |= remove_api_key_artifact(&mut working, block, req, old_key);
            }
        }
        (Some(AuthConfig::ApiKey(old_key)), Some(_) | None) => {
            changed |= remove_api_key_artifact(&mut working, block, req, old_key);
        }
        _ => {}
    }

    // 2. Write or update target auth configuration against the latest parsed block.
    if let Some(target) = next {
        let reparsed;
        let current_block = if changed {
            reparsed = parser::parse_document(&working);
            let Some(b) = find_matching_block(&reparsed.blocks, block) else {
                return false;
            };
            b
        } else {
            block
        };
        let Ok(current_req) = current_block.request.as_ref() else {
            return false;
        };

        match target {
            AuthConfig::Bearer { token_expr } => {
                let tok = token_expr.trim();
                let value = if tok.is_empty() {
                    "Bearer".to_owned()
                } else {
                    format!("Bearer {tok}")
                };
                changed |= upsert_header(
                    &mut working,
                    current_block,
                    current_req,
                    "Authorization",
                    &value,
                );
            }
            AuthConfig::Basic(creds) => {
                let value = match creds {
                    BasicCredentials::UserPass {
                        username_expr,
                        password_expr,
                    } => {
                        let u = username_expr.trim();
                        let p = password_expr.trim();
                        if p.is_empty() {
                            format!("Basic {u}:")
                        } else {
                            format!("Basic {u} {p}")
                        }
                    }
                    BasicCredentials::Encoded { token_expr } => {
                        let tok = token_expr.trim();
                        if tok.is_empty() {
                            "Basic".to_owned()
                        } else {
                            format!("Basic {tok}")
                        }
                    }
                };
                changed |= upsert_header(
                    &mut working,
                    current_block,
                    current_req,
                    "Authorization",
                    &value,
                );
            }
            AuthConfig::ApiKey(cfg) => {
                let key_name = cfg.name.trim();
                let key_val = cfg.value_expr.trim();
                if !key_name.is_empty() {
                    match cfg.location {
                        ApiKeyLocation::Header => {
                            if parser::validate_header_name(key_name).is_none() {
                                changed |= upsert_header(
                                    &mut working,
                                    current_block,
                                    current_req,
                                    key_name,
                                    key_val,
                                );
                            }
                        }
                        ApiKeyLocation::Query => {
                            let next_url = set_query_param(&current_req.url, key_name, key_val);
                            if next_url != current_req.url {
                                changed |= set_request_url(&mut working, current_block, &next_url);
                            }
                        }
                    }
                }
            }
        }
    }

    if changed {
        *source = working;
    }
    changed
}

fn find_matching_block<'a>(
    blocks: &'a [RequestBlock],
    original: &RequestBlock,
) -> Option<&'a RequestBlock> {
    blocks
        .iter()
        .find(|b| b.bytes.start == original.bytes.start)
        .or_else(|| blocks.iter().find(|b| b.name == original.name))
}

fn find_authorization_header_index(req: &Request) -> Option<usize> {
    req.headers
        .iter()
        .position(|(name, _)| name.eq_ignore_ascii_case("authorization"))
}

fn upsert_header(
    source: &mut String,
    block: &RequestBlock,
    req: &Request,
    name: &str,
    value: &str,
) -> bool {
    if let Some(idx) = req
        .headers
        .iter()
        .position(|(existing, _)| existing.eq_ignore_ascii_case(name))
    {
        let preserve_name = req.headers[idx].0.as_str();
        set_request_header(source, block, idx, preserve_name, value)
    } else {
        add_request_header(source, block, name, value)
    }
}

fn remove_api_key_artifact(
    source: &mut String,
    block: &RequestBlock,
    req: &Request,
    old_key: &ApiKeyConfig,
) -> bool {
    match old_key.location {
        ApiKeyLocation::Header => {
            if let Some(idx) = find_api_key_header_index(req, old_key) {
                remove_request_header(source, block, idx)
            } else {
                false
            }
        }
        ApiKeyLocation::Query => {
            let next_url = remove_query_param(&req.url, old_key.name.trim());
            if next_url != req.url {
                set_request_url(source, block, &next_url)
            } else {
                false
            }
        }
    }
}

fn split_fragment(url: &str) -> (&str, Option<&str>) {
    match url.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (url, None),
    }
}

/// Set or append `param_name=value` in a URL string while preserving `{{...}}` templates
/// and any `#fragment`.
pub fn set_query_param(url: &str, param_name: &str, value: &str) -> String {
    let target = param_name.trim();
    if target.is_empty() {
        return url.to_owned();
    }
    let (before_frag, fragment) = split_fragment(url);
    let mut out = match before_frag.split_once('?') {
        Some((base, query)) => {
            let mut pairs: Vec<String> = query
                .split('&')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            let mut replaced = false;
            for pair in &mut pairs {
                let k = pair.split_once('=').map(|(k, _)| k).unwrap_or(pair);
                if k == target {
                    *pair = format!("{target}={value}");
                    replaced = true;
                    break;
                }
            }
            if !replaced {
                pairs.push(format!("{target}={value}"));
            }
            format!("{base}?{}", pairs.join("&"))
        }
        None => format!("{before_frag}?{target}={value}"),
    };
    if let Some(frag) = fragment {
        out.push('#');
        out.push_str(frag);
    }
    out
}

/// Remove `param_name` from a URL string while preserving `{{...}}` templates and any `#fragment`.
pub fn remove_query_param(url: &str, param_name: &str) -> String {
    let target = param_name.trim();
    if target.is_empty() {
        return url.to_owned();
    }
    let (before_frag, fragment) = split_fragment(url);
    let Some((base, query)) = before_frag.split_once('?') else {
        return url.to_owned();
    };
    let pairs: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            if pair.is_empty() {
                return false;
            }
            let k = pair.split_once('=').map(|(k, _)| k).unwrap_or(pair);
            k != target
        })
        .collect();
    let mut out = if pairs.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", pairs.join("&"))
    };
    if let Some(frag) = fragment {
        out.push('#');
        out.push_str(frag);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_bearer_and_basic_auth_but_not_arbitrary_api_keys() {
        let doc = parser::parse_document(
            "### Bearer\nGET https://api.test/me\nAuthorization: Bearer {{tok}}\n\n### Basic space\nGET https://api.test/a\nauthorization: basic {{user}} {{pass}}\n\n### Basic colon\nGET https://api.test/b\nAuthorization: Basic alice:secret\n\n### Basic encoded\nGET https://api.test/c\nAuthorization: Basic YWxpY2U6c2VjcmV0\n\n### ApiKey header\nGET https://api.test/d\nX-API-Key: {{key}}\n",
        );

        let bearer = detect_auth_from_request(doc.blocks[0].request.as_ref().unwrap()).unwrap();
        assert_eq!(
            bearer.config,
            AuthConfig::Bearer {
                token_expr: "{{tok}}".into()
            }
        );
        assert_eq!(bearer.header_index, Some(0));

        let basic_space =
            detect_auth_from_request(doc.blocks[1].request.as_ref().unwrap()).unwrap();
        assert_eq!(
            basic_space.config,
            AuthConfig::Basic(BasicCredentials::UserPass {
                username_expr: "{{user}}".into(),
                password_expr: "{{pass}}".into(),
            })
        );

        let basic_colon =
            detect_auth_from_request(doc.blocks[2].request.as_ref().unwrap()).unwrap();
        assert_eq!(
            basic_colon.config,
            AuthConfig::Basic(BasicCredentials::UserPass {
                username_expr: "alice".into(),
                password_expr: "secret".into(),
            })
        );

        let basic_enc = detect_auth_from_request(doc.blocks[3].request.as_ref().unwrap()).unwrap();
        assert_eq!(
            basic_enc.config,
            AuthConfig::Basic(BasicCredentials::Encoded {
                token_expr: "YWxpY2U6c2VjcmV0".into(),
            })
        );

        // API key headers are explicit-only and not auto-detected.
        assert!(detect_auth_from_request(doc.blocks[4].request.as_ref().unwrap()).is_none());
    }

    #[test]
    fn apply_auth_round_trips_schemes_and_preserves_crlf() {
        let mut src = "### Me\r\nGET {{baseUrl}}/me\r\nAccept: application/json\r\n".to_owned();

        // Add Bearer
        let doc = parser::parse_document(&src);
        let bearer = AuthConfig::default_for(super::super::AuthScheme::Bearer);
        assert!(apply_auth(&mut src, &doc.blocks[0], None, Some(&bearer)));
        assert_eq!(
            src,
            "### Me\r\nGET {{baseUrl}}/me\r\nAccept: application/json\r\nAuthorization: Bearer {{accessToken}}\r\n"
        );

        // Switch Bearer -> Basic (VS Code/IntelliJ space-separated)
        let doc = parser::parse_document(&src);
        let basic = AuthConfig::default_for(super::super::AuthScheme::Basic);
        assert!(apply_auth(
            &mut src,
            &doc.blocks[0],
            Some(&bearer),
            Some(&basic)
        ));
        assert_eq!(
            src,
            "### Me\r\nGET {{baseUrl}}/me\r\nAccept: application/json\r\nAuthorization: Basic {{basicUser}} {{basicPassword}}\r\n"
        );

        // Switch Basic -> API Key header
        let doc = parser::parse_document(&src);
        let api_key = AuthConfig::default_for(super::super::AuthScheme::ApiKey);
        assert!(apply_auth(
            &mut src,
            &doc.blocks[0],
            Some(&basic),
            Some(&api_key)
        ));
        assert_eq!(
            src,
            "### Me\r\nGET {{baseUrl}}/me\r\nAccept: application/json\r\nX-API-Key: {{apiKey}}\r\n"
        );

        // Switch API Key header -> API Key query
        let doc = parser::parse_document(&src);
        let api_key_query = AuthConfig::ApiKey(ApiKeyConfig {
            name: "api_key".into(),
            value_expr: "{{apiKey}}".into(),
            location: ApiKeyLocation::Query,
        });
        assert!(apply_auth(
            &mut src,
            &doc.blocks[0],
            Some(&api_key),
            Some(&api_key_query)
        ));
        assert_eq!(
            src,
            "### Me\r\nGET {{baseUrl}}/me?api_key={{apiKey}}\r\nAccept: application/json\r\n"
        );

        // Remove API Key query
        let doc = parser::parse_document(&src);
        assert!(apply_auth(
            &mut src,
            &doc.blocks[0],
            Some(&api_key_query),
            None
        ));
        assert_eq!(
            src,
            "### Me\r\nGET {{baseUrl}}/me\r\nAccept: application/json\r\n"
        );
    }

    #[test]
    fn query_param_helpers_preserve_placeholders_and_fragments() {
        assert_eq!(
            set_query_param("{{baseUrl}}/items?page=1#top", "api_key", "{{apiKey}}"),
            "{{baseUrl}}/items?page=1&api_key={{apiKey}}#top"
        );
        assert_eq!(
            set_query_param(
                "{{baseUrl}}/items?api_key=old&page=1",
                "api_key",
                "{{apiKey}}"
            ),
            "{{baseUrl}}/items?api_key={{apiKey}}&page=1"
        );
        assert_eq!(
            remove_query_param("{{baseUrl}}/items?api_key={{apiKey}}&page=1#top", "api_key"),
            "{{baseUrl}}/items?page=1#top"
        );
        assert_eq!(
            remove_query_param("{{baseUrl}}/items?api_key={{apiKey}}", "api_key"),
            "{{baseUrl}}/items"
        );
    }
}

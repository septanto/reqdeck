use base64::{Engine as _, engine::general_purpose::STANDARD};

/// Encode `Authorization: Basic ...` values written using VS Code / IntelliJ
/// space-separated (`Basic <user> <pass>`) or colon-separated (`Basic <user>:<pass>`)
/// syntax into standard Base64 (`Basic <base64>`).
///
/// Pre-encoded single-token headers (`Basic dXNlcjpwYXNz`) are left untouched (`None`).
pub fn encode_basic_authorization_header(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let prefix = trimmed.get(..5)?;
    if !prefix.eq_ignore_ascii_case("basic") {
        return None;
    }
    let after = &trimmed[5..];
    if !after.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = after.trim_start();
    if rest.is_empty() {
        return None;
    }
    if let Some((user, pass_part)) = rest.split_once(char::is_whitespace) {
        let pass = pass_part.trim_start();
        let encoded = STANDARD.encode(format!("{user}:{pass}").as_bytes());
        return Some(format!("Basic {encoded}"));
    }
    if rest.contains(':') {
        let encoded = STANDARD.encode(rest.as_bytes());
        return Some(format!("Basic {encoded}"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_space_and_colon_separated_basic_credentials_and_preserves_base64() {
        // VS Code / IntelliJ space-separated convention
        assert_eq!(
            encode_basic_authorization_header("Basic alice secret"),
            Some("Basic YWxpY2U6c2VjcmV0".to_owned())
        );
        // Case-insensitive scheme and extra whitespace between user and pass
        assert_eq!(
            encode_basic_authorization_header("basic   alice   p@ss word"),
            Some("Basic YWxpY2U6cEBzcyB3b3Jk".to_owned())
        );
        // Colon-separated user:pass
        assert_eq!(
            encode_basic_authorization_header("Basic alice:secret"),
            Some("Basic YWxpY2U6c2VjcmV0".to_owned())
        );
        assert_eq!(
            encode_basic_authorization_header("Basic alice:"),
            Some("Basic YWxpY2U6".to_owned())
        );
        // Pre-encoded single Base64 token is passed through untouched
        assert_eq!(
            encode_basic_authorization_header("Basic YWxpY2U6c2VjcmV0"),
            None
        );
        // Non-Basic Authorization values are untouched
        assert_eq!(encode_basic_authorization_header("Bearer tok"), None);
        assert_eq!(encode_basic_authorization_header("Basic"), None);
    }
}

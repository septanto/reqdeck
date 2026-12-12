use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthScheme {
    Bearer,
    Basic,
    ApiKey,
}

impl AuthScheme {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bearer => "Bearer",
            Self::Basic => "Basic",
            Self::ApiKey => "API Key",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ApiKeyLocation {
    #[default]
    Header,
    Query,
}

impl ApiKeyLocation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Header => "Header",
            Self::Query => "Query",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BasicCredentials {
    /// VS Code / IntelliJ convention (`Authorization: Basic <user> <pass>`) or `user:pass`.
    UserPass {
        username_expr: String,
        password_expr: String,
    },
    /// Pre-encoded single token (`Authorization: Basic <base64>`).
    Encoded { token_expr: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiKeyConfig {
    pub name: String,
    pub value_expr: String,
    pub location: ApiKeyLocation,
}

impl Default for ApiKeyConfig {
    fn default() -> Self {
        Self {
            name: "X-API-Key".to_owned(),
            value_expr: "{{apiKey}}".to_owned(),
            location: ApiKeyLocation::Header,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthConfig {
    Bearer { token_expr: String },
    Basic(BasicCredentials),
    ApiKey(ApiKeyConfig),
}

impl AuthConfig {
    pub fn scheme(&self) -> AuthScheme {
        match self {
            Self::Bearer { .. } => AuthScheme::Bearer,
            Self::Basic(_) => AuthScheme::Basic,
            Self::ApiKey(_) => AuthScheme::ApiKey,
        }
    }

    pub fn default_for(scheme: AuthScheme) -> Self {
        match scheme {
            AuthScheme::Bearer => Self::Bearer {
                token_expr: "{{accessToken}}".to_owned(),
            },
            AuthScheme::Basic => Self::Basic(BasicCredentials::UserPass {
                username_expr: "{{basicUser}}".to_owned(),
                password_expr: "{{basicPassword}}".to_owned(),
            }),
            AuthScheme::ApiKey => Self::ApiKey(ApiKeyConfig::default()),
        }
    }

    /// Detect any literal secret values present in `.http` instead of `{{...}}` placeholders.
    pub fn hardcoded_secret(&self) -> Option<HardcodedSecret> {
        match self {
            Self::Bearer { token_expr } => {
                has_hardcoded_secret_literal(token_expr).then(|| HardcodedSecret {
                    field_label: "Bearer token",
                    suggested_var: "accessToken".to_owned(),
                    literal_value: token_expr.trim().to_owned(),
                    slot: SecretSlot::BearerToken,
                })
            }
            Self::Basic(BasicCredentials::UserPass {
                username_expr,
                password_expr,
            }) => {
                if has_hardcoded_secret_literal(password_expr) {
                    Some(HardcodedSecret {
                        field_label: "Basic password",
                        suggested_var: "basicPassword".to_owned(),
                        literal_value: password_expr.trim().to_owned(),
                        slot: SecretSlot::BasicPassword,
                    })
                } else if has_hardcoded_secret_literal(username_expr) {
                    Some(HardcodedSecret {
                        field_label: "Basic username",
                        suggested_var: "basicUser".to_owned(),
                        literal_value: username_expr.trim().to_owned(),
                        slot: SecretSlot::BasicUsername,
                    })
                } else {
                    None
                }
            }
            Self::Basic(BasicCredentials::Encoded { token_expr }) => {
                has_hardcoded_secret_literal(token_expr).then(|| HardcodedSecret {
                    field_label: "Basic credentials",
                    suggested_var: "basicAuth".to_owned(),
                    literal_value: token_expr.trim().to_owned(),
                    slot: SecretSlot::BasicEncoded,
                })
            }
            Self::ApiKey(cfg) => {
                has_hardcoded_secret_literal(&cfg.value_expr).then(|| HardcodedSecret {
                    field_label: "API key",
                    suggested_var: suggest_secret_var_name(&cfg.name),
                    literal_value: cfg.value_expr.trim().to_owned(),
                    slot: SecretSlot::ApiKeyValue,
                })
            }
        }
    }

    /// Return a new [`AuthConfig`] with `slot` replaced by `{{var_name}}`.
    pub fn with_placeholder(&self, slot: SecretSlot, var_name: &str) -> Self {
        let placeholder = format!("{{{{{var_name}}}}}");
        let mut next = self.clone();
        match (&mut next, slot) {
            (Self::Bearer { token_expr }, SecretSlot::BearerToken) => {
                *token_expr = placeholder;
            }
            (
                Self::Basic(BasicCredentials::UserPass { username_expr, .. }),
                SecretSlot::BasicUsername,
            ) => {
                *username_expr = placeholder;
            }
            (
                Self::Basic(BasicCredentials::UserPass { password_expr, .. }),
                SecretSlot::BasicPassword,
            ) => {
                *password_expr = placeholder;
            }
            (Self::Basic(BasicCredentials::Encoded { token_expr }), SecretSlot::BasicEncoded) => {
                *token_expr = placeholder;
            }
            (Self::ApiKey(cfg), SecretSlot::ApiKeyValue) => {
                cfg.value_expr = placeholder;
            }
            _ => {}
        }
        next
    }

    /// Render a single-line preview of how this auth config appears in `.http`.
    pub fn http_preview(&self) -> String {
        match self {
            Self::Bearer { token_expr } => format!("Authorization: Bearer {}", token_expr.trim()),
            Self::Basic(BasicCredentials::UserPass {
                username_expr,
                password_expr,
            }) => {
                let u = username_expr.trim();
                let p = password_expr.trim();
                if p.is_empty() {
                    format!("Authorization: Basic {u}")
                } else {
                    format!("Authorization: Basic {u} {p}")
                }
            }
            Self::Basic(BasicCredentials::Encoded { token_expr }) => {
                format!("Authorization: Basic {}", token_expr.trim())
            }
            Self::ApiKey(cfg) => match cfg.location {
                ApiKeyLocation::Header => format!("{}: {}", cfg.name.trim(), cfg.value_expr.trim()),
                ApiKeyLocation::Query => format!("?{}={}", cfg.name.trim(), cfg.value_expr.trim()),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretSlot {
    BearerToken,
    BasicUsername,
    BasicPassword,
    BasicEncoded,
    ApiKeyValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardcodedSecret {
    pub field_label: &'static str,
    pub suggested_var: String,
    pub literal_value: String,
    pub slot: SecretSlot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedAuth {
    pub config: AuthConfig,
    /// Index in `Request::headers` if backed by a header row (`Authorization` or API key header).
    pub header_index: Option<usize>,
}

/// Returns `true` when `expr` contains non-whitespace characters outside `{{...}}` placeholders,
/// indicating a hardcoded literal credential stored in `.http`.
pub fn has_hardcoded_secret_literal(expr: &str) -> bool {
    let mut rest = expr.trim();
    if rest.is_empty() {
        return false;
    }
    while let Some(start) = rest.find("{{") {
        if !rest[..start].trim().is_empty() {
            return true;
        }
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return true;
        };
        rest = &after[end + 2..];
    }
    !rest.trim().is_empty()
}

/// Extract simple `{{varName}}` variable names (excluding `# @name` response references)
/// referenced inside `expr`, in appearance order and deduplicated.
pub fn extract_placeholder_names(expr: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = expr;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let inner = after[..end].trim();
        let is_response_ref = matches!(
            crate::response_ref::ResponseRef::parse(inner),
            Ok(Some(_)) | Err(_)
        );
        if !is_response_ref
            && crate::env::is_valid_name(inner)
            && !names.iter().any(|existing| existing == inner)
        {
            names.push(inner.to_owned());
        }
        rest = &after[end + 2..];
    }
    names
}

/// Suggest a clean camelCase `.env.local` variable name for an API key header or query param.
pub fn suggest_secret_var_name(key_name: &str) -> String {
    let trimmed = key_name.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("x-api-key")
        || trimmed.eq_ignore_ascii_case("api-key")
        || trimmed.eq_ignore_ascii_case("api_key")
        || trimmed.eq_ignore_ascii_case("apikey")
    {
        return "apiKey".to_owned();
    }
    let parts: Vec<&str> = trimmed
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return "apiKey".to_owned();
    }
    let mut out = String::new();
    for (idx, part) in parts.iter().enumerate() {
        let lower: Cow<'_, str> = if part.chars().all(|c| c.is_ascii_uppercase()) {
            Cow::Owned(part.to_ascii_lowercase())
        } else {
            Cow::Borrowed(part)
        };
        let mut chars = lower.chars();
        if let Some(first) = chars.next() {
            if idx == 0 {
                out.push(first.to_ascii_lowercase());
            } else {
                out.push(first.to_ascii_uppercase());
            }
            out.push_str(chars.as_str());
        }
    }
    if crate::env::is_valid_name(&out) {
        out
    } else {
        "apiKey".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hardcoded_secret_literals_without_flagging_placeholders() {
        assert!(!has_hardcoded_secret_literal(""));
        assert!(!has_hardcoded_secret_literal("   "));
        assert!(!has_hardcoded_secret_literal("{{accessToken}}"));
        assert!(!has_hardcoded_secret_literal(
            "{{auth/login.http#login.response.body.access_token}}"
        ));
        assert!(!has_hardcoded_secret_literal("{{a}}{{b}}"));

        assert!(has_hardcoded_secret_literal("sk_live_12345"));
        assert!(has_hardcoded_secret_literal("prefix_{{token}}"));
        assert!(has_hardcoded_secret_literal("{{unclosed"));
    }

    #[test]
    fn extracts_placeholder_names_and_ignores_response_refs() {
        assert_eq!(
            extract_placeholder_names("{{token}} {{other}} {{token}}"),
            vec!["token", "other"]
        );
        assert!(extract_placeholder_names("{{login.response.body.access_token}}").is_empty());
    }

    #[test]
    fn suggests_clean_variable_names() {
        assert_eq!(suggest_secret_var_name("X-API-Key"), "apiKey");
        assert_eq!(suggest_secret_var_name("api_key"), "apiKey");
        assert_eq!(suggest_secret_var_name("X-Tenant-Token"), "xTenantToken");
        assert_eq!(suggest_secret_var_name("123bad"), "apiKey");
    }
}

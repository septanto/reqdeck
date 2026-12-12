use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

/// Current Unix epoch time in seconds (0 if system clock predates the epoch).
pub fn current_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpiryStatus {
    Valid { remaining_secs: i64 },
    Expired { ago_secs: i64 },
    NotYetValid { starts_in_secs: i64 },
    NoExpiry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JwtClaimRow {
    pub key: String,
    pub value: String,
    pub raw_epoch: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JwtInspection {
    pub header_json: String,
    pub claims_json: String,
    pub alg: Option<String>,
    pub typ: Option<String>,
    pub kid: Option<String>,
    pub claims: Vec<JwtClaimRow>,
    pub scopes: Vec<String>,
    pub iat_epoch: Option<i64>,
    pub nbf_epoch: Option<i64>,
    pub exp_epoch: Option<i64>,
    pub masked_preview: String,
}

impl JwtInspection {
    pub fn expiry_status(&self, now_epoch_secs: i64) -> ExpiryStatus {
        if let Some(nbf) = self.nbf_epoch
            && now_epoch_secs < nbf
        {
            return ExpiryStatus::NotYetValid {
                starts_in_secs: nbf - now_epoch_secs,
            };
        }
        match self.exp_epoch {
            Some(exp) if exp > now_epoch_secs => ExpiryStatus::Valid {
                remaining_secs: exp - now_epoch_secs,
            },
            Some(exp) => ExpiryStatus::Expired {
                ago_secs: now_epoch_secs - exp,
            },
            None => ExpiryStatus::NoExpiry,
        }
    }

    pub fn claim(&self, key: &str) -> Option<&str> {
        self.claims
            .iter()
            .find(|row| row.key == key)
            .map(|row| row.value.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuth2TokenResponse {
    /// Raw access token kept strictly in-memory for the session (never persisted to disk).
    pub access_token: String,
    pub access_token_masked: String,
    pub access_token_jwt: Option<JwtInspection>,
    pub token_type: Option<String>,
    pub expires_in: Option<u64>,
    pub scopes: Vec<String>,
    pub refresh_token_masked: Option<String>,
    pub id_token: Option<String>,
    pub id_token_masked: Option<String>,
    pub id_token_jwt: Option<JwtInspection>,
}

/// Mask a token string so only its short non-sensitive prefix is shown by default.
pub fn mask_token_preview(token: &str) -> String {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let char_count = trimmed.chars().count();
    if char_count <= 12 {
        return "••••••••".to_owned();
    }
    let prefix: String = trimmed.chars().take(16).collect();
    format!("{prefix}…••••••••")
}

/// Decode and inspect an unsigned/unverified JWT (`header.payload.signature`).
///
/// Returns `None` when `token` is not a well-formed 3-segment base64url JSON JWT.
pub fn inspect_jwt(token: &str) -> Option<JwtInspection> {
    let trimmed = token.trim();
    let mut parts = trimmed.split('.');
    let header_b64 = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig_b64 = parts.next()?;
    if parts.next().is_some() || header_b64.is_empty() || payload_b64.is_empty() {
        return None;
    }

    let header_bytes = decode_base64url(header_b64)?;
    let payload_bytes = decode_base64url(payload_b64)?;

    let header_val: Value = serde_json::from_slice(&header_bytes).ok()?;
    let payload_val: Value = serde_json::from_slice(&payload_bytes).ok()?;
    let header_obj = header_val.as_object()?;
    let payload_obj = payload_val.as_object()?;

    let alg = header_obj
        .get("alg")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let typ = header_obj
        .get("typ")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let kid = header_obj
        .get("kid")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let header_json = serde_json::to_string_pretty(&header_val).ok()?;
    let claims_json = serde_json::to_string_pretty(&payload_val).ok()?;

    let iat_epoch = payload_obj.get("iat").and_then(as_epoch_i64);
    let nbf_epoch = payload_obj.get("nbf").and_then(as_epoch_i64);
    let exp_epoch = payload_obj.get("exp").and_then(as_epoch_i64);

    let scopes = extract_scopes_from_object(payload_obj);

    let priority = [
        "sub", "iss", "aud", "jti", "iat", "nbf", "exp", "scope", "scp",
    ];
    let mut claims = Vec::with_capacity(payload_obj.len());
    for key in priority {
        if let Some(val) = payload_obj.get(key) {
            claims.push(claim_row(key, val));
        }
    }
    for (key, val) in payload_obj {
        if !priority.contains(&key.as_str()) {
            claims.push(claim_row(key, val));
        }
    }

    Some(JwtInspection {
        header_json,
        claims_json,
        alg,
        typ,
        kid,
        claims,
        scopes,
        iat_epoch,
        nbf_epoch,
        exp_epoch,
        masked_preview: mask_token_preview(trimmed),
    })
}

fn decode_base64url(segment: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(segment)
        .or_else(|_| URL_SAFE.decode(segment))
        .ok()
}

fn as_epoch_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(u) = value.as_u64() {
        return i64::try_from(u).ok();
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f >= (i64::MIN as f64)
        && f <= (i64::MAX as f64)
    {
        return Some(f as i64);
    }
    None
}

fn claim_row(key: &str, value: &Value) -> JwtClaimRow {
    let raw_epoch = if matches!(key, "iat" | "nbf" | "exp" | "auth_time") {
        as_epoch_i64(value)
    } else {
        None
    };
    let formatted = match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            if items.iter().all(Value::is_string) {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                value.to_string()
            }
        }
        other => other.to_string(),
    };
    JwtClaimRow {
        key: key.to_owned(),
        value: formatted,
        raw_epoch,
    }
}

fn extract_scopes_from_object(obj: &serde_json::Map<String, Value>) -> Vec<String> {
    if let Some(scope_val) = obj.get("scope").or_else(|| obj.get("scp")) {
        return parse_scope_value(scope_val);
    }
    Vec::new()
}

fn parse_scope_value(value: &Value) -> Vec<String> {
    match value {
        Value::String(s) => s
            .split_whitespace()
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .flat_map(|s| s.split_whitespace())
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// Detect an RFC 6749 OAuth2 JSON token response (or JSON body with an `access_token` string).
///
/// Inspects `access_token` and optional `id_token` as JWTs when applicable, and keeps all raw
/// tokens strictly in memory.
pub fn detect_oauth2_response(body: &[u8]) -> Option<OAuth2TokenResponse> {
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(crate::strip_utf8_bom_bytes(body))
    else {
        return None;
    };
    let access_token = obj
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();

    let access_token_jwt = inspect_jwt(&access_token);
    let token_type = obj
        .get("token_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let expires_in = obj.get("expires_in").and_then(Value::as_u64);

    let mut scopes = obj.get("scope").map(parse_scope_value).unwrap_or_default();
    if scopes.is_empty()
        && let Some(jwt) = &access_token_jwt
    {
        scopes = jwt.scopes.clone();
    }

    let refresh_token_masked = obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(mask_token_preview);

    let id_token = obj
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let id_token_masked = id_token.as_deref().map(mask_token_preview);
    let id_token_jwt = id_token.as_deref().and_then(inspect_jwt);

    Some(OAuth2TokenResponse {
        access_token_masked: mask_token_preview(&access_token),
        access_token,
        access_token_jwt,
        token_type,
        expires_in,
        scopes,
        refresh_token_masked,
        id_token,
        id_token_masked,
        id_token_jwt,
    })
}

/// Format a Unix epoch timestamp (seconds) as `YYYY-MM-DD HH:MM:SS UTC` using Howard Hinnant's
/// civil-from-days algorithm (dependency-free).
pub fn format_utc_timestamp(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    let secs_of_day = epoch_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// Format a non-negative duration in seconds into a compact human string (e.g. `42m`, `59m 12s`, `3d 4h`).
pub fn format_relative_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    let rem_secs = secs % 60;
    if mins < 60 {
        return if rem_secs == 0 || mins >= 10 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem_secs}s")
        };
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 48 {
        return if rem_mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {rem_mins}m")
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {rem_hours}h")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jwt(header: &str, payload: &str) -> String {
        let h = URL_SAFE_NO_PAD.encode(header.as_bytes());
        let p = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        format!("{h}.{p}.sig")
    }

    #[test]
    fn inspects_jwt_claims_scopes_and_expiry_status() {
        let token = make_jwt(
            r#"{"alg":"RS256","typ":"JWT","kid":"k1"}"#,
            r#"{"sub":"usr_1","iss":"https://auth.test","aud":"api","iat":1700000000,"exp":1700003600,"scope":"read:users write:quotes"}"#,
        );
        let jwt = inspect_jwt(&token).expect("valid JWT");
        assert_eq!(jwt.alg.as_deref(), Some("RS256"));
        assert_eq!(jwt.typ.as_deref(), Some("JWT"));
        assert_eq!(jwt.kid.as_deref(), Some("k1"));
        assert_eq!(jwt.claim("sub"), Some("usr_1"));
        assert_eq!(jwt.scopes, vec!["read:users", "write:quotes"]);
        assert_eq!(
            jwt.expiry_status(1_700_000_600),
            ExpiryStatus::Valid {
                remaining_secs: 3000
            }
        );
        assert_eq!(
            jwt.expiry_status(1_700_004_000),
            ExpiryStatus::Expired { ago_secs: 400 }
        );
        assert!(inspect_jwt("not.a.jwt.with.four").is_none());
        assert!(inspect_jwt("opaque-token").is_none());
    }

    #[test]
    fn detects_oauth2_json_response_and_falls_back_to_jwt_scopes() {
        let jwt = make_jwt(
            r#"{"alg":"HS256","typ":"JWT"}"#,
            r#"{"sub":"42","scope":"openid profile"}"#,
        );
        let body = format!(
            r#"{{"access_token":"{jwt}","token_type":"Bearer","expires_in":3600,"refresh_token":"rt_super_secret_value"}}"#
        );
        let parsed = detect_oauth2_response(body.as_bytes()).expect("oauth2 response");
        assert_eq!(parsed.token_type.as_deref(), Some("Bearer"));
        assert_eq!(parsed.expires_in, Some(3600));
        assert_eq!(parsed.scopes, vec!["openid", "profile"]);
        assert!(parsed.access_token_jwt.is_some());
        assert!(
            parsed
                .refresh_token_masked
                .as_deref()
                .is_some_and(|m| m.contains("••••••••") && !m.contains("secret_value"))
        );

        assert!(detect_oauth2_response(br#"{"id":1,"name":"Ada"}"#).is_none());
    }

    #[test]
    fn formats_utc_timestamps_and_durations_accurately() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(
            format_utc_timestamp(1_700_000_000),
            "2023-11-14 22:13:20 UTC"
        );
        // Leap day 2024-02-29 12:00:00 UTC = 1709208000
        assert_eq!(
            format_utc_timestamp(1_709_208_000),
            "2024-02-29 12:00:00 UTC"
        );
        assert_eq!(format_relative_duration(45), "45s");
        assert_eq!(format_relative_duration(3552), "59m");
        assert_eq!(format_relative_duration(312), "5m 12s");
        assert_eq!(format_relative_duration(5400), "1h 30m");
    }
}

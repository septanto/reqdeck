pub mod basic;
pub mod env_local;
pub mod http_edit;
pub mod jwt;
pub mod model;

pub use basic::encode_basic_authorization_header;
pub use env_local::{
    EnvLocalSummary, GitignoreStatus, env_local_gitignore_status, summarize_env_local,
    upsert_env_local_secret,
};
pub use http_edit::{
    apply_auth, detect_auth_from_request, find_api_key_header_index, get_query_param,
};
pub use jwt::{
    ExpiryStatus, JwtClaimRow, JwtInspection, OAuth2TokenResponse, current_epoch_secs,
    detect_oauth2_response, format_relative_duration, format_utc_timestamp, inspect_jwt,
    mask_token_preview,
};
pub use model::{
    ApiKeyConfig, ApiKeyLocation, AuthConfig, AuthScheme, BasicCredentials, DetectedAuth,
    HardcodedSecret, SecretSlot, extract_placeholder_names, has_hardcoded_secret_literal,
    suggest_secret_var_name,
};

//! 供应商级「请求配置」的请求头装配。实现已迁至 `kivio-providers`。

pub use kivio_providers::provider_request::{
    apply_api_key_auth, is_claude_code_identity, is_codex_identity, is_reserved_header_key,
    is_usable_header, is_valid_header_key, is_valid_header_value, session_uuid, upsert_pair,
    CLAUDE_CODE_BUILTIN_VERSION, CLAUDE_CODE_SYSTEM_PREFIX, CODEX_BUILTIN_VERSION,
    GROK_BUILTIN_VERSION,
};

pub fn device_id() -> &'static str {
    crate::provider_oauth::ensure_host_installed();
    kivio_providers::provider_request::device_id()
}

pub fn header_pairs(
    provider: &crate::settings::ModelProvider,
    conversation_id: Option<&str>,
) -> Vec<(String, String)> {
    crate::provider_oauth::ensure_host_installed();
    kivio_providers::provider_request::header_pairs(provider, conversation_id)
}

pub fn model_header_pairs(
    provider: &crate::settings::ModelProvider,
    conversation_id: Option<&str>,
    session_affinity: bool,
    stream: bool,
) -> Vec<(String, String)> {
    crate::provider_oauth::ensure_host_installed();
    kivio_providers::provider_request::model_header_pairs(
        provider,
        conversation_id,
        session_affinity,
        stream,
    )
}

pub fn apply(
    request: reqwest::RequestBuilder,
    provider: &crate::settings::ModelProvider,
    conversation_id: Option<&str>,
) -> reqwest::RequestBuilder {
    crate::provider_oauth::ensure_host_installed();
    kivio_providers::provider_request::apply(request, provider, conversation_id)
}

use crate::provider::ApiProtocol;
use reqwest::RequestBuilder;

/// Only apply credentials already bound to this route. Never let a manifest
/// specify arbitrary header names or interpolate environment variables.
pub fn authorize(request: RequestBuilder, protocol: ApiProtocol, key: &str) -> RequestBuilder {
    let key = key.trim();
    if key.is_empty() {
        return request;
    }
    match protocol {
        ApiProtocol::Anthropic => request
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01"),
        ApiProtocol::Gemini => request.header("x-goog-api-key", key),
        ApiProtocol::ChatCompletions | ApiProtocol::OpenAiResponses => request.bearer_auth(key),
    }
}

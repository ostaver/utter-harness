use super::{
    ChatRequestParams, Value, build_api_messages, effective_temperature, json,
    resolve_effort_for_model, supports_stream_options, supports_temperature,
};

pub(super) fn request(params: &mut ChatRequestParams) -> (String, Value, bool) {
    let provider = crate::providers::registry::for_route(&params.base_url, params.protocol);

    let url = format!("{}/chat/completions", params.base_url.trim_end_matches('/'));
    let mut payload = json!({
        "model": params.model,
        "stream": true,
    });
    if provider.is_none_or(|p| p.sampling) && supports_temperature(&params.base_url, &params.model)
    {
        payload["temperature"] = json!(effective_temperature(&params.model, params.temperature));
    }
    payload["messages"] = build_api_messages(&params.system_prompt, &params.messages);

    if let Some(effort) = resolve_effort_for_model(
        &params.base_url,
        &params.model,
        &params.reasoning_effort,
        false,
    ) {
        payload["reasoning_effort"] = Value::String(effort.to_string());
    }
    if provider.is_none_or(|p| p.stream_usage)
        && params.stream_include_usage
        && supports_stream_options(&params.base_url, &params.model)
    {
        payload["stream_options"] = json!({ "include_usage": true });
    }
    let tools = params.tools.take().filter(|t| !t.is_empty());
    let tools_offered = tools.is_some();
    if let Some(tools) = tools {
        payload["tools"] = Value::Array(tools);
        payload["tool_choice"] =
            Value::String(params.tool_choice.take().unwrap_or_else(|| "auto".into()));
    }
    (url, payload, tools_offered)
}

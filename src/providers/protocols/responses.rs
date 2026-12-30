use super::{
    ChatRequestParams, Value, build_responses_input, convert_tools_for_responses,
    effective_temperature, json, replace_native_web_search_with_local, resolve_effort_for_model,
    supports_encrypted_reasoning, supports_native_web_search, supports_temperature,
};

pub(super) fn request(params: &mut ChatRequestParams) -> (String, Value, bool) {
    let provider = crate::providers::registry::for_route(&params.base_url, params.protocol);

    let url = format!("{}/responses", params.base_url.trim_end_matches('/'));
    let mut payload = json!({
        "model": params.model,
        "stream": true,
        "store": false,
    });
    if !params.system_prompt.trim().is_empty() {
        payload["instructions"] = Value::String(std::mem::take(&mut params.system_prompt));
    }
    payload["input"] = build_responses_input(&params.messages);

    if let Some(effort) = resolve_effort_for_model(
        &params.base_url,
        &params.model,
        &params.reasoning_effort,
        true,
    ) {
        payload["reasoning"] = json!({
            "effort": effort,
            "summary": "auto",
        });
        if supports_encrypted_reasoning(&params.base_url, &params.model) {
            payload["include"] = json!(["reasoning.encrypted_content"]);
        }
    } else if provider.is_none_or(|p| p.sampling)
        && supports_temperature(&params.base_url, &params.model)
    {
        payload["temperature"] = json!(effective_temperature(&params.model, params.temperature));
    }
    let tools = params.tools.take().filter(|t| !t.is_empty());
    let tools_offered = tools.is_some();
    if let Some(tools) = tools {
        let mut converted = convert_tools_for_responses(tools);
        if !supports_native_web_search(&params.base_url, &params.model) {
            replace_native_web_search_with_local(&mut converted);
        }
        payload["tools"] = Value::Array(converted);
        payload["tool_choice"] =
            Value::String(params.tool_choice.take().unwrap_or_else(|| "auto".into()));
    }
    (url, payload, tools_offered)
}

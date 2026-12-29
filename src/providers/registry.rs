//! Official endpoints and defaults. Custom hosts stay on Chat Completions.
use crate::provider::ApiProtocol;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub protocol: ApiProtocol,
}

pub static PROVIDERS: &[Provider] = &[
    Provider {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-6.3-astra",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "openai-codex",
        label: "ChatGPT",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-6.3-astra",
        protocol: ApiProtocol::OpenAiResponses,
    },
    Provider {
        id: "anthropic",
        label: "Anthropic",
        base_url: "https://api.anthropic.com/v1",
        default_model: "claude-sonnet-4-5",
        protocol: ApiProtocol::Anthropic,
    },
    Provider {
        id: "google",
        label: "Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        default_model: "gemini-flash-latest",
        protocol: ApiProtocol::Gemini,
    },
    Provider {
        id: "xai",
        label: "xAI",
        base_url: "https://api.x.ai/v1",
        default_model: "grok-4.7",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "mistral",
        label: "Mistral",
        base_url: "https://api.mistral.ai/v1",
        default_model: "mistral-large-latest",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "openrouter",
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        default_model: "openrouter/auto",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com",
        default_model: "deepseek-v4-pro",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "groq",
        label: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        default_model: "llama-3.3-70b-versatile",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "moonshot",
        label: "Moonshot",
        base_url: "https://api.moonshot.ai/v1",
        default_model: "kimi-k3",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "zai",
        label: "Z.ai",
        base_url: "https://api.z.ai/api/anthropic",
        default_model: "glm-5.4",
        protocol: ApiProtocol::Anthropic,
    },
    Provider {
        id: "minimax",
        label: "MiniMax",
        base_url: "https://api.minimax.io/anthropic",
        default_model: "MiniMax-M2.7",
        protocol: ApiProtocol::Anthropic,
    },
    Provider {
        id: "together",
        label: "Together",
        base_url: "https://api.together.xyz/v1",
        default_model: "MiniMaxAI/MiniMax-M2.7",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "fireworks",
        label: "Fireworks",
        base_url: "https://api.fireworks.ai/inference/v1",
        default_model: "deepseek-v4-pro",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "cerebras",
        label: "Cerebras",
        base_url: "https://api.cerebras.ai/v1",
        default_model: "gpt-oss-120b",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "nvidia",
        label: "NVIDIA",
        base_url: "https://integrate.api.nvidia.com/v1",
        default_model: "deepseek-ai/deepseek-v4-pro",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "github-copilot",
        label: "GitHub Copilot",
        base_url: "https://api.githubcopilot.com",
        default_model: "claude-haiku-4.5",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "opencode-zen",
        label: "OpenCode Zen",
        base_url: "https://opencode.ai/inference/v1",
        default_model: "beam-free",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "opencode-go",
        label: "OpenCode Go",
        base_url: "https://opencode.ai/inference/go/v1",
        default_model: "beam-free",
        protocol: ApiProtocol::ChatCompletions,
    },
    Provider {
        id: "subq",
        label: "SubQ",
        base_url: "https://api.subq.ai/v1",
        default_model: crate::models::DEFAULT_SUBQ_MODEL,
        protocol: ApiProtocol::ChatCompletions,
    },
];

fn same_endpoint(base: &str, official: &str) -> bool {
    let (Ok(base), Ok(official)) = (
        reqwest::Url::parse(base.trim()),
        reqwest::Url::parse(official),
    ) else {
        return false;
    };
    let path = |url: &reqwest::Url| url.path().trim_end_matches('/').to_string();
    base.scheme() == official.scheme()
        && base.host_str() == official.host_str()
        && base.port_or_known_default() == official.port_or_known_default()
        && path(&base) == path(&official)
}

/// Native wire protocol for an API-key base URL (custom hosts stay on Chat Completions).
pub fn protocol_for_base(base: &str) -> ApiProtocol {
    resolve(base)
        .map(|provider| provider.protocol)
        .unwrap_or(ApiProtocol::ChatCompletions)
}

/// Longest official path wins so OpenCode Go is not mistaken for OpenCode Zen.
pub fn resolve(base: &str) -> Option<&'static Provider> {
    PROVIDERS
        .iter()
        .filter(|provider| provider.id != "openai-codex" && same_endpoint(base, provider.base_url))
        .max_by_key(|provider| provider.base_url.len())
}

pub fn for_route(base: &str, protocol: ApiProtocol) -> Option<&'static Provider> {
    if protocol == ApiProtocol::OpenAiResponses
        && reqwest::Url::parse(base.trim())
            .is_ok_and(|url| url.host_str() == Some("api.openai.com"))
    {
        return PROVIDERS
            .iter()
            .find(|provider| provider.id == "openai-codex");
    }
    resolve(base).filter(|provider| provider.protocol == protocol)
}

pub fn api_presets() -> impl Iterator<Item = &'static Provider> {
    PROVIDERS
        .iter()
        .filter(|provider| provider.id != "openai-codex")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_has_a_catalog_default_and_custom_hosts_stay_generic() {
        for provider in PROVIDERS {
            let found = crate::catalog::lookup(
                provider.base_url,
                provider.protocol,
                provider.default_model,
            );
            assert!(found.is_some(), "{}", provider.id);
            assert!(
                found.unwrap().context_window.is_some(),
                "{}",
                provider.default_model
            );
        }
        assert!(resolve("https://example.test/v1").is_none());
        assert_eq!(
            resolve("https://opencode.ai/inference/go/v1").unwrap().id,
            "opencode-go"
        );
        assert_eq!(
            resolve("https://api.z.ai/api/anthropic").unwrap().protocol,
            ApiProtocol::Anthropic
        );
        assert_eq!(
            for_route("https://api.openai.com/v1", ApiProtocol::OpenAiResponses)
                .unwrap()
                .id,
            "openai-codex"
        );
        assert_eq!(
            resolve("https://api.openai.com/v1").unwrap().protocol,
            ApiProtocol::ChatCompletions
        );
    }
}

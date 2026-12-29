//! Compiled, immutable connection definitions. Only parse models for providers in use.
use super::schema::Metadata;
use crate::provider::ApiProtocol;
use std::collections::BTreeMap;
use std::sync::LazyLock;

type Models = BTreeMap<String, Metadata>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Auth {
    Token,
    ChatGpt,
    Loopback,
}

pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    aliases: &'static [&'static str],
    pub default_model: &'static str,
    pub reasoning_effort: Option<&'static str>,
    pub protocol: ApiProtocol,
    auth: Auth,
    pub dated_aliases: bool,
    pub model_prefix: &'static str,
    pub fallback_provider: Option<&'static str>,
    pub sampling: bool,
    pub stream_usage: bool,
    models: fn() -> &'static Models,
}

#[derive(serde::Deserialize)]
struct Bundle {
    models: Models,
}
macro_rules! bundled {
    ($id:literal) => {
        || {
            static ROWS: LazyLock<Models> = LazyLock::new(|| {
                let data = include_str!(concat!(env!("OUT_DIR"), "/", $id, ".json"));
                serde_json::from_str::<Bundle>(data).expect($id).models
            });
            &ROWS
        }
    };
}
include!(concat!(env!("OUT_DIR"), "/providers.rs"));

impl Provider {
    pub fn models(&self) -> &'static Models {
        super::updates::models(self.id).unwrap_or_else(self.models)
    }
    pub fn bundled_models(&self) -> &'static Models {
        (self.models)()
    }
    fn matches(&self, base: &str) -> bool {
        self.base_url == base || self.aliases.contains(&base)
    }
}

fn endpoint(base: &str, plan: bool) -> Option<&'static Provider> {
    let base = base.trim().trim_end_matches('/');
    let find = |s: &str| {
        PROVIDERS
            .iter()
            .find(|p| (p.auth == Auth::ChatGpt) == plan && p.matches(s))
    };
    if let Some(p) = find(base) {
        return Some(p);
    }
    let url = reqwest::Url::parse(base).ok()?;
    find(url.as_str().trim_end_matches('/'))
}

pub fn protocol_for_base(base: &str) -> ApiProtocol {
    resolve(base).map_or(ApiProtocol::ChatCompletions, |p| p.protocol)
}

pub fn resolve(base: &str) -> Option<&'static Provider> {
    endpoint(base, false)
}

pub fn for_route(base: &str, protocol: ApiProtocol) -> Option<&'static Provider> {
    endpoint(base, protocol == ApiProtocol::OpenAiResponses).filter(|p| p.protocol == protocol)
}

pub fn api_presets() -> impl Iterator<Item = &'static Provider> {
    PROVIDERS.iter().filter(|p| p.auth != Auth::ChatGpt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_has_a_catalog_default_and_custom_hosts_stay_generic() {
        for provider in PROVIDERS {
            let route = for_route(provider.base_url, provider.protocol).unwrap();
            assert_eq!(route.id, provider.id);
            if provider.auth == Auth::Loopback {
                assert!(route.models().is_empty());
                continue;
            }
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
        for custom in [
            "https://example.test/v1",
            "https://api.anthropic.com/proxy",
            "https://api.anthropic.com:9000/v1",
            "http://api.anthropic.com/v1",
        ] {
            assert!(resolve(custom).is_none());
        }
        assert_eq!(
            resolve("https://API.MOONSHOT.CN:443/v1/").unwrap().id,
            "moonshot"
        );
        assert!(
            for_route(
                "https://api.openai.com/custom",
                ApiProtocol::OpenAiResponses
            )
            .is_none()
        );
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

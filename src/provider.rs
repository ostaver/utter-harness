//! Resolve credentials, endpoint, and wire protocol once per turn, including
//! tool continuations.
use crate::catalog::{self, Pricing};
use crate::model_filter::is_subq_savant_model;
use crate::models::{EnvConfig, ProviderMode, ProviderModel, Settings};
use crate::providers::auth::chatgpt::{CHATGPT_API_BASE_URL, ChatGptAuth, DEFAULT_CHATGPT_MODEL};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApiProtocol {
    #[default]
    ChatCompletions,
    OpenAiResponses,
    Anthropic,
    Gemini,
}

#[derive(Clone)]
pub struct Route {
    pub model: String,
    pub base_url: String,
    pub api_key: String,
    pub protocol: ApiProtocol,
    pub chatgpt_auth: Option<ChatGptAuth>,
    pub pricing: Pricing,
    pub context_window: Option<u64>,
    pub reasoning: Option<bool>,
    pub efforts: Vec<String>,
}

fn is_subq(env: &EnvConfig, model: &str) -> bool {
    env.subq_enabled()
        && !model.is_empty()
        && (model == env.effective_subq_model()
            || (model.starts_with(['s', 'S']) && is_subq_savant_model(model)))
}

pub fn sign_in_chatgpt(settings: &mut Settings, auth: ChatGptAuth) {
    settings.chatgpt_auth = auth;
    settings.provider_mode = Some(ProviderMode::ChatGpt);
    crate::providers::auth::chatgpt::DEFAULT_CHATGPT_REASONING_EFFORT
        .clone_into(&mut settings.reasoning_effort);
}

pub fn default_model<'a>(
    env: &'a EnvConfig,
    settings: &Settings,
    models: &'a [ProviderModel],
) -> &'a str {
    let mode = settings.effective_provider_mode(env);
    if mode == ProviderMode::Local {
        return models.first().map_or("", |m| &m.id);
    }
    let base = env.effective_api_base_url(settings);
    // The secondary SubQ picker entry is not a primary discovery result.
    let first = models.iter().find(|m| !is_subq(env, &m.id));
    let configured = env.default_model.trim();
    // A successful provider listing supersedes obsolete .env defaults.
    // Offline fallback includes the configured ID even for private models.
    if mode == ProviderMode::ApiKey
        && !configured.is_empty()
        && base.trim_end_matches('/') == env.api_base_url.trim().trim_end_matches('/')
        && (first.is_none() || models.iter().any(|m| m.id == configured))
    {
        return configured;
    }
    if mode == ProviderMode::ChatGpt && models.iter().any(|m| m.id == DEFAULT_CHATGPT_MODEL) {
        return DEFAULT_CHATGPT_MODEL;
    }
    if let Some(model) = first {
        return &model.id;
    }
    let fallback = match mode {
        ProviderMode::ChatGpt => DEFAULT_CHATGPT_MODEL,
        ProviderMode::ApiKey => {
            catalog::default_id(base, crate::providers::registry::protocol_for_base(base))
        }
        ProviderMode::Local => unreachable!(),
    };
    if is_subq(env, fallback) { "" } else { fallback }
}

/// Borrow the same model and endpoint for UI estimates and outbound requests,
/// without cloning credentials while rendering.
pub struct Selection<'a> {
    pub model: &'a str,
    pub base_url: &'a str,
    pub protocol: ApiProtocol,
    pub mode: ProviderMode,
    pub subq: bool,
}

impl<'a> Selection<'a> {
    pub fn new(
        env: &'a EnvConfig,
        settings: &'a Settings,
        models: &'a [ProviderModel],
        session: Option<&'a str>,
    ) -> Self {
        let mode = settings.effective_provider_mode(env);
        let model = session
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if !settings.model.trim().is_empty() {
                    settings.model.trim()
                } else if mode == ProviderMode::Local && !settings.local_model.trim().is_empty() {
                    settings.local_model.trim()
                } else {
                    default_model(env, settings, models)
                }
            });
        let subq = mode != ProviderMode::Local && is_subq(env, model);
        let (base_url, protocol) = match mode {
            ProviderMode::Local => (
                settings.local_runtime.base_url(),
                ApiProtocol::ChatCompletions,
            ),
            _ if subq => (env.effective_subq_base_url(), ApiProtocol::ChatCompletions),
            ProviderMode::ChatGpt => (CHATGPT_API_BASE_URL, ApiProtocol::OpenAiResponses),
            ProviderMode::ApiKey => {
                let base = env.effective_api_base_url(settings);
                let protocol = crate::providers::registry::protocol_for_base(base);
                (base, protocol)
            }
        };
        Self {
            model,
            base_url,
            protocol,
            mode,
            subq,
        }
    }

    pub fn metadata<'m>(&self, models: &'m [ProviderModel]) -> Option<&'m catalog::Metadata> {
        if let Some(model) = models.iter().find(|m| m.id == self.model) {
            return Some(&model.metadata);
        }
        if self.mode == ProviderMode::Local || self.model.is_empty() {
            return None;
        }
        catalog::lookup(self.base_url, self.protocol, self.model)
    }
}

impl Route {
    pub fn resolve(
        env: &EnvConfig,
        settings: &Settings,
        models: &[ProviderModel],
        session: Option<&str>,
    ) -> Self {
        let selection = Selection::new(env, settings, models, session);
        let metadata = selection.metadata(models);
        let (api_key, chatgpt_auth) = match selection.mode {
            ProviderMode::Local => ("", None),
            _ if selection.subq => (env.effective_subq_key(), None),
            ProviderMode::ChatGpt => (
                settings.chatgpt_auth.access_token.trim(),
                settings
                    .chatgpt_auth
                    .is_signed_in()
                    .then(|| settings.chatgpt_auth.clone()),
            ),
            ProviderMode::ApiKey => (env.effective_api_key(settings), None),
        };
        Self {
            model: selection.model.into(),
            base_url: selection.base_url.into(),
            api_key: api_key.into(),
            protocol: selection.protocol,
            chatgpt_auth,
            context_window: metadata.and_then(|m| m.context_window).filter(|&n| n > 0),
            pricing: if selection.mode == ProviderMode::Local {
                Pricing::default()
            } else {
                metadata.and_then(|m| m.pricing).unwrap_or_default()
            },
            reasoning: metadata.and_then(|m| m.reasoning),
            efforts: metadata.map(|m| m.efforts.clone()).unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::provider_origin;

    #[test]
    fn local_route_keeps_remote_keys_out() {
        let mut env = EnvConfig::load();
        env.api_key = "remote-key".into();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::Local),
            model: "qwen3.5:9b".into(),
            ..Default::default()
        };
        for runtime in [
            crate::local::Runtime::Ollama,
            crate::local::Runtime::LlamaCpp,
        ] {
            settings.local_runtime = runtime;
            let route = Route::resolve(&env, &settings, &[], None);
            assert_eq!(route.base_url, runtime.base_url());
            assert_eq!(route.model, "qwen3.5:9b");
            assert!(route.api_key.is_empty());
            assert!(route.chatgpt_auth.is_none());
        }
    }

    #[test]
    fn local_base_url_selects_chat_completions_without_a_key() {
        let mut env = EnvConfig::load();
        env.api_key.clear();
        env.api_base_url = "http://localhost:11434/v1".into();
        env.default_model = "qwen3.5:9b".into();
        let mut settings = Settings::default();
        let route = Route::resolve(&env, &settings, &[], None);
        assert_eq!(route.protocol, ApiProtocol::ChatCompletions);
        assert_eq!(route.model, "qwen3.5:9b");
        assert!(route.api_key.is_empty());

        settings.provider_mode = Some(ProviderMode::ChatGpt);
        assert_eq!(
            settings.effective_provider_mode(&env),
            ProviderMode::ChatGpt
        );
    }

    #[test]
    fn local_route_falls_back_to_local_model_when_model_is_empty() {
        let env = EnvConfig::load();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::Local),
            local_model: "qwen3.5:9b".into(),
            ..Default::default()
        };
        assert_eq!(
            Route::resolve(&env, &settings, &[], None).model,
            "qwen3.5:9b"
        );

        settings.model = "override:4b".into();
        assert_eq!(
            Route::resolve(&env, &settings, &[], None).model,
            "override:4b"
        );
    }

    #[test]
    fn explicit_models_are_scoped_and_the_selected_models_limits_are_pinned() {
        let mut env = EnvConfig::load();
        env.api_base_url = "https://example.org/a/v1/".into();
        env.default_model = " env-model ".into();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            api_base_url: "https://example.org/a/v1".into(),
            ..Default::default()
        };
        let mut models = [
            ProviderModel {
                id: "discovered".into(),
                metadata: catalog::Metadata {
                    context_window: Some(48_000),
                    reasoning: Some(true),
                    efforts: vec!["medium".into()],
                    ..Default::default()
                },
                ..Default::default()
            },
            ProviderModel {
                id: "env-model".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            Route::resolve(&env, &settings, &[], None).model,
            "env-model"
        );
        assert_eq!(
            Route::resolve(&env, &settings, &models, None).model,
            "env-model"
        );
        assert_eq!(
            Route::resolve(&env, &settings, &models[..1], None).model,
            "discovered"
        );
        settings.model = "saved".into();
        assert_eq!(
            Route::resolve(&env, &settings, &models, None).model,
            "saved"
        );
        let route = Route::resolve(&env, &settings, &models, Some(" discovered "));
        models[0].metadata = Default::default();
        assert_eq!(route.model, "discovered");
        assert_eq!(route.context_window, Some(48_000));
        assert_eq!(route.reasoning, Some(true));
        assert_eq!(route.efforts, ["medium"]);
        settings.model.clear();
        settings.api_base_url = "https://example.org/b/v1".into();
        assert_eq!(
            Route::resolve(&env, &settings, &models, None).model,
            "discovered"
        );
        assert!(Route::resolve(&env, &settings, &[], None).model.is_empty());
    }

    #[test]
    fn subq_requires_explicit_selection_and_uses_its_own_endpoint() {
        let mut env = EnvConfig::load();
        env.subq_api_key = "subq-key".into();
        env.subq_api_base_url = crate::models::DEFAULT_SUBQ_API_BASE_URL.into();
        env.subq_model = crate::models::DEFAULT_SUBQ_MODEL.into();
        let settings = Settings {
            provider_mode: Some(ProviderMode::ChatGpt),
            ..Default::default()
        };
        let models = [
            ProviderModel {
                id: env.subq_model.clone(),
                ..Default::default()
            },
            ProviderModel {
                id: "available".into(),
                ..Default::default()
            },
        ];
        let primary = Route::resolve(&env, &settings, &models, None);
        assert_eq!(primary.model, "available");
        assert_eq!(primary.protocol, ApiProtocol::OpenAiResponses);
        let fallback = Route::resolve(&env, &settings, &models[..1], None);
        assert_eq!(fallback.model, DEFAULT_CHATGPT_MODEL);
        let selected = Route::resolve(&env, &settings, &[], Some(&env.subq_model));
        assert_eq!(selected.api_key, "subq-key");
        assert_eq!(selected.base_url, env.subq_api_base_url);
        assert_eq!(selected.protocol, ApiProtocol::ChatCompletions);
        assert!(selected.context_window.is_some());

        env.subq_api_key.clear();
        env.default_model.clear();
        let primary = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            api_base_url: env.subq_api_base_url.clone(),
            ..Default::default()
        };
        let direct = Route::resolve(&env, &primary, &models, None);
        assert_eq!(direct.model, env.subq_model);
        assert_eq!(direct.base_url, env.subq_api_base_url);
    }

    #[test]
    fn local_model_matching_a_hosted_id_uses_only_allocated_context() {
        let env = EnvConfig::load();
        let settings = Settings {
            provider_mode: Some(ProviderMode::Local),
            model: DEFAULT_CHATGPT_MODEL.into(),
            ..Default::default()
        };
        let route = Route::resolve(&env, &settings, &[], None);
        assert_eq!(route.context_window, None);
        assert!(!route.pricing.known());
        let models = [ProviderModel {
            id: DEFAULT_CHATGPT_MODEL.into(),
            metadata: catalog::Metadata {
                context_window: Some(2048),
                ..Default::default()
            },
            ..Default::default()
        }];
        let loaded = Route::resolve(&env, &settings, &models, None);
        assert_eq!(loaded.context_window, Some(2048));
        assert!(!loaded.pricing.known());
    }

    #[test]
    fn provider_credentials_follow_origin() {
        let mut env = EnvConfig::load();
        env.api_base_url = "https://primary.example/v1".into();
        env.api_key = "primary".into();
        let mut settings = Settings {
            model: "chat".into(),
            ..Default::default()
        };
        assert_eq!(env.effective_api_key(&settings), "primary");
        settings.api_base_url = "https://unrelated.example/v1".into();
        assert_eq!(env.effective_api_key(&settings), "");
        settings.api_key = "custom".into();
        settings.api_origin = provider_origin(&settings.api_base_url);
        let route = Route::resolve(&env, &settings, &[], None);
        assert_eq!(route.api_key, "custom");
        settings.api_base_url = "https://unrelated.example:8443".into();
        assert!(
            Route::resolve(&env, &settings, &[], None)
                .api_key
                .is_empty()
        );
        assert!(provider_origin("https://a:b@example.org").is_none());
    }

    #[test]
    fn fresh_settings_default_to_chatgpt_responses_route() {
        let mut env = EnvConfig::load();
        env.api_key.clear();
        env.subq_api_key.clear();
        let settings = Settings::default();
        let route = Route::resolve(&env, &settings, &[], None);
        assert_eq!(route.protocol, ApiProtocol::OpenAiResponses);
        assert_eq!(route.base_url, CHATGPT_API_BASE_URL);
        assert_eq!(route.model, DEFAULT_CHATGPT_MODEL);
        assert!(route.api_key.is_empty());
    }

    #[test]
    fn subscription_login_prefers_astra_low_but_respects_availability_and_switches() {
        let env = EnvConfig::load();
        let mut settings = Settings {
            reasoning_effort: "high".into(),
            ..Default::default()
        };
        sign_in_chatgpt(&mut settings, ChatGptAuth::default());
        let models = catalog::discovered(
            CHATGPT_API_BASE_URL,
            ApiProtocol::OpenAiResponses,
            &serde_json::json!({"models":[{"slug":"other","is_default":true},{"slug":"gpt-6.3-astra"}]}),
        );
        let route = Route::resolve(&env, &settings, &models, None);
        assert_eq!(route.model, "gpt-6.3-astra");
        assert_eq!(
            catalog::effort(
                route.reasoning,
                &route.efforts,
                settings.reasoning_effort.clone()
            ),
            "low"
        );
        assert_eq!(default_model(&env, &settings, &models[..1]), "other");
        assert_eq!(
            Route::resolve(&env, &settings, &models, Some("other")).model,
            "other"
        );
    }

    #[test]
    fn signed_in_chatgpt_route_uses_oauth_token_even_if_env_key_exists() {
        let mut env = EnvConfig::load();
        env.api_key = "env-key".into();
        let mut settings = Settings::default();
        settings.chatgpt_auth.access_token = "oauth-at".into();
        settings.chatgpt_auth.scope = crate::providers::auth::chatgpt::REQUESTED_SCOPES.into();
        let route = Route::resolve(&env, &settings, &[], None);
        assert_eq!(route.protocol, ApiProtocol::OpenAiResponses);
        assert_eq!(route.api_key, "oauth-at");
        assert!(route.chatgpt_auth.is_some());
        assert_eq!(route.model, DEFAULT_CHATGPT_MODEL);
    }

    #[test]
    fn openai_api_key_uses_its_catalog_and_preserves_explicit_gpt5() {
        let mut env = EnvConfig::load();
        env.api_key = "sk-test".into();
        env.api_base_url = "https://api.openai.com/v1".into();
        env.default_model.clear();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            ..Default::default()
        };
        let route = Route::resolve(&env, &settings, &[], None);
        assert!(!route.model.is_empty());
        assert_eq!(
            route.model,
            catalog::default_id(&route.base_url, route.protocol)
        );
        assert!(route.context_window.is_some());
        settings.model = "gpt-5".into();
        assert_eq!(Route::resolve(&env, &settings, &[], None).model, "gpt-5");
        settings.provider_mode = Some(ProviderMode::ChatGpt);
        assert_eq!(Route::resolve(&env, &settings, &[], None).model, "gpt-5");
    }

    #[test]
    fn gemini_route_resolves_catalog_metadata_for_prefixed_model_id() {
        let mut env = EnvConfig::load();
        env.api_key = "gm-key".into();
        env.api_base_url = "https://generativelanguage.googleapis.com/v1beta".into();
        let settings = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            model: "models/gemini-2.0-flash".into(),
            ..Default::default()
        };
        let route = Route::resolve(&env, &settings, &[], None);
        assert_eq!(route.protocol, ApiProtocol::Gemini);
        assert_eq!(route.reasoning, Some(false));
        assert!(route.context_window.is_some());
        assert!(route.pricing.known());
    }
}

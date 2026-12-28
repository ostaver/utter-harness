//! Resolve credentials, endpoint, and wire protocol once per turn, including
//! tool continuations.
use crate::chatgpt_auth::{CHATGPT_API_BASE_URL, ChatGptAuth, DEFAULT_CHATGPT_MODEL};
use crate::model_filter::{is_openai_base_url, is_subq_savant_model};
use crate::models::{DEFAULT_MODEL, EnvConfig, ProviderMode, Settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApiProtocol {
    #[default]
    ChatCompletions,
    OpenAiResponses,
}

#[derive(Clone)]
pub struct Route {
    pub model: String,
    pub base_url: String,
    pub api_key: String,
    pub abliterated: bool,
    pub protocol: ApiProtocol,
    pub chatgpt_auth: Option<ChatGptAuth>,
}

impl Route {
    pub fn resolve(env: &EnvConfig, settings: &Settings, override_abl: Option<bool>) -> Self {
        let abliterated =
            override_abl.unwrap_or(settings.abliterated) && env.abliterated_enabled(settings);
        if abliterated {
            return Self {
                model: env.effective_abl_model(settings).into(),
                base_url: env.effective_abl_base_url(settings).into(),
                api_key: env.effective_abl_key(settings).into(),
                abliterated,
                protocol: ApiProtocol::ChatCompletions,
                chatgpt_auth: None,
            };
        }
        let mode = settings.effective_provider_mode(env);
        if mode == ProviderMode::Local {
            let model = if !settings.model.trim().is_empty() {
                settings.model.trim()
            } else {
                settings.local_model.trim()
            };
            return Self {
                model: model.into(),
                base_url: settings.local_runtime.base_url().into(),
                api_key: String::new(),
                abliterated: false,
                protocol: ApiProtocol::ChatCompletions,
                chatgpt_auth: None,
            };
        }
        if mode == ProviderMode::ChatGpt {
            let saved = settings.model.trim();
            let model = if saved.is_empty() {
                DEFAULT_CHATGPT_MODEL
            } else {
                saved
            };
            if env.subq_enabled()
                && (model == env.effective_subq_model() || is_subq_savant_model(model))
            {
                return Self {
                    model: model.into(),
                    base_url: env.effective_subq_base_url().into(),
                    api_key: env.effective_subq_key().into(),
                    abliterated: false,
                    protocol: ApiProtocol::ChatCompletions,
                    chatgpt_auth: None,
                };
            }
            return Self {
                model: model.into(),
                base_url: CHATGPT_API_BASE_URL.into(),
                api_key: settings.chatgpt_auth.access_token.trim().into(),
                abliterated: false,
                protocol: ApiProtocol::OpenAiResponses,
                chatgpt_auth: settings
                    .chatgpt_auth
                    .is_signed_in()
                    .then(|| settings.chatgpt_auth.clone()),
            };
        }

        let primary_base = env.effective_api_base_url(settings);
        let openai_api_key = is_openai_base_url(primary_base);
        let saved = settings.model.trim();
        let model = if !saved.is_empty() {
            saved
        } else if openai_api_key
            && (env.default_model.trim().is_empty() || env.default_model.trim() == DEFAULT_MODEL)
        {
            DEFAULT_CHATGPT_MODEL
        } else {
            env.default_model.trim()
        };
        let (base_url, api_key) = if env.subq_enabled()
            && (model == env.effective_subq_model() || is_subq_savant_model(model))
        {
            (env.effective_subq_base_url(), env.effective_subq_key())
        } else {
            (
                env.effective_api_base_url(settings),
                env.effective_api_key(settings),
            )
        };
        Self {
            model: model.into(),
            base_url: base_url.into(),
            api_key: api_key.into(),
            abliterated,
            protocol: ApiProtocol::ChatCompletions,
            chatgpt_auth: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::provider_origin;

    #[test]
    fn local_route_keeps_remote_keys_and_model_overrides_out() {
        let mut env = EnvConfig::load();
        env.api_key = "remote-key".into();
        env.abl_api_key = "override-key".into();
        env.abl_api_base_url = "https://override.example/v1".into();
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
            let route = Route::resolve(&env, &settings, Some(true));
            assert!(!route.abliterated);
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
        let route = Route::resolve(&env, &settings, None);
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
        assert_eq!(Route::resolve(&env, &settings, None).model, "qwen3.5:9b");

        settings.model = "override:4b".into();
        assert_eq!(Route::resolve(&env, &settings, None).model, "override:4b");
    }

    #[test]
    fn provider_credentials_follow_origin_and_turn() {
        let mut env = EnvConfig::load();
        env.api_base_url = "https://primary.example/v1".into();
        env.api_key = "primary".into();
        env.abl_api_key = "other".into();
        env.abl_api_base_url = "https://other.example/v1".into();
        let mut settings = Settings {
            model: "chat".into(),
            ..Default::default()
        };
        assert_eq!(env.effective_api_key(&settings), "primary");
        settings.api_base_url = "https://unrelated.example/v1".into();
        assert_eq!(env.effective_api_key(&settings), "");
        settings.api_key = "custom".into();
        settings.api_origin = provider_origin(&settings.api_base_url);
        assert_eq!(env.effective_api_key(&settings), "custom");
        settings.api_base_url = "https://unrelated.example:8443".into();
        assert_eq!(env.effective_api_key(&settings), "");
        let route = Route::resolve(&env, &settings, Some(true));
        env.abl_api_base_url = "https://changed.example/v1".into();
        assert!(route.abliterated);
        assert_eq!(route.protocol, ApiProtocol::ChatCompletions);
        assert_eq!(route.api_key, "other");
        assert_eq!(route.base_url, "https://other.example/v1");
        assert!(provider_origin("https://a:b@example.org").is_none());
    }

    #[test]
    fn fresh_settings_default_to_chatgpt_responses_route() {
        let mut env = EnvConfig::load();
        env.api_key.clear();
        env.abl_api_key.clear();
        env.subq_api_key.clear();
        let settings = Settings::default();
        let route = Route::resolve(&env, &settings, None);
        assert_eq!(route.protocol, ApiProtocol::OpenAiResponses);
        assert_eq!(route.base_url, CHATGPT_API_BASE_URL);
        assert_eq!(route.model, DEFAULT_CHATGPT_MODEL);
        assert!(route.api_key.is_empty());
    }

    #[test]
    fn signed_in_chatgpt_route_uses_oauth_token_even_if_env_key_exists() {
        let mut env = EnvConfig::load();
        env.api_key = "env-key".into();
        let mut settings = Settings::default();
        settings.chatgpt_auth.access_token = "oauth-at".into();
        settings.chatgpt_auth.scope = crate::chatgpt_auth::REQUESTED_SCOPES.into();
        let route = Route::resolve(&env, &settings, None);
        assert_eq!(route.protocol, ApiProtocol::OpenAiResponses);
        assert_eq!(route.api_key, "oauth-at");
        assert!(route.chatgpt_auth.is_some());
        assert_eq!(route.model, "luna-6");
    }

    #[test]
    fn openai_api_key_defaults_to_luna_6_and_preserves_explicit_gpt5() {
        let mut env = EnvConfig::load();
        env.api_key = "sk-test".into();
        env.api_base_url = "https://api.openai.com/v1".into();
        env.default_model = DEFAULT_MODEL.into();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            ..Default::default()
        };
        let route = Route::resolve(&env, &settings, None);
        assert_eq!(route.model, "luna-6");
        settings.model = "gpt-5".into();
        assert_eq!(Route::resolve(&env, &settings, None).model, "gpt-5");
        settings.provider_mode = Some(ProviderMode::ChatGpt);
        assert_eq!(Route::resolve(&env, &settings, None).model, "gpt-5");
    }
}

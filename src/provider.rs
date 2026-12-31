//! Resolve credentials, endpoint, and wire protocol once per turn, including
//! tool continuations.
use crate::catalog::{self, Pricing};
use crate::model_filter::is_subq_savant_model;
use crate::models::{ApiProfile, EnvConfig, ProviderMode, ProviderModel, Settings};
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
    pub effort: String,
}

/// A model ID alone cannot identify its account, protocol or catalog.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Connection {
    ChatGpt,
    Local,
    Api(String),
}

/// A chat references global credentials by identity, never by copying keys or URLs.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPick {
    pub connection: Connection,
    pub model: String,
    pub effort: String,
    pub local_runtime: crate::local::Runtime,
}

impl ModelPick {
    pub fn global(settings: &Settings, env: &EnvConfig, models: &[ProviderModel]) -> Self {
        Self {
            connection: Connection::current(settings, env),
            model: Selection::new(env, settings, models, None).model.to_owned(),
            effort: settings.reasoning_effort.clone(),
            local_runtime: settings.local_runtime,
        }
    }
}

impl Connection {
    pub fn current(settings: &Settings, env: &EnvConfig) -> Self {
        match settings.effective_provider_mode(env) {
            ProviderMode::ChatGpt => Self::ChatGpt,
            ProviderMode::Local => Self::Local,
            ProviderMode::ApiKey => Self::Api(settings.api_profile_id.clone()),
        }
    }

    pub fn is_current(&self, settings: &Settings, env: &EnvConfig) -> bool {
        match (self, settings.effective_provider_mode(env)) {
            (Self::ChatGpt, ProviderMode::ChatGpt) | (Self::Local, ProviderMode::Local) => true,
            (Self::Api(id), ProviderMode::ApiKey) => id == &settings.api_profile_id,
            _ => false,
        }
    }

    pub fn saved_model<'a>(&self, settings: &'a Settings, env: &EnvConfig) -> &'a str {
        if self.is_current(settings, env) {
            return &settings.model;
        }
        match self {
            Self::ChatGpt => &settings.chatgpt_model,
            Self::Local => &settings.local_model,
            Self::Api(id) if id == &settings.api_profile_id => &settings.api_model,
            Self::Api(id) => settings
                .api_profiles
                .iter()
                .find(|p| &p.id == id)
                .map_or("", |p| &p.model),
        }
    }

    /// Resolve a preset by full endpoint, not origin: one host may serve several gateways.
    pub fn preset(settings: &mut Settings, env: &EnvConfig, base: &str) -> Self {
        let endpoint = base.trim().trim_end_matches('/');
        if !endpoint.is_empty() {
            if env.effective_api_base_url(settings).trim_end_matches('/') == endpoint {
                return Self::Api(settings.api_profile_id.clone());
            }
            if let Some(profile) = settings.api_profiles.iter().find(|p| {
                let url = if p.base_url.trim().is_empty() {
                    &env.api_base_url
                } else {
                    &p.base_url
                };
                url.trim().trim_end_matches('/') == endpoint
            }) {
                return Self::Api(profile.id.clone());
            }
        }
        let profile = ApiProfile {
            base_url: base.to_owned(),
            ..Default::default()
        };
        let connection = Self::Api(profile.id.clone());
        settings.api_profiles.push(profile);
        connection
    }

    /// Keep the existing active fields as the single source for all request paths.
    /// Swap the secret, origin and identity together; never rebind a key on selection.
    pub fn activate(&self, settings: &mut Settings, env: &EnvConfig) -> bool {
        use std::mem::{swap, take};
        let previous = settings.effective_provider_mode(env);
        let next = match self {
            Self::ChatGpt => ProviderMode::ChatGpt,
            Self::Local => ProviderMode::Local,
            Self::Api(id) => {
                if id != &settings.api_profile_id {
                    let Some(index) = settings.api_profiles.iter().position(|p| &p.id == id) else {
                        return false;
                    };
                    let profile = &mut settings.api_profiles[index];
                    swap(&mut settings.api_profile_id, &mut profile.id);
                    swap(&mut settings.api_base_url, &mut profile.base_url);
                    swap(&mut settings.api_key, &mut profile.api_key);
                    swap(&mut settings.api_origin, &mut profile.api_origin);
                    let model = if previous == ProviderMode::ApiKey {
                        &mut settings.model
                    } else {
                        &mut settings.api_model
                    };
                    swap(model, &mut profile.model);
                    // Don't turn the initial empty editor into an extra provider.
                    if !settings.secrets_unavailable
                        && profile.base_url.trim().is_empty()
                        && profile.api_key.trim().is_empty()
                        && profile.model.is_empty()
                        && env.api_key.trim().is_empty()
                        && !crate::models::is_loopback_provider(&env.api_base_url)
                    {
                        settings.api_profiles.remove(index);
                    }
                }
                ProviderMode::ApiKey
            }
        };
        if previous != next {
            match previous {
                ProviderMode::ApiKey => settings.api_model = take(&mut settings.model),
                ProviderMode::ChatGpt => settings.chatgpt_model = take(&mut settings.model),
                ProviderMode::Local => {}
            }
            settings.model = match next {
                ProviderMode::ApiKey => take(&mut settings.api_model),
                ProviderMode::ChatGpt => take(&mut settings.chatgpt_model),
                ProviderMode::Local => settings.local_model.clone(),
            };
        }
        if next == ProviderMode::Local {
            settings.local_enabled = true;
        }
        settings.provider_mode = Some(next);
        true
    }
}

pub(crate) fn is_subq(env: &EnvConfig, model: &str) -> bool {
    env.subq_enabled()
        && !model.is_empty()
        && (model == env.effective_subq_model()
            || (model.starts_with(['s', 'S']) && is_subq_savant_model(model)))
}

pub fn sign_in_chatgpt(settings: &mut Settings, auth: ChatGptAuth) {
    settings.chatgpt_auth = auth;
    settings.provider_mode = Some(ProviderMode::ChatGpt);
    if settings.model.trim().is_empty() {
        crate::providers::auth::chatgpt::DEFAULT_CHATGPT_REASONING_EFFORT
            .clone_into(&mut settings.reasoning_effort);
    }
}

pub fn default_model<'a>(
    env: &'a EnvConfig,
    settings: &Settings,
    models: &'a [ProviderModel],
) -> &'a str {
    default_for(
        env,
        settings.effective_provider_mode(env),
        env.effective_api_base_url(settings),
        models,
    )
}

pub(crate) fn default_for<'a>(
    env: &'a EnvConfig,
    mode: ProviderMode,
    base: &str,
    models: &'a [ProviderModel],
) -> &'a str {
    if mode == ProviderMode::Local {
        return models.first().map_or("", |m| &m.id);
    }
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
    let fallback = match mode {
        ProviderMode::ChatGpt => DEFAULT_CHATGPT_MODEL,
        ProviderMode::ApiKey => {
            catalog::default_id(base, crate::providers::registry::protocol_for_base(base))
        }
        ProviderMode::Local => unreachable!(),
    };
    if (mode == ProviderMode::ChatGpt
        || fallback == crate::providers::registry::OPENAI.default_model)
        && models.iter().any(|m| m.id == fallback)
    {
        return fallback;
    }
    if let Some(model) = first {
        return &model.id;
    }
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
    pub local_runtime: crate::local::Runtime,
    pub effort: &'a str,
    profile: Option<&'a ApiProfile>,
}

impl<'a> Selection<'a> {
    pub fn new(
        env: &'a EnvConfig,
        settings: &'a Settings,
        models: &'a [ProviderModel],
        pick: Option<&'a ModelPick>,
    ) -> Self {
        let local_runtime = pick.map_or(settings.local_runtime, |p| p.local_runtime);
        let mut profile = None;
        let mode = match pick.map(|p| &p.connection) {
            None => settings.effective_provider_mode(env),
            Some(Connection::ChatGpt) => ProviderMode::ChatGpt,
            Some(Connection::Local) => ProviderMode::Local,
            Some(Connection::Api(id)) => {
                if id != &settings.api_profile_id {
                    profile = settings.api_profiles.iter().find(|p| &p.id == id);
                    if profile.is_none() {
                        // Never reroute a chat to a different account after removal.
                        return Self {
                            model: "",
                            base_url: "",
                            protocol: ApiProtocol::ChatCompletions,
                            mode: ProviderMode::ApiKey,
                            subq: false,
                            local_runtime,
                            effort: "",
                            profile: None,
                        };
                    }
                }
                ProviderMode::ApiKey
            }
        };
        let base = match mode {
            ProviderMode::Local => local_runtime.base_url(),
            ProviderMode::ChatGpt => CHATGPT_API_BASE_URL,
            ProviderMode::ApiKey => match profile {
                Some(p) if p.base_url.trim().is_empty() => env.api_base_url.trim(),
                Some(p) => p.base_url.trim(),
                None => env.effective_api_base_url(settings),
            },
        };
        let specified = pick.map_or(settings.model.as_str(), |p| &p.model).trim();
        let model = if !specified.is_empty() {
            specified
        } else if pick.is_none()
            && mode == ProviderMode::Local
            && !settings.local_model.trim().is_empty()
        {
            settings.local_model.trim()
        } else {
            default_for(env, mode, base, models)
        };
        let subq = mode != ProviderMode::Local && is_subq(env, model);
        let (base_url, protocol) = match mode {
            _ if subq => (env.effective_subq_base_url(), ApiProtocol::ChatCompletions),
            ProviderMode::Local => (base, ApiProtocol::ChatCompletions),
            ProviderMode::ChatGpt => (base, ApiProtocol::OpenAiResponses),
            ProviderMode::ApiKey => (base, crate::providers::registry::protocol_for_base(base)),
        };
        let requested = pick
            .map_or(settings.reasoning_effort.as_str(), |p| &p.effort)
            .trim();
        let effort = if requested.is_empty() {
            crate::providers::registry::for_route(base_url, protocol)
                .and_then(|p| p.reasoning_effort)
                .unwrap_or(&env.default_reasoning_effort)
        } else {
            requested
        };
        Self {
            model,
            base_url,
            protocol,
            mode,
            subq,
            local_runtime,
            effort,
            profile,
        }
    }

    pub fn api_key(&self, env: &'a EnvConfig, settings: &'a Settings) -> &'a str {
        if self.base_url.is_empty() || self.mode != ProviderMode::ApiKey {
            return "";
        }
        match self.profile {
            Some(profile) => env.effective_profile_key(profile),
            None => env.effective_api_key(settings),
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
        pick: Option<&ModelPick>,
    ) -> Self {
        let selection = Selection::new(env, settings, models, pick);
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
            ProviderMode::ApiKey => (selection.api_key(env, settings), None),
        };
        Self {
            model: selection.model.into(),
            effort: selection.effort.into(),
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
    fn chat_pick_survives_default_switch_and_never_falls_back_to_another_account() {
        let mut env = EnvConfig::load();
        env.subq_api_key.clear();
        let xai = "https://api.x.ai/v1";
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ChatGpt),
            model: "gpt-6.3-astra".into(),
            reasoning_effort: "low".into(),
            api_base_url: xai.into(),
            api_origin: provider_origin(xai),
            api_key: "xai-marker".into(),
            ..Default::default()
        };
        settings.chatgpt_auth.access_token = "plan-marker".into();
        let astra = ModelPick::global(&settings, &env, &[]);
        let grok = ModelPick {
            connection: Connection::Api(settings.api_profile_id.clone()),
            model: "grok-4.7".into(),
            effort: "high".into(),
            ..astra.clone()
        };
        let grok_turn = Route::resolve(&env, &settings, &[], Some(&grok));
        let new_chat = Route::resolve(&env, &settings, &[], None);
        assert_eq!(new_chat.model, "gpt-6.3-astra");
        assert_eq!(new_chat.effort, "low");
        assert_eq!(new_chat.api_key, "plan-marker");
        assert_eq!(new_chat.protocol, ApiProtocol::OpenAiResponses);
        assert_eq!(grok_turn.model, "grok-4.7");
        assert_eq!(grok_turn.effort, "high");
        assert_eq!(grok_turn.api_key, "xai-marker");
        assert_eq!(grok_turn.base_url, xai);
        assert!(grok_turn.chatgpt_auth.is_none());

        let gateway = Connection::preset(&mut settings, &env, "https://gateway.example/v1");
        gateway.activate(&mut settings, &env);
        settings.model = "grok-4.7".into();
        settings.api_origin = provider_origin(&settings.api_base_url);
        settings.api_key = "unrelated".into();
        settings.reasoning_effort = "medium".into();
        let restored = Route::resolve(&env, &settings, &[], Some(&grok));
        assert_eq!(restored.api_key, "xai-marker");
        assert_eq!(restored.effort, "high");
        let plan = Route::resolve(&env, &settings, &[], Some(&astra));
        assert_eq!(plan.base_url, CHATGPT_API_BASE_URL);
        assert_eq!(plan.effort, "low");
        settings.api_profiles.clear();
        let missing = Route::resolve(&env, &settings, &[], Some(&grok));
        assert!(
            missing.base_url.is_empty() && missing.model.is_empty() && missing.api_key.is_empty()
        );
        assert_eq!(grok_turn.api_key, "xai-marker");
    }

    #[test]
    fn provider_profiles_keep_same_model_routes_and_keys_independent() {
        let mut env = EnvConfig::load();
        env.api_key.clear();
        env.api_base_url = "https://env.example/v1".into();
        let mut settings = Settings {
            provider_mode: Some(ProviderMode::ApiKey),
            api_base_url: "https://a.example/v1".into(),
            api_key: "first-key".into(),
            api_origin: provider_origin("https://a.example"),
            model: "same".into(),
            ..Default::default()
        };
        let first = Connection::current(&settings, &env);
        let pinned = Route::resolve(&env, &settings, &[], None);
        let second = Connection::preset(&mut settings, &env, "https://b.example/v1");
        assert!(second.activate(&mut settings, &env));
        assert!(settings.model.is_empty());
        assert!(env.effective_api_key(&settings).is_empty());
        settings.api_key = "second-key".into();
        settings.api_origin = provider_origin(&settings.api_base_url);
        settings.model = "same".into();
        let other = Route::resolve(&env, &settings, &[], None);
        assert_eq!(other.api_key, "second-key");
        assert_eq!(other.base_url, "https://b.example/v1");
        assert_eq!(pinned.api_key, "first-key");
        assert_eq!(pinned.base_url, "https://a.example/v1");
        settings.model = "second-choice".into();
        Connection::ChatGpt.activate(&mut settings, &env);
        settings.model = "plan-choice".into();
        assert_eq!(
            Connection::preset(&mut settings, &env, "https://a.example/v1/"),
            first
        );
        first.activate(&mut settings, &env);
        assert_eq!(settings.model, "same");
        assert_eq!(env.effective_api_key(&settings), "first-key");
        settings.api_base_url = "https://changed.example/v1".into();
        Connection::Local.activate(&mut settings, &env);
        second.activate(&mut settings, &env);
        assert_eq!(settings.model, "second-choice");
        assert_eq!(env.effective_api_key(&settings), "second-key");
        Connection::ChatGpt.activate(&mut settings, &env);
        assert_eq!(settings.model, "plan-choice");
        first.activate(&mut settings, &env);
        assert!(env.effective_api_key(&settings).is_empty());
        settings.api_profiles.clear();
        assert!(!second.activate(&mut settings, &env));
        assert_eq!(Connection::current(&settings, &env), first);
    }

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
        let mut pick = ModelPick::global(&settings, &env, &models);
        pick.model = " discovered ".into();
        let route = Route::resolve(&env, &settings, &models, Some(&pick));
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
        let mut pick = ModelPick::global(&settings, &env, &models);
        pick.model.clone_from(&env.subq_model);
        let selected = Route::resolve(&env, &settings, &[], Some(&pick));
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
    fn subscription_login_prefers_sol_medium_but_respects_availability_and_switches() {
        let env = EnvConfig::load();
        let mut settings = Settings {
            reasoning_effort: "high".into(),
            ..Default::default()
        };
        sign_in_chatgpt(&mut settings, ChatGptAuth::default());
        let models = catalog::discovered(
            CHATGPT_API_BASE_URL,
            ApiProtocol::OpenAiResponses,
            &serde_json::json!({"models":[{"slug":"other","is_default":true},{"slug":"gpt-6.2-sol"}]}),
        );
        let route = Route::resolve(&env, &settings, &models, None);
        assert_eq!(route.model, "gpt-6.2-sol");
        assert_eq!(
            catalog::effort(
                route.reasoning,
                &route.efforts,
                settings.reasoning_effort.clone()
            ),
            "medium"
        );
        assert_eq!(default_model(&env, &settings, &models[..1]), "other");
        settings.model = "gpt-6.3-astra".into();
        settings.reasoning_effort = "low".into();
        sign_in_chatgpt(&mut settings, ChatGptAuth::default());
        let explicit = Route::resolve(&env, &settings, &models, None);
        assert_eq!(explicit.model, "gpt-6.3-astra");
        assert_eq!(explicit.effort, "low");
        let mut pick = ModelPick::global(&settings, &env, &models);
        pick.model = "other".into();
        assert_eq!(
            Route::resolve(&env, &settings, &models, Some(&pick)).model,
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
        let models = catalog::discovered(
            &route.base_url,
            route.protocol,
            &serde_json::json!({"data":[{"id":"gpt-6.2-sol"},{"id":"gpt-6.3-astra"}]}),
        );
        let default = Route::resolve(&env, &settings, &models, None);
        assert_eq!(default.model, "gpt-6.3-astra");
        assert_eq!(default.effort, "low");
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

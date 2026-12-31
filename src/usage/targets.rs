//! Borrow credentials for display and scheduling; only a scheduled probe owns a copy.
use super::{ProviderQuotaSnapshot, QuotaCache, QuotaError, Scope, supports_probe};
use crate::models::{EnvConfig, ProviderMode, Settings, is_loopback_provider, provider_origin};
use crate::providers::auth::chatgpt::{CHATGPT_API_BASE_URL, ChatGptAuth};

#[derive(Clone, Copy)]
pub(crate) struct Target<'a> {
    pub mode: ProviderMode,
    pub base: &'a str,
    pub key: &'a str,
    pub auth: Option<&'a ChatGptAuth>,
}

pub(crate) struct Request {
    pub scope: Scope,
    pub mode: ProviderMode,
    pub base: String,
    pub key: String,
    pub auth: Option<ChatGptAuth>,
}

pub(crate) struct Report<'a> {
    pub quota: Option<&'a ProviderQuotaSnapshot>,
    pub error: Option<QuotaError>,
    pub checking: bool,
    pub chatgpt: bool,
    pub refresh: Option<Scope>,
}

impl<'a> Target<'a> {
    fn api(base: &'a str, key: &'a str) -> Self {
        Self {
            mode: ProviderMode::ApiKey,
            base,
            key,
            auth: None,
        }
    }

    pub fn scope(self) -> Option<Scope> {
        Scope::for_selection(self.mode, self.base, self.key, self.auth)
    }

    pub fn can_probe(self) -> bool {
        supports_probe(self.mode, self.base)
            && match self.mode {
                ProviderMode::Local => false,
                ProviderMode::ChatGpt => self.auth.is_some_and(valid_auth),
                ProviderMode::ApiKey => valid_token(self.key),
            }
    }

    pub fn request(self, cache: &QuotaCache, force: bool, now_ms: i64) -> Option<Request> {
        if !self.can_probe() {
            return None;
        }
        let scope = self.scope()?;
        if cache.checking(&scope)
            || (!force && !cache.should_auto_refresh(&scope, now_ms))
            || (force && cache.is_rate_limited(&scope, now_ms))
        {
            return None;
        }
        Some(Request {
            scope,
            mode: self.mode,
            base: self.base.to_owned(),
            key: self.key.to_owned(),
            auth: self.auth.cloned(),
        })
    }

    pub fn report(self, cache: &QuotaCache) -> Report<'_> {
        let scope = self.scope();
        let quota = scope.as_ref().and_then(|s| cache.snapshot(s));
        let checking = scope.as_ref().is_some_and(|s| cache.checking(s));
        let chatgpt = self.mode == ProviderMode::ChatGpt;
        let can_probe = self.can_probe();
        let error = match self.mode {
            ProviderMode::Local => Some(QuotaError::Local),
            ProviderMode::ChatGpt if !can_probe => Some(QuotaError::Auth),
            ProviderMode::ApiKey if self.key.is_empty() && !is_loopback_provider(self.base) => {
                Some(QuotaError::MissingKey)
            }
            ProviderMode::ApiKey if !self.key.is_empty() && !valid_token(self.key) => {
                Some(QuotaError::Auth)
            }
            _ => scope
                .as_ref()
                .and_then(|s| cache.last_error(s))
                .or_else(|| (!can_probe && quota.is_none()).then_some(QuotaError::HeadersOnly)),
        };
        Report {
            quota,
            error,
            checking,
            chatgpt,
            refresh: scope.filter(|_| can_probe && !checking),
        }
    }
}

pub(super) fn valid_auth(auth: &ChatGptAuth) -> bool {
    auth.is_signed_in()
        && (auth.refresh_token.is_empty() || valid_token(&auth.refresh_token))
        && (auth.access_token.is_empty() || valid_token(&auth.access_token))
        && (auth.can_refresh()
            || auth
                .expires_at
                .is_none_or(|exp| exp > chrono::Utc::now().timestamp()))
}

pub(super) fn valid_token(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic())
}

/// The API editor slot remains connected even when ChatGPT or Local is the default.
/// An empty saved base inherits the environment endpoint, just like bound_key.
pub(crate) fn connected<'a>(
    settings: &'a Settings,
    env: &'a EnvConfig,
) -> impl Iterator<Item = (Option<&'a str>, Target<'a>)> {
    let chatgpt = settings.chatgpt_auth.is_signed_in().then_some((
        None,
        Target {
            mode: ProviderMode::ChatGpt,
            base: CHATGPT_API_BASE_URL,
            key: "",
            auth: Some(&settings.chatgpt_auth),
        },
    ));
    let editor = (
        Some(settings.api_profile_id.as_str()),
        Target::api(
            env.effective_api_base_url(settings),
            env.effective_api_key(settings),
        ),
    );
    let saved = settings.api_profiles.iter().map(|profile| {
        let base = if profile.base_url.trim().is_empty() {
            env.api_base_url.trim()
        } else {
            profile.base_url.trim()
        };
        (
            Some(profile.id.as_str()),
            Target::api(base, env.effective_profile_key(profile)),
        )
    });
    let api = std::iter::once(editor)
        .chain(saved)
        .filter(|(_, target)| !target.key.is_empty() || is_loopback_provider(target.base));
    let local_configured = settings.local_enabled
        || !settings.local_model.trim().is_empty()
        || settings.provider_mode == Some(ProviderMode::Local);
    let local = local_configured.then_some((
        None,
        Target {
            mode: ProviderMode::Local,
            base: settings.local_runtime.base_url(),
            key: "",
            auth: None,
        },
    ));
    let subq = (env.subq_enabled() && provider_origin(env.effective_subq_base_url()).is_some())
        .then_some((
            None,
            Target::api(env.effective_subq_base_url(), env.effective_subq_key()),
        ));
    chatgpt.into_iter().chain(api).chain(local).chain(subq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ApiProfile;

    #[test]
    fn keyless_gateway_headers_are_separate_from_local_runtime_and_other_accounts() {
        use crate::usage::QuotaSource;

        let mut cache = QuotaCache::default();
        let gateway = Target::api("http://localhost:8080/v1", "");
        assert!(!gateway.can_probe());
        assert_eq!(gateway.report(&cache).error, Some(QuotaError::HeadersOnly));
        cache.record_headers(
            gateway.scope().unwrap(),
            ProviderQuotaSnapshot {
                provider_label: "gateway".into(),
                plan_type: None,
                windows: Vec::new(),
                checked_at_unix_ms: 1,
                latency_ms: None,
                source: QuotaSource::ResponseHeaders,
            },
        );
        assert!(gateway.report(&cache).quota.is_some());
        let other = Target::api(gateway.base, "other");
        assert!(other.report(&cache).quota.is_none());
        let local = Target {
            mode: ProviderMode::Local,
            ..gateway
        };
        assert_eq!(local.report(&cache).error, Some(QuotaError::Local));
        assert!(local.report(&cache).quota.is_none());
    }

    #[test]
    fn legacy_local_configuration_survives_switching_the_default() {
        let mut env = EnvConfig::load();
        env.api_key.clear();
        env.api_base_url = "https://example.test/v1".into();
        env.subq_api_key.clear();
        let has_local = |settings: &Settings| {
            connected(settings, &env).any(|(_, target)| target.mode == ProviderMode::Local)
        };
        let mut settings = Settings::default();
        assert!(!has_local(&settings));
        settings.provider_mode = Some(ProviderMode::Local);
        assert!(has_local(&settings));
        settings.local_model = "local-model".into();
        settings.provider_mode = Some(ProviderMode::ChatGpt);
        assert!(has_local(&settings));
    }

    #[test]
    fn connected_profiles_use_bound_keys_and_only_official_probes() {
        let mut env = EnvConfig::load();
        env.api_base_url = "https://openrouter.ai/api/v1".into();
        env.api_key = "environment".into();
        env.subq_api_base_url = "https://subq.example/v1".into();
        env.subq_api_key = "subq".into();
        let profile = |base: &str, key: &str| ApiProfile {
            base_url: base.into(),
            api_key: key.into(),
            api_origin: provider_origin(base),
            ..Default::default()
        };
        let mut moved = profile("https://other.example/v1", "withheld");
        moved.base_url = env.api_base_url.clone();
        let mut settings = Settings {
            local_enabled: true,
            api_profiles: vec![
                profile(&env.api_base_url, "second"),
                profile("https://api.githubcopilot.com", "copilot"),
                profile("https://opencode.ai/inference/go/v1", "go"),
                profile("https://proxy.example/v1", "custom"),
                moved,
            ],
            ..Default::default()
        };
        settings.chatgpt_auth.access_token = "chatgpt".into();
        let targets: Vec<_> = connected(&settings, &env).map(|(_, t)| t).collect();
        assert_eq!(targets[0].mode, ProviderMode::ChatGpt);
        assert_ne!(targets[1].scope(), targets[2].scope());
        assert_eq!(targets[6].mode, ProviderMode::Local);
        assert_eq!(
            targets.iter().map(|t| t.key).collect::<Vec<_>>(),
            [
                "",
                "environment",
                "second",
                "copilot",
                "go",
                "custom",
                "",
                "subq"
            ]
        );
        assert_eq!(
            targets
                .iter()
                .filter(|t| t.can_probe())
                .map(|t| t.key)
                .collect::<Vec<_>>(),
            ["", "environment", "second"]
        );
        assert!(!Target::api(&env.api_base_url, "malformed\nkey").can_probe());
        assert!(!Target::api(&env.api_base_url, "").can_probe());
    }
}

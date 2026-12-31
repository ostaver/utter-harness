//! Account-scoped quota cache with TTL, exponential backoff and atomic persistence.
//! Scopes are opaque SHA-256 fingerprints so no credentials or emails are stored on disk.

use super::{ProviderQuotaSnapshot, QuotaError, QuotaSource, extract_chatgpt_account_id};
use crate::models::{ProviderMode, is_loopback_provider};
use crate::provider::Route;
use crate::providers::auth::chatgpt::ChatGptAuth;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const CACHE_FILE: &str = "quota-cache.json";
const MAX_CACHE_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 32;
pub(crate) const FRESH_TTL_MS: i64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Scope(String);

fn hash_prefix(tag: &str, material: &str) -> Scope {
    let digest = Sha256::digest(material.as_bytes());
    let hex = crate::updater::hex_lower(&digest);
    Scope(format!("{tag}:{}", &hex[..32]))
}

impl Scope {
    pub(crate) fn for_selection(
        mode: ProviderMode,
        base_url: &str,
        api_key: &str,
        chatgpt_auth: Option<&ChatGptAuth>,
    ) -> Option<Self> {
        match mode {
            ProviderMode::Local => None,
            ProviderMode::ChatGpt => {
                let auth = chatgpt_auth?;
                if !auth.is_signed_in() {
                    return None;
                }
                if let Some(account_id) = extract_chatgpt_account_id(&auth.access_token) {
                    return Some(hash_prefix("chatgpt", &format!("acct:{account_id}")));
                }
                if let Some(email) = auth
                    .email
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(hash_prefix(
                        "chatgpt",
                        &format!("email:{}", email.to_ascii_lowercase()),
                    ));
                }
                if !auth.refresh_token.trim().is_empty() {
                    return Some(hash_prefix(
                        "chatgpt",
                        &format!(
                            "rt:{}\0{}",
                            auth.client_id.trim(),
                            auth.refresh_token.trim()
                        ),
                    ));
                }
                Some(hash_prefix(
                    "chatgpt",
                    &format!("at:{}", auth.access_token.trim()),
                ))
            }
            ProviderMode::ApiKey => {
                let key = api_key.trim();
                if key.is_empty() && !is_loopback_provider(base_url) {
                    return None;
                }
                // Hosts are case-insensitive; paths on a shared gateway need not be.
                let url = reqwest::Url::parse(base_url.trim()).ok()?;
                let base = url.as_str().trim_end_matches('/');
                Some(hash_prefix("api", &format!("{base}\0{key}")))
            }
        }
    }

    pub(crate) fn for_route(route: &Route) -> Option<Self> {
        if let Some(auth) = route.chatgpt_auth.as_ref() {
            Self::for_selection(ProviderMode::ChatGpt, &route.base_url, "", Some(auth))
        } else {
            Self::for_selection(ProviderMode::ApiKey, &route.base_url, &route.api_key, None)
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Entry {
    snapshot: Option<ProviderQuotaSnapshot>,
    last_error: Option<QuotaError>,
    consecutive_failures: u32,
    backoff_until_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedEntry {
    scope: Scope,
    snapshot: ProviderQuotaSnapshot,
}

#[derive(Debug, Default)]
pub(crate) struct QuotaCache {
    entries: HashMap<Scope, Entry>,
    pending: HashMap<Scope, u64>,
    generation: u64,
}

impl QuotaCache {
    pub(crate) fn load(dir: &Path) -> Self {
        let path = dir.join(CACHE_FILE);
        let Ok(file) = File::open(&path) else {
            return Self::default();
        };
        let mut bytes = Vec::new();
        if file
            .take((MAX_CACHE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() > MAX_CACHE_BYTES
        {
            return Self::default();
        }
        let Ok(mut persisted) = serde_json::from_slice::<Vec<PersistedEntry>>(&bytes) else {
            return Self::default();
        };
        persisted.sort_by_key(|e| std::cmp::Reverse(e.snapshot.checked_at_unix_ms));
        let mut entries = HashMap::new();
        for item in persisted.into_iter().take(MAX_ENTRIES) {
            entries.insert(
                item.scope,
                Entry {
                    snapshot: Some(item.snapshot),
                    ..Default::default()
                },
            );
        }
        Self {
            entries,
            ..Default::default()
        }
    }

    pub(crate) fn checking(&self, scope: &Scope) -> bool {
        self.pending.contains_key(scope)
    }

    pub(crate) fn checking_any(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn begin(&mut self, scope: &Scope) -> Option<u64> {
        if self.checking(scope) {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending.insert(scope.clone(), self.generation);
        Some(self.generation)
    }

    pub(crate) fn retain_checks(&mut self, connected: &[Scope]) {
        self.pending.retain(|scope, _| connected.contains(scope));
    }

    pub(crate) fn finish(&mut self, scope: &Scope, generation: u64) -> bool {
        if self.pending.get(scope) != Some(&generation) {
            return false;
        }
        self.pending.remove(scope);
        true
    }

    pub(crate) fn save_snapshot_map(&self) -> Vec<(Scope, ProviderQuotaSnapshot)> {
        let mut rows: Vec<(Scope, ProviderQuotaSnapshot)> = self
            .entries
            .iter()
            .filter_map(|(scope, entry)| {
                entry
                    .snapshot
                    .as_ref()
                    .map(|snap| (scope.clone(), snap.clone()))
            })
            .collect();
        rows.sort_by_key(|(_, snap)| std::cmp::Reverse(snap.checked_at_unix_ms));
        rows.truncate(MAX_ENTRIES);
        rows
    }

    pub(crate) fn write_to_dir(
        dir: &Path,
        mut entries: Vec<(Scope, ProviderQuotaSnapshot)>,
    ) -> anyhow::Result<()> {
        entries.sort_by_key(|(_, snap)| std::cmp::Reverse(snap.checked_at_unix_ms));
        entries.truncate(MAX_ENTRIES);
        let persisted: Vec<PersistedEntry> = entries
            .into_iter()
            .map(|(scope, snapshot)| PersistedEntry { scope, snapshot })
            .collect();
        let bytes = serde_json::to_vec(&persisted)?;
        if bytes.len() > MAX_CACHE_BYTES {
            anyhow::bail!("quota cache exceeded size cap");
        }
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{CACHE_FILE}.{}.tmp", uuid::Uuid::new_v4()));
        let dest = dir.join(CACHE_FILE);
        fs::write(&tmp, bytes)?;
        if let Err(err) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self, scope: &Scope) -> Option<&ProviderQuotaSnapshot> {
        self.entries.get(scope)?.snapshot.as_ref()
    }

    pub(crate) fn last_error(&self, scope: &Scope) -> Option<QuotaError> {
        self.entries.get(scope)?.last_error
    }

    pub(crate) fn should_auto_refresh(&self, scope: &Scope, now_ms: i64) -> bool {
        let Some(entry) = self.entries.get(scope) else {
            return true;
        };
        if now_ms < entry.backoff_until_ms {
            return false;
        }
        match entry.snapshot.as_ref() {
            Some(snap) => {
                snap.source == QuotaSource::ResponseHeaders
                    || now_ms.saturating_sub(snap.checked_at_unix_ms) >= FRESH_TTL_MS
            }
            None => true,
        }
    }

    pub(crate) fn is_rate_limited(&self, scope: &Scope, now_ms: i64) -> bool {
        self.entries.get(scope).is_some_and(|entry| {
            entry.last_error == Some(QuotaError::RateLimited) && now_ms < entry.backoff_until_ms
        })
    }

    pub(crate) fn record_probe_success(&mut self, scope: Scope, snapshot: ProviderQuotaSnapshot) {
        self.entries.insert(
            scope,
            Entry {
                snapshot: Some(snapshot),
                last_error: None,
                consecutive_failures: 0,
                backoff_until_ms: 0,
            },
        );
        self.evict_excess();
    }

    pub(crate) fn record_headers(&mut self, scope: Scope, snapshot: ProviderQuotaSnapshot) {
        let is_live_headers = matches!(
            snapshot.source,
            QuotaSource::CodexHeaders | QuotaSource::ResponseHeaders
        );
        let entry = self.entries.entry(scope).or_default();
        // Generic request limits are a fallback, not a replacement for account data.
        if snapshot.source != QuotaSource::ResponseHeaders
            || !entry
                .snapshot
                .as_ref()
                .is_some_and(|s| matches!(s.source, QuotaSource::Account | QuotaSource::Balance))
        {
            entry.snapshot = Some(snapshot);
        }
        if is_live_headers
            && matches!(
                entry.last_error,
                Some(
                    QuotaError::HeadersOnly
                        | QuotaError::Unavailable
                        | QuotaError::Forbidden
                        | QuotaError::Auth
                )
            )
        {
            entry.last_error = None;
        }
        self.evict_excess();
    }

    pub(crate) fn record_error(
        &mut self,
        scope: Scope,
        error: QuotaError,
        retry_after_secs: Option<u64>,
        now_ms: i64,
    ) {
        let entry = self.entries.entry(scope).or_default();
        entry.last_error = Some(error);
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        let exp = entry.consecutive_failures.saturating_sub(1).min(5);
        let backoff_secs = match error {
            QuotaError::RateLimited => retry_after_secs
                .unwrap_or_else(|| 30u64.saturating_mul(1u64 << exp))
                .clamp(15, 600),
            QuotaError::Network | QuotaError::Unavailable => {
                15u64.saturating_mul(1u64 << exp).min(300)
            }
            QuotaError::Auth | QuotaError::Forbidden => 300,
            QuotaError::MissingKey | QuotaError::HeadersOnly | QuotaError::Local => 0,
        };
        entry.backoff_until_ms = now_ms.saturating_add((backoff_secs as i64).saturating_mul(1_000));
        self.evict_excess();
    }

    pub(crate) fn remove(&mut self, scope: &Scope) {
        self.entries.remove(scope);
    }

    fn evict_excess(&mut self) {
        if self.entries.len() <= MAX_ENTRIES {
            return;
        }
        let mut keys: Vec<(Scope, i64)> = self
            .entries
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.snapshot.as_ref().map_or(0, |s| s.checked_at_unix_ms),
                )
            })
            .collect();
        keys.sort_by_key(|(_, ts)| *ts);
        let to_drop = self.entries.len() - MAX_ENTRIES;
        for (k, _) in keys.into_iter().take(to_drop) {
            self.entries.remove(&k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snap(ts_ms: i64, label: &str, source: QuotaSource) -> ProviderQuotaSnapshot {
        ProviderQuotaSnapshot {
            provider_label: label.to_string(),
            plan_type: Some("pro".to_string()),
            windows: Vec::new(),
            checked_at_unix_ms: ts_ms,
            latency_ms: Some(120),
            source,
        }
    }

    #[test]
    fn scopes_are_opaque_stable_across_refresh_and_isolated() {
        let a1 = ChatGptAuth {
            access_token: "token-one".into(),
            email: Some("User@Example.test".into()),
            ..Default::default()
        };
        let a2 = ChatGptAuth {
            access_token: "token-two-after-refresh".into(),
            email: Some("user@example.test".into()),
            ..Default::default()
        };
        let b = ChatGptAuth {
            access_token: "token-three".into(),
            email: Some("other@example.test".into()),
            ..Default::default()
        };
        let s1 = Scope::for_selection(ProviderMode::ChatGpt, "", "", Some(&a1)).unwrap();
        let s2 = Scope::for_selection(ProviderMode::ChatGpt, "", "", Some(&a2)).unwrap();
        let sb = Scope::for_selection(ProviderMode::ChatGpt, "", "", Some(&b)).unwrap();
        assert_eq!(s1, s2);
        assert_ne!(s1, sb);
        assert!(!s1.0.contains("example.test"));
        assert!(!s1.0.contains("token"));

        let api1 = Scope::for_selection(
            ProviderMode::ApiKey,
            "https://openrouter.ai/api/v1/",
            "sk-secret-1",
            None,
        )
        .unwrap();
        let api2 = Scope::for_selection(
            ProviderMode::ApiKey,
            "https://OPENROUTER.AI/api/v1",
            "sk-secret-1",
            None,
        )
        .unwrap();
        let api3 = Scope::for_selection(
            ProviderMode::ApiKey,
            "https://openrouter.ai/api/v1",
            "sk-secret-2",
            None,
        )
        .unwrap();
        assert_eq!(api1, api2);
        assert_ne!(api1, api3);
        let gateway = |base| Scope::for_selection(ProviderMode::ApiKey, base, "same-key", None);
        assert_ne!(
            gateway("https://gateway.example/Team"),
            gateway("https://gateway.example/team")
        );
        assert!(!api1.0.contains("sk-secret"));
        assert!(
            Scope::for_selection(ProviderMode::Local, "http://localhost:11434/v1", "", None)
                .is_none()
        );
    }

    #[test]
    fn parallel_scopes_finish_independently_and_ignore_replaced_checks() {
        let mut cache = QuotaCache::default();
        let first = Scope("first".into());
        let second = Scope("second".into());
        let old = cache.begin(&first).unwrap();
        let other = cache.begin(&second).unwrap();
        assert!(cache.begin(&second).is_none());
        cache.retain_checks(std::slice::from_ref(&second));
        let new = cache.begin(&first).unwrap();
        assert!(!cache.finish(&first, old));
        assert!(cache.finish(&second, other));
        cache.record_error(second.clone(), QuotaError::RateLimited, Some(45), 1000);
        assert!(cache.checking(&first));
        assert!(cache.finish(&first, new));
        cache.record_probe_success(
            first.clone(),
            sample_snap(2000, "first", QuotaSource::Account),
        );
        assert!(!cache.checking_any());
        assert!(cache.is_rate_limited(&second, 3000));
        assert!(!cache.is_rate_limited(&first, 3000));
        assert_eq!(cache.snapshot(&first).unwrap().provider_label, "first");
        assert!(cache.snapshot(&second).is_none());
    }

    #[test]
    fn ttl_backoff_stale_preservation_and_header_recovery() {
        let mut cache = QuotaCache::default();
        let scope = Scope::for_selection(
            ProviderMode::ApiKey,
            "https://openrouter.ai/api/v1",
            "k",
            None,
        )
        .unwrap();
        assert!(cache.should_auto_refresh(&scope, 10_000));

        cache.record_probe_success(
            scope.clone(),
            sample_snap(10_000, "OpenRouter", QuotaSource::Account),
        );
        assert!(!cache.should_auto_refresh(&scope, 10_000 + FRESH_TTL_MS - 1));
        assert!(cache.should_auto_refresh(&scope, 10_000 + FRESH_TTL_MS));

        cache.record_error(scope.clone(), QuotaError::RateLimited, Some(45), 20_000);
        assert!(cache.snapshot(&scope).is_some());
        assert_eq!(cache.last_error(&scope), Some(QuotaError::RateLimited));
        assert!(cache.is_rate_limited(&scope, 64_999));
        assert!(!cache.is_rate_limited(&scope, 65_000));
        assert!(!cache.should_auto_refresh(&scope, 64_999));

        cache.record_error(scope.clone(), QuotaError::Forbidden, None, 100_000);
        assert_eq!(cache.last_error(&scope), Some(QuotaError::Forbidden));
        cache.record_headers(
            scope.clone(),
            sample_snap(101_000, "OpenRouter", QuotaSource::ResponseHeaders),
        );
        assert_eq!(cache.last_error(&scope), None);
    }

    #[test]
    fn response_limits_do_not_hide_balances_or_suppress_account_checks() {
        let mut cache = QuotaCache::default();
        let scope = Scope("account".into());
        let headers = sample_snap(1000, "API", QuotaSource::ResponseHeaders);
        cache.record_headers(scope.clone(), headers.clone());
        assert!(cache.should_auto_refresh(&scope, 1001));
        cache.record_probe_success(
            scope.clone(),
            sample_snap(1002, "API", QuotaSource::Balance),
        );
        cache.record_headers(scope.clone(), headers);
        assert_eq!(cache.snapshot(&scope).unwrap().source, QuotaSource::Balance);
        assert!(!cache.should_auto_refresh(&scope, 1003));
    }

    #[test]
    fn evicts_oldest_entries_and_round_trips_disk() {
        let mut cache = QuotaCache::default();
        for i in 0..(MAX_ENTRIES + 5) {
            let scope = Scope::for_selection(
                ProviderMode::ApiKey,
                "https://openrouter.ai/api/v1",
                &format!("key-{i}"),
                None,
            )
            .unwrap();
            cache.record_probe_success(
                scope,
                sample_snap(i as i64 * 1_000, "OpenRouter", QuotaSource::Account),
            );
        }
        assert_eq!(cache.entries.len(), MAX_ENTRIES);

        let dir = std::env::temp_dir().join(format!("utter-quota-cache-{}", uuid::Uuid::new_v4()));
        QuotaCache::write_to_dir(&dir, cache.save_snapshot_map()).unwrap();
        let reloaded = QuotaCache::load(&dir);
        assert_eq!(reloaded.entries.len(), MAX_ENTRIES);

        fs::write(dir.join(CACHE_FILE), b"{not-valid-json").unwrap();
        let corrupt = QuotaCache::load(&dir);
        assert!(corrupt.entries.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}

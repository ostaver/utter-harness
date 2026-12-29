//! The release channel can replace model data, never connection policy. A session
//! uses one immutable generation, including all tool continuations and retries.
use super::{registry, schema::Metadata};
use crate::storage;
use anyhow::{Result, ensure};
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Read, path::Path, sync::OnceLock, time::Duration};

const BASE: &str = "https://raw.githubusercontent.com/ostaver/utter-harness/catalog-v1";
const CACHE: &str = "model-catalog-v1.cache";
const CHECKED: &str = "model-catalog-v1.checked";
const MAX: usize = 4 * 1024 * 1024;
const DAY: Duration = Duration::from_secs(86400);
static ACTIVE: OnceLock<Snapshot> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    date: NaiveDate,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    date: NaiveDate,
    models: BTreeMap<String, BTreeMap<String, Metadata>>,
    #[serde(rename = "license")]
    _license: serde::de::IgnoredAny,
}

pub fn date() -> NaiveDate {
    ACTIVE.get().map_or_else(
        || {
            include_str!("../../assets/catalog-date.txt")
                .trim()
                .parse()
                .expect("bundled catalog date")
        },
        |s| s.date,
    )
}

pub fn models(id: &str) -> Option<&'static BTreeMap<String, Metadata>> {
    ACTIVE.get()?.models.get(id)
}

fn verify(index: &Index, bytes: &[u8]) -> Result<Snapshot> {
    ensure!(bytes.len() <= MAX);
    ensure!(index.sha256 == crate::updater::hex_lower(&Sha256::digest(bytes)));
    let mut snapshot: Snapshot = serde_json::from_slice(bytes)?;
    ensure!(snapshot.date == index.date);
    snapshot.models.retain(|id, _| {
        registry::PROVIDERS
            .iter()
            .any(|p| p.id == id && !p.default_model.is_empty())
    });
    ensure!(!snapshot.models.is_empty());
    for (id, rows) in &snapshot.models {
        let p = registry::PROVIDERS.iter().find(|p| p.id == id).unwrap();
        ensure!(
            rows.get(p.default_model)
                .and_then(|m| m.context_window)
                .is_some()
        );
        for (key, model) in rows {
            ensure!(
                model.valid(key)
                    && key.len() <= 256
                    && !key.contains(['?', '#', '\\'])
                    && !key.split('/').any(|s| matches!(s, "." | ".."))
            );
        }
    }
    Ok(snapshot)
}

fn read_cache(path: &Path) -> Result<Snapshot> {
    let mut data = vec![];
    fs::File::open(path)?
        .take((MAX + 1025) as u64)
        .read_to_end(&mut data)?;
    let split = data
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| anyhow::anyhow!("missing catalog header"))?;
    ensure!(split <= 1024);
    let index: Index = serde_json::from_slice(&data[..split])?;
    ensure!(index.date > date() && index.date <= Utc::now().date_naive());
    verify(&index, &data[split + 1..])
}

pub fn load(dir: &Path) {
    if crate::updater::IS_OFFICIAL_BUILD
        && let Ok(snapshot) = read_cache(&dir.join(CACHE))
    {
        let _ = ACTIVE.set(snapshot);
    }
}

async fn fetch(client: &reqwest::Client, file: &str, limit: usize) -> Result<Vec<u8>> {
    let mut response = client.get(format!("{BASE}/{file}")).send().await?;
    ensure!(response.status() == reqwest::StatusCode::OK);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= limit - bytes.len());
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn refresh() -> Result<()> {
    let client = crate::api::http_client_builder()
        .timeout(Duration::from_secs(20))
        .build()?;
    let mut header = fetch(&client, "index.json", 1024).await?;
    let index: Index = serde_json::from_slice(&header)?;
    if index.date <= date() {
        return Ok(());
    }
    ensure!(index.date <= Utc::now().date_naive());
    let body = fetch(&client, "models.json", MAX).await?;
    tokio::task::spawn_blocking(move || {
        verify(&index, &body)?;
        let path = storage::data_dir().join(CACHE);
        if read_cache(&path).is_ok_and(|pending| pending.date >= index.date) {
            return Ok(());
        }
        header.push(b'\n');
        header.extend(body);
        storage::atomic_write(&path, &header)
    })
    .await?
}

pub async fn maintain() {
    let marker = storage::data_dir().join(CHECKED);
    loop {
        let age = fs::metadata(&marker)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .unwrap_or(DAY);
        tokio::time::sleep(DAY.saturating_sub(age)).await;
        // Rate-limit failures too, including repeated launches while offline.
        let _ = storage::atomic_write(&marker, b"");
        let _ = refresh().await;
        tokio::time::sleep(DAY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_new_complete_metadata_is_accepted() {
        let next = date().succ_opt().unwrap();
        let mut doc = serde_json::json!({"date":next,"license":"MIT","models":{"mistral":{(registry::MISTRAL.default_model):{"name":"Chat","input":["text"],"contextWindow":5000}}}});
        let check = |doc: &serde_json::Value| {
            let data = serde_json::to_vec(doc).unwrap();
            let index = Index {
                date: next,
                sha256: crate::updater::hex_lower(&Sha256::digest(&data)),
            };
            assert!(verify(&index, b"{}").is_err());
            verify(&index, &data)
        };
        assert_eq!(
            check(&doc).unwrap().models["mistral"][registry::MISTRAL.default_model].context_window,
            Some(5000)
        );
        doc["baseUrl"] = "https://example.com".into();
        assert!(check(&doc).is_err());
        doc.as_object_mut().unwrap().remove("baseUrl");
        doc["models"]["mistral"][registry::MISTRAL.default_model]["pricing"] =
            serde_json::json!({"input":-1,"output":1});
        assert!(check(&doc).is_err());
        doc["models"]["mistral"] = serde_json::json!({});
        assert!(check(&doc).is_err());
    }
}

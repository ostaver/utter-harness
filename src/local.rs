//! Installed models and active context sizes from local inference servers.
use crate::api::read_body_capped;
use crate::models::ProviderModel;
use anyhow::Result;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Runtime {
    #[default]
    Ollama,
    LlamaCpp,
}

impl Runtime {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LlamaCpp => "llama.cpp",
        }
    }

    pub fn base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LlamaCpp => "http://127.0.0.1:8080/v1",
        }
    }

    async fn get(self, client: &Client, path: &str) -> Result<Value> {
        let root = self.base_url().trim_end_matches("/v1");
        let response = client
            .get(format!("{root}{path}"))
            .timeout(Duration::from_secs(4))
            .send()
            .await?
            .error_for_status()?;
        Ok(serde_json::from_slice(&read_body_capped(response).await?)?)
    }

    pub async fn discover(self, client: &Client) -> Result<Vec<ProviderModel>> {
        let (path, field, id) = match self {
            Self::Ollama => ("/api/tags", "models", "name"),
            Self::LlamaCpp => ("/v1/models", "data", "id"),
        };
        let catalog = self.get(client, path).await?;
        let entries = catalog[field]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("Missing model list"))?;
        let mut models = Vec::new();
        for entry in entries {
            let Some(name) = entry[id].as_str().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            if crate::model_filter::is_chat_capable_model(name) {
                models.push(ProviderModel {
                    id: name.into(),
                    context_window: entry["context_length"].as_u64(),
                });
            }
        }
        if !models.is_empty() {
            self.update_context(client, &mut models).await;
        }
        Ok(models)
    }

    pub async fn update_context(self, client: &Client, models: &mut [ProviderModel]) {
        let path = match self {
            Self::Ollama => "/api/ps",
            Self::LlamaCpp => "/props",
        };
        if let Ok(status) = self.get(client, path).await {
            self.apply_context(models, &status);
        }
    }

    fn apply_context(self, models: &mut [ProviderModel], status: &Value) {
        for model in models {
            let active = match self {
                Self::Ollama => status["models"]
                    .as_array()
                    .and_then(|list| {
                        list.iter()
                            .find(|m| m["name"] == model.id || m["model"] == model.id)
                    })
                    .and_then(|m| m["context_length"].as_u64()),
                Self::LlamaCpp => status["default_generation_settings"]["n_ctx"].as_u64(),
            };
            model.context_window = active.filter(|&n| n > 0).or(model.context_window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_context_matches_the_loaded_model_by_tag() {
        let mut models = ["qwen3.5:4b", "qwen3.5:9b"].map(|id| ProviderModel {
            id: id.into(),
            context_window: None,
        });
        Runtime::Ollama.apply_context(
            &mut models,
            &json!({"models":[{"name":"qwen3.5:9b","context_length":64000}]}),
        );
        assert_eq!(models[0].context_window, None);
        assert_eq!(models[1].context_window, Some(64000));
        Runtime::Ollama.apply_context(&mut models, &json!({"models":[]}));
        assert_eq!(models[1].context_window, Some(64000));
        Runtime::LlamaCpp.apply_context(
            &mut models[..1],
            &json!({"default_generation_settings":{"n_ctx":8192}}),
        );
        assert_eq!(models[0].context_window, Some(8192));
    }
}

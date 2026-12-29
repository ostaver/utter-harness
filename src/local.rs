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

    async fn get_from(self, client: &Client, root: &str, path: &str) -> Result<Value> {
        let response = client
            .get(format!("{root}{path}"))
            .timeout(Duration::from_secs(4))
            .send()
            .await?
            .error_for_status()?;
        Ok(serde_json::from_slice(&read_body_capped(response).await?)?)
    }

    pub async fn discover(self, client: &Client) -> Result<Vec<ProviderModel>> {
        self.discover_from(client, self.base_url().trim_end_matches("/v1"))
            .await
    }

    async fn discover_from(self, client: &Client, root: &str) -> Result<Vec<ProviderModel>> {
        let (path, field, id) = match self {
            Self::Ollama => ("/api/tags", "models", "name"),
            Self::LlamaCpp => ("/v1/models", "data", "id"),
        };
        let catalog = self.get_from(client, root, path).await?;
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
                    metadata: crate::catalog::Metadata {
                        context_window: entry["context_length"].as_u64().filter(|&n| n > 0),
                        ..Default::default()
                    },
                    ..Default::default()
                });
            }
        }
        if !models.is_empty() {
            self.update_context_from(client, root, &mut models).await;
        }
        Ok(models)
    }

    pub async fn update_context(self, client: &Client, models: &mut [ProviderModel]) {
        self.update_context_from(client, self.base_url().trim_end_matches("/v1"), models)
            .await;
    }

    async fn update_context_from(self, client: &Client, root: &str, models: &mut [ProviderModel]) {
        let path = match self {
            Self::Ollama => "/api/ps",
            Self::LlamaCpp => "/props",
        };
        if let Ok(status) = self.get_from(client, root, path).await {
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
            model.metadata.context_window =
                active.filter(|&n| n > 0).or(model.metadata.context_window);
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
            ..Default::default()
        });
        Runtime::Ollama.apply_context(
            &mut models,
            &json!({"models":[{"name":"qwen3.5:9b","context_length":64000}]}),
        );
        assert_eq!(models[0].metadata.context_window, None);
        assert_eq!(models[1].metadata.context_window, Some(64000));
        Runtime::Ollama.apply_context(&mut models, &json!({"models":[]}));
        assert_eq!(models[1].metadata.context_window, Some(64000));
        Runtime::Ollama.apply_context(
            &mut models,
            &json!({"models":[{"name":"qwen3.5:9b","context_length":0}]}),
        );
        assert_eq!(models[1].metadata.context_window, Some(64000));
        Runtime::LlamaCpp.apply_context(
            &mut models[..1],
            &json!({"default_generation_settings":{"n_ctx":8192}}),
        );
        assert_eq!(models[0].metadata.context_window, Some(8192));
        Runtime::LlamaCpp.apply_context(
            &mut models[..1],
            &json!({"default_generation_settings":{"n_ctx":0}}),
        );
        assert_eq!(models[0].metadata.context_window, Some(8192));
    }

    async fn spawn_local_stub(routes: &'static [(&'static str, &'static str)]) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..routes.len() {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let body = routes
                    .iter()
                    .find(|(p, _)| *p == path)
                    .map_or("{}", |(_, b)| *b);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn discover_filters_zero_context_and_non_chat_models() {
        let client = crate::api::build_local_http_client();
        let ollama_root = spawn_local_stub(&[
            (
                "/api/tags",
                r#"{"models":[{"name":"nomic-embed-text:latest","context_length":2048},{"name":"qwen3:4b","context_length":0},{"name":"qwen3:8b","context_length":32768}]}"#,
            ),
            (
                "/api/ps",
                r#"{"models":[{"name":"qwen3:8b","context_length":65536}]}"#,
            ),
        ])
        .await;
        let ollama_models = Runtime::Ollama
            .discover_from(&client, &ollama_root)
            .await
            .unwrap();
        assert_eq!(ollama_models.len(), 2);
        assert_eq!(ollama_models[0].id, "qwen3:4b");
        assert_eq!(ollama_models[0].metadata.context_window, None);
        assert_eq!(ollama_models[1].id, "qwen3:8b");
        assert_eq!(ollama_models[1].metadata.context_window, Some(65536));

        let llama_root = spawn_local_stub(&[
            (
                "/v1/models",
                r#"{"data":[{"id":"nomic-embed-text","context_length":2048},{"id":"local-chat.gguf","context_length":0}]}"#,
            ),
            (
                "/props",
                r#"{"default_generation_settings":{"n_ctx":8192}}"#,
            ),
        ])
        .await;
        let llama_models = Runtime::LlamaCpp
            .discover_from(&client, &llama_root)
            .await
            .unwrap();
        assert_eq!(llama_models.len(), 1);
        assert_eq!(llama_models[0].id, "local-chat.gguf");
        assert_eq!(llama_models[0].metadata.context_window, Some(8192));
    }
}

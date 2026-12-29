use crate::schema::Metadata;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write,
    fs,
    path::PathBuf,
};
use url::Url;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    id: String,
    name: String,
    #[serde(default = "last")]
    order: usize,
    base_url: String,
    #[serde(default)]
    aliases: Vec<String>,
    protocol: String,
    auth: String,
    defaults: Defaults,
    #[serde(default)]
    compat: Compat,
    legacy_priority: Option<usize>,
    source: Option<String>,
    models: BTreeMap<String, Metadata>,
}
fn last() -> usize {
    usize::MAX
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Defaults {
    model: Option<String>,
    reasoning_effort: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Compat {
    dated_aliases: bool,
    model_prefix: String,
    fallback_provider: Option<String>,
    sampling: Option<bool>,
    stream_usage: Option<bool>,
}

fn validate_models(p: &Manifest) {
    for (id, m) in &p.models {
        assert!(m.valid(id), "{}: invalid metadata for {id}", p.id);
    }
    if p.auth == "loopback" {
        assert!(
            p.defaults.model.is_none() && p.models.is_empty(),
            "local models are discovered at runtime"
        );
    } else {
        let model = p.defaults.model.as_ref().expect("missing default model");
        assert!(
            p.models.get(model).and_then(|m| m.context_window).is_some(),
            "{}: missing default or context for {model}",
            p.id
        );
    }
    if let Some(effort) = &p.defaults.reasoning_effort {
        assert!(
            matches!(
                effort.as_str(),
                "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "persistent"
            ),
            "{}: invalid effort",
            p.id
        );
    }
}

pub fn compile() {
    let dir = "assets/providers";
    println!("cargo:rerun-if-changed={dir}");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut all = vec![];
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.extension().is_some_and(|ext| ext == "json") {
            continue;
        }
        let raw = fs::read(&path).unwrap();
        let p: Manifest =
            serde_json::from_slice(&raw).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(
            p.id.starts_with(|c: char| c.is_ascii_lowercase())
                && p.id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && path.file_stem().unwrap() == p.id.as_str()
                && !p.name.trim().is_empty(),
            "invalid provider identity: {}",
            path.display()
        );
        validate_models(&p);
        // Preserve sparse metadata rather than materializing null fields in the binary.
        let doc: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let mut packed = serde_json::json!({"models":doc["models"],"source":p.source});
        if p.id == "openai" {
            packed["license"] = include_str!("../assets/providers/LICENSE").into();
        }
        fs::write(
            out.join(format!("{}.json", p.id)),
            serde_json::to_vec(&packed).unwrap(),
        )
        .unwrap();
        all.push(p);
    }
    all.sort_by(|a, b| (a.order, &a.id).cmp(&(b.order, &b.id)));
    let mut routes = HashSet::new();
    let mut code = String::new();
    let mut ids = vec![];
    let mut legacy = vec![];
    for p in &all {
        let id = &p.id;
        let symbol = id.replace('-', "_").to_ascii_uppercase();
        let protocol = match p.protocol.as_str() {
            "chat-completions" => "ChatCompletions",
            "openai-responses" => "OpenAiResponses",
            "anthropic-messages" => "Anthropic",
            "gemini" => "Gemini",
            _ => panic!("{id}: unsupported protocol"),
        };
        let auth = match (p.auth.as_str(), protocol) {
            ("chatgpt-oauth", "OpenAiResponses")
                if id == "openai-codex"
                    && p.base_url == "https://api.openai.com/v1"
                    && p.aliases.is_empty() =>
            {
                "ChatGpt"
            }
            ("loopback", "ChatCompletions") => "Loopback",
            ("api-key" | "user-token", _) if protocol != "OpenAiResponses" => "Token",
            _ => panic!("{id}: incompatible protocol or authentication"),
        };
        for base in std::iter::once(&p.base_url).chain(&p.aliases) {
            let url = Url::parse(base).unwrap_or_else(|e| panic!("{id}: {e}"));
            let allowed = if auth == "Loopback" {
                matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
                    && url.scheme() == "http"
            } else {
                url.scheme() == "https"
            };
            assert!(
                allowed
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.as_str().trim_end_matches('/') == base,
                "{id}: invalid endpoint {base}"
            );
            assert!(
                routes.insert((base, auth == "ChatGpt")),
                "duplicate route: {base}"
            );
        }
        let c = &p.compat;
        if let Some(other) = &c.fallback_provider {
            assert!(
                other != id && all.iter().any(|p| &p.id == other),
                "{id}: invalid fallback"
            );
        }
        writeln!(code, "pub const {symbol}: Provider = Provider {{ id:{id:?}, label:{:?}, base_url:{:?}, aliases:&{:?}, protocol:ApiProtocol::{protocol}, auth:Auth::{auth}, default_model:{:?}, reasoning_effort:{:?}, dated_aliases:{}, model_prefix:{:?}, fallback_provider:{:?}, sampling:{}, stream_usage:{}, models: bundled!({id:?}) }};", p.name,p.base_url,p.aliases,p.defaults.model.as_deref().unwrap_or_default(),p.defaults.reasoning_effort,c.dated_aliases,c.model_prefix,c.fallback_provider,c.sampling.unwrap_or(true),c.stream_usage.unwrap_or(true)).unwrap();
        if let Some(priority) = p.legacy_priority {
            legacy.push((priority, symbol.clone()));
        }
        ids.push(symbol);
    }
    legacy.sort();
    writeln!(
        code,
        "pub static PROVIDERS: &[Provider] = &[{}];",
        ids.join(",")
    )
    .unwrap();
    writeln!(
        code,
        "pub static LEGACY: &[&Provider] = &[{}];",
        legacy
            .into_iter()
            .map(|(_, s)| format!("&{s}"))
            .collect::<Vec<_>>()
            .join(",")
    )
    .unwrap();
    fs::write(out.join("providers.rs"), code).unwrap();
}

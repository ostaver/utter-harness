//! Local new-chat suggestions. Only the selected rows leave the blocking worker.
use super::{PermLevel, Tool, ToolContext, ToolResult};
use crate::storage::{atomic_write, data_dir};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const PACKS: [&str; 10] = [
    "general",
    "development",
    "rust",
    "python",
    "javascript",
    "go",
    "dotnet",
    "jvm",
    "custom",
    "personalized",
];
const LIMIT: usize = 50;
const MAX_BYTES: u64 = 256 * 1024;
static ACCESS: Mutex<()> = Mutex::new(());

// Keep only broad categories. Never persist words, paths or snippets from a prompt.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Topic {
    Performance,
    Testing,
    Review,
    Design,
    Debug,
    Refactor,
    Documentation,
    Planning,
    #[serde(other)]
    Other,
}

impl Topic {
    fn classify(prompt: &str) -> Self {
        for word in prompt.split(|c: char| !c.is_alphanumeric()).take(64) {
            if word.len() > 16 || !word.is_ascii() {
                continue;
            }
            let mut bytes = [0; 16];
            let key = &mut bytes[..word.len()];
            key.copy_from_slice(word.as_bytes());
            key.make_ascii_lowercase();
            let category = match std::str::from_utf8(key).expect("ASCII keyword") {
                "performance" | "optimize" | "benchmark" | "allocations" | "slow" => {
                    Self::Performance
                }
                "test" | "tests" | "testing" | "coverage" | "regression" => Self::Testing,
                "review" | "audit" | "inspect" => Self::Review,
                "layout" | "design" | "ui" | "spacing" | "typography" => Self::Design,
                "debug" | "bug" | "crash" | "error" | "failure" => Self::Debug,
                "refactor" | "simplify" | "deduplicate" => Self::Refactor,
                "docs" | "document" | "documentation" | "readme" => Self::Documentation,
                "plan" | "roadmap" | "milestones" => Self::Planning,
                _ => continue,
            };
            return category;
        }
        Self::Other
    }
}

const WINDOW: usize = 12;

pub(crate) fn observe(history: &mut Vec<Topic>, prompt: &str) {
    if history.len() >= WINDOW {
        history.drain(..=history.len() - WINDOW);
    }
    history.push(Topic::classify(prompt));
}

fn recurring(history: &[Topic]) -> Vec<Topic> {
    let recent = &history[history.len().saturating_sub(WINDOW)..];
    let mut topics = Vec::new();
    for &topic in recent.iter().rev() {
        if topic != Topic::Other
            && !topics.contains(&topic)
            && recent.iter().filter(|&&t| t == topic).count() >= 2
        {
            topics.push(topic);
        }
    }
    topics
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Suggestion {
    #[serde(skip)]
    pub pack: &'static str,
    pub id: String,
    pub icon: String,
    pub title: String,
    pub prompt: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pack {
    suggestions: Vec<Suggestion>,
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 48
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn validate(name: &str, pack: &Pack) -> Result<()> {
    let rows = &pack.suggestions;
    ensure!(
        name != "general" || rows.len() >= 6,
        "Keep at least 6 general suggestions"
    );
    ensure!(rows.len() <= LIMIT, "Maximum 50 suggestions");
    for (i, row) in rows.iter().enumerate() {
        ensure!(
            valid_key(&row.id) && !rows[..i].iter().any(|r| r.id == row.id),
            "Invalid or duplicate suggestion ID"
        );
        ensure!(
            valid_key(&row.icon) && crate::assets::has_icon(&row.icon),
            "Unknown suggestion icon"
        );
        ensure!(
            !row.title.trim().is_empty()
                && row.title.len() <= 120
                && !row.title.contains(char::is_control),
            "Invalid suggestion title"
        );
        ensure!(
            !row.prompt.trim().is_empty()
                && row.prompt.len() <= 2048
                && !row.prompt.trim_start().starts_with('/')
                && !row.prompt.contains(char::is_control),
            "Use a single-line plain prompt, not a slash command"
        );
    }
    Ok(())
}

fn bundled() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("Missing executable directory")?;
    let assets = if cfg!(target_os = "macos") {
        dir.join("../Resources/suggestions")
    } else {
        dir.join("suggestions")
    };
    if assets.is_dir() {
        return Ok(assets);
    }
    #[cfg(target_os = "linux")]
    if let Some(path) = dirs::data_dir().map(|base| base.join("utter-harness/suggestions"))
        && path.is_dir()
    {
        return Ok(path);
    }
    // Cargo run, including release builds, does not use the distribution layout.
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    ensure!(
        dir.starts_with(source.join("target")) || cfg!(debug_assertions),
        "Missing packaged suggestions"
    );
    Ok(source.join("suggestions"))
}

fn pack_path(dir: &Path, name: &str) -> Result<PathBuf> {
    ensure!(PACKS.contains(&name), "Unknown suggestion pack");
    let path = dir.join(format!("{name}.json"));
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_file() && !super::permission::is_reparse_or_symlink_meta(&path, &meta),
        "Expected a regular suggestion file"
    );
    Ok(path)
}

fn read_pack(dir: &Path, name: &str) -> Result<Pack> {
    let path = pack_path(dir, name)?;
    let (text, truncated) = super::executor::read_bounded_strict_utf8(&path, MAX_BYTES)?;
    ensure!(!truncated, "Suggestion pack exceeds 256 KiB");
    let mut pack: Pack = serde_json::from_str(&text)?;
    validate(name, &pack)?;
    let key = PACKS
        .into_iter()
        .find(|&key| key == name)
        .context("Unknown pack")?;
    for row in &mut pack.suggestions {
        row.pack = key;
    }
    Ok(pack)
}

fn directory() -> Result<PathBuf> {
    let profile = data_dir();
    let dir = profile.join("suggestions");
    if !dir.try_exists()? {
        let source = bundled()?;
        let stage = profile.join(format!(".suggestions-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&stage)?;
        let result = (|| -> Result<()> {
            for name in PACKS {
                let path = pack_path(&source, name)?;
                ensure!(
                    path.metadata()?.len() <= MAX_BYTES,
                    "Oversized suggestion pack"
                );
                fs::copy(path, stage.join(format!("{name}.json")))?;
            }
            fs::rename(&stage, &dir)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(stage);
        }
        result?;
    }
    ensure!(
        dir.is_dir() && !super::permission::is_reparse_or_symlink(&dir),
        "Invalid suggestions directory"
    );
    // Older profiles predate the personal pack. Never replace an existing file.
    let personal = dir.join("personalized.json");
    if !personal.try_exists()? {
        let mut room = LIMIT;
        for name in PACKS {
            if name != "personalized" {
                room = room.saturating_sub(read_pack(&dir, name)?.suggestions.len());
            }
        }
        let mut templates = read_pack(&bundled()?, "personalized")?;
        templates.suggestions.truncate(room);
        atomic_write(&personal, &serde_json::to_vec_pretty(&templates)?)?;
    }
    Ok(dir)
}

// Rank reusable sentences without modifying the user's library or resurrecting
// deleted entries. No transcript text reaches the disk worker.
fn personalized(dir: &Path, topics: &[Topic]) -> Result<Vec<Suggestion>> {
    let active = recurring(topics);
    if active.is_empty() {
        return Ok(Vec::new());
    }
    let mut pack = read_pack(dir, "personalized")?;
    Ok(active
        .into_iter()
        .filter_map(|topic| {
            let id = json!(topic);
            let idx = pack
                .suggestions
                .iter()
                .position(|row| id == row.id.as_str())?;
            Some(pack.suggestions.swap_remove(idx))
        })
        .collect())
}

pub(crate) fn select(
    project: Option<&str>,
    page: usize,
    topics: &[Topic],
) -> Result<Vec<Suggestion>> {
    let _guard = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = directory()?;
    let mut custom = read_pack(&dir, "custom")?.suggestions;
    let mut personal = personalized(&dir, topics)?;
    personal.append(&mut custom);
    let mut specific = match project {
        Some(name) if name != "development" => read_pack(&dir, name)?.suggestions,
        _ => Vec::new(),
    };
    let mut base = read_pack(
        &dir,
        if project.is_some() {
            "development"
        } else {
            "general"
        },
    )?
    .suggestions;
    if project.is_some() && base.len() < 6 {
        base.extend(read_pack(&dir, "general")?.suggestions);
    }
    ensure!(
        personal.len() + specific.len() + base.len() <= LIMIT,
        "Maximum 50 suggestions"
    );
    let mut rows = Vec::with_capacity(3);
    // A single custom idea should not occupy a slot on every refresh.
    let mut offset = page.wrapping_mul(3);
    for pool in [&mut personal, &mut specific] {
        match pool.len() {
            0 => continue,
            1 => {
                offset = offset.wrapping_sub(page.div_ceil(2));
                if !page.is_multiple_of(2) {
                    continue;
                }
            }
            _ => offset = offset.wrapping_sub(page),
        }
        rows.push(pool.swap_remove(page % pool.len()));
    }
    let count = 3 - rows.len();
    let offset = offset % base.len();
    base.rotate_left(offset);
    rows.extend(base.into_iter().take(count));
    Ok(rows)
}

pub struct SuggestionsTool;

impl Tool for SuggestionsTool {
    fn name(&self) -> &'static str {
        "manage_suggestions"
    }

    fn description(&self) -> &'static str {
        "Manage Chat Starters on request or when explicitly permitted by this tool description. List IDs and titles, get one prompt, upsert (id, title, icon, prompt), or remove by id. Use custom for new ideas. To improve recurring tasks, list personalized and refine its existing IDs into reusable sentences. No private details, transcript excerpts or slash commands. Keep at least 6 general and at most 50 total."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Write
    }

    fn parameters_schema(&self) -> Value {
        json!({"type":"object", "additionalProperties":false, "required":["action","pack"], "properties":{
            "action":{"type":"string","enum":["list","get","upsert","remove"]},
            "pack":{"type":"string","enum":PACKS},
            "id":{"type":"string","description":"Stable id, letters, digits, hyphens or underscores"},
            "icon":{"type":"string","description":"Bundled icon such as code, bulb, search, folder, sparkles, terminal"},
            "title":{"type":"string"}, "prompt":{"type":"string"}
        }})
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> Result<ToolResult> {
        let _guard = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
        ctx.ensure_active(self.name())?;
        let name = args["pack"].as_str().context("Missing pack")?;
        ensure!(PACKS.contains(&name), "Unknown suggestion pack");
        ensure!(
            args.as_object()
                .is_some_and(|obj| obj.keys().all(|key| matches!(
                    key.as_str(),
                    "pack" | "action" | "id" | "title" | "icon" | "prompt"
                ))),
            "Unexpected suggestion arguments"
        );
        let dir = directory()?;
        let mut pack = read_pack(&dir, name)?;
        let rows = &mut pack.suggestions;
        if args["action"] == "list" {
            let list: Vec<_> = rows
                .iter()
                .map(|r| json!({"id":r.id,"title":r.title}))
                .collect();
            return Ok(ToolResult::ok(serde_json::to_string(&list)?));
        }
        let id = args["id"].as_str().context("Missing id")?;
        let index = rows.iter().position(|r| r.id == id);
        match args["action"].as_str() {
            Some("get") => {
                return Ok(ToolResult::ok(serde_json::to_string(
                    &rows[index.context("Unknown id")?],
                )?));
            }
            Some("remove") => {
                rows.remove(index.context("Unknown id")?);
            }
            Some("upsert") => {
                let field = |key: &str| {
                    args[key]
                        .as_str()
                        .map(str::to_owned)
                        .context("Expected icon, title and prompt")
                };
                let entry = Suggestion {
                    pack: "",
                    id: id.into(),
                    icon: field("icon")?,
                    title: field("title")?,
                    prompt: field("prompt")?,
                };
                if let Some(i) = index {
                    rows[i] = entry;
                } else {
                    rows.push(entry);
                }
            }
            _ => anyhow::bail!("Unknown suggestion action"),
        }
        validate(name, &pack)?;
        let mut total = pack.suggestions.len();
        for other in PACKS {
            if other != name {
                ctx.ensure_active(self.name())?;
                total += read_pack(&dir, other)?.suggestions.len();
            }
        }
        ensure!(total <= LIMIT, "Maximum 50 suggestions across all packs");
        let bytes = serde_json::to_vec_pretty(&pack)?;
        ensure!(bytes.len() as u64 <= MAX_BYTES, "Oversized suggestion pack");
        let path = pack_path(&dir, name)?;
        ctx.ensure_active(self.name())?;
        atomic_write(&path, &bytes)?;
        Ok(ToolResult::ok(format!(
            "Updated {name}/{id}; {total} suggestions total"
        )))
    }
}

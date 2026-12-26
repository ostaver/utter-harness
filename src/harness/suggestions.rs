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

const FILE: &str = "chat-start-suggestions.json";
type Library = std::collections::BTreeMap<String, Vec<Suggestion>>;

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 48
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn validate(name: &str, rows: &[Suggestion]) -> Result<()> {
    ensure!(
        name != "general" || rows.len() >= 6,
        "Keep at least 6 general suggestions"
    );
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
        dir.join("../Resources").join(FILE)
    } else {
        dir.join(FILE)
    };
    if assets.is_file() {
        return Ok(assets);
    }
    #[cfg(target_os = "linux")]
    if let Some(path) = dirs::data_dir().map(|base| base.join("utter-harness").join(FILE))
        && path.is_file()
    {
        return Ok(path);
    }
    // Cargo run, including release builds, does not use the distribution layout.
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    ensure!(
        dir.starts_with(source.join("target")) || cfg!(debug_assertions),
        "Missing packaged suggestions"
    );
    Ok(source.join("assets").join(FILE))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && !super::permission::is_reparse_or_symlink_meta(path, &meta),
        "Expected a regular suggestion file"
    );
    let (text, truncated) = super::executor::read_bounded_strict_utf8(path, MAX_BYTES)?;
    ensure!(!truncated, "Suggestion file exceeds 256 KiB");
    Ok(serde_json::from_str(&text)?)
}

fn check_library(library: &Library) -> Result<usize> {
    ensure!(
        library.len() == PACKS.len(),
        "Unexpected suggestion sections"
    );
    let mut total = 0;
    for name in PACKS {
        let rows = library
            .get(name)
            .with_context(|| format!("Missing {name}"))?;
        total += rows.len();
        ensure!(total <= LIMIT, "Maximum 50 suggestions across all sections");
        validate(name, rows)?;
    }
    Ok(total)
}

fn save(path: &Path, library: &Library) -> Result<usize> {
    let total = check_library(library)?;
    let bytes = serde_json::to_vec_pretty(library)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "Oversized suggestion file");
    atomic_write(path, &bytes)?;
    Ok(total)
}

fn load(profile: &Path) -> Result<Library> {
    let path = profile.join(FILE);
    if path.try_exists()? || path.is_symlink() {
        let library = read_json(&path)?;
        check_library(&library)?;
        return Ok(library);
    }

    // Import once. Leave the old files untouched, including on validation failure.
    let legacy = profile.join("suggestions");
    let library = if legacy.try_exists()? {
        ensure!(
            legacy.is_dir() && !super::permission::is_reparse_or_symlink(&legacy),
            "Invalid suggestions directory"
        );
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct OldPack {
            suggestions: Vec<Suggestion>,
        }
        let mut library = Library::new();
        let mut room = LIMIT;
        for name in PACKS {
            let old = legacy.join(format!("{name}.json"));
            let rows = if name == "personalized" && !old.try_exists()? && !old.is_symlink() {
                // Profiles created before personalization may already be full.
                let mut defaults: Library = read_json(&bundled()?)?;
                let mut rows = defaults.remove(name).context("Missing personalized")?;
                rows.truncate(room);
                rows
            } else {
                read_json::<OldPack>(&old)?.suggestions
            };
            room = room.saturating_sub(rows.len());
            library.insert(name.to_owned(), rows);
        }
        library
    } else {
        read_json(&bundled()?)?
    };
    save(&path, &library)?;
    Ok(library)
}

fn take_rows(library: &mut Library, name: &'static str) -> Vec<Suggestion> {
    let mut rows = library.remove(name).unwrap_or_default();
    for row in &mut rows {
        row.pack = name;
    }
    rows
}

fn personalized(library: &mut Library, topics: &[Topic]) -> Vec<Suggestion> {
    let active = recurring(topics);
    if active.is_empty() {
        return Vec::new();
    }
    let mut rows = take_rows(library, "personalized");
    active
        .into_iter()
        .filter_map(|topic| {
            let id = json!(topic);
            let idx = rows.iter().position(|row| id == row.id.as_str())?;
            Some(rows.swap_remove(idx))
        })
        .collect()
}

pub(crate) fn select(
    project: Option<&str>,
    page: usize,
    topics: &[Topic],
) -> Result<Vec<Suggestion>> {
    let _guard = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    let mut library = load(&data_dir())?;
    let mut personal = personalized(&mut library, topics);
    let mut custom = take_rows(&mut library, "custom");
    if personal.is_empty() {
        personal = custom;
    } else {
        personal.append(&mut custom);
    }
    let mut specific = match project {
        Some(name) if name != "development" => {
            let key = PACKS
                .into_iter()
                .find(|&key| key == name)
                .context("Unknown project")?;
            take_rows(&mut library, key)
        }
        _ => Vec::new(),
    };
    let mut base = take_rows(
        &mut library,
        if project.is_some() {
            "development"
        } else {
            "general"
        },
    );
    if base.len() < 6 {
        base.extend(take_rows(&mut library, "general"));
    }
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
        let profile = data_dir();
        let mut library = load(&profile)?;
        let rows = library
            .get_mut(name)
            .context("Missing suggestion section")?;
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
        ctx.ensure_active(self.name())?;
        let total = save(&profile.join(FILE), &library)?;
        Ok(ToolResult::ok(format!(
            "Updated {name}/{id}; {total} suggestions total"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_file_migrates_once_and_preserves_other_sections() -> Result<()> {
        let profile = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let old = profile.join("suggestions");
        fs::create_dir_all(&old)?;
        let defaults: Library = read_json(&bundled()?)?;
        for (name, rows) in &defaults {
            if name != "personalized" {
                fs::write(
                    old.join(format!("{name}.json")),
                    serde_json::to_vec(&json!({"suggestions":rows}))?,
                )?;
            }
        }
        let custom = old.join("custom.json");
        fs::write(&custom, b"invalid")?;
        assert!(load(&profile).is_err());
        assert!(!profile.join(FILE).exists());
        fs::write(&custom, br#"{"suggestions":[{"id":"local","title":"Local","icon":"code","prompt":"Review my changes"}]}"#)?;
        let mut library = load(&profile)?;
        assert_eq!(library["custom"][0].prompt, "Review my changes");
        assert_eq!(
            library["personalized"].len(),
            defaults["personalized"].len()
        );
        library.get_mut("custom").unwrap()[0].prompt = "Review my tests".into();
        save(&profile.join(FILE), &library)?;
        let loaded = load(&profile)?;
        assert_eq!(loaded["custom"][0].prompt, "Review my tests");
        assert_eq!(json!(loaded["general"]), json!(defaults["general"]));
        assert!(fs::read_to_string(custom)?.contains("Review my changes"));
        fs::remove_dir_all(profile)?;
        Ok(())
    }

    #[test]
    fn starter_file_seeds_without_folder_and_rejects_invalid_changes() -> Result<()> {
        let profile = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&profile)?;
        let mut library = load(&profile)?;
        assert!(!profile.join("suggestions").exists());
        let file = profile.join(FILE);
        let original = fs::read(&file)?;
        library.get_mut("general").unwrap().truncate(5);
        assert!(save(&file, &library).is_err());
        assert_eq!(fs::read(&file)?, original);
        fs::remove_dir_all(profile)?;
        Ok(())
    }
}

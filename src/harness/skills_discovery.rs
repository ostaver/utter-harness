//! Cross-harness `SKILL.md` discovery and progressive-disclosure loader.
//!
//! Inspired by `oh-my-pi`: scans flat `<skills-root>/<skill-name>/SKILL.md`
//! directories across Utter's profile, trusted workspace roots, and standard
//! cross-harness user directories (`.agents`, `.claude`, `.codex`, `.cursor`,
//! `.gemini`, `.omp`, `.windsurf`). Only lightweight metadata (`name`, 1-line
//! `description`) is parsed during discovery; full `SKILL.md` bodies are loaded
//! strictly on demand (via `read_skill` or when explicitly mentioned by the user).

use crate::harness::executor::truncate_output;
use crate::harness::registry::{PermLevel, Tool, ToolContext, ToolResult};
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_DISCOVERED_SKILLS: usize = 64;
const MAX_FRONTMATTER_READ_BYTES: usize = 16 * 1024;
const MAX_SKILL_BODY_BYTES: usize = 64 * 1024;
const MAX_SKILL_BODY_CHARS: usize = 16_000;
const MAX_DESCRIPTION_CHARS: usize = 240;

/// Lightweight metadata for a discovered `SKILL.md` capability pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSkill {
    pub name: String,
    pub description: String,
    pub source: String,
    pub path: PathBuf,
}

/// Discovers `SKILL.md` files across trusted workspace roots, Utter's profile
/// `skills/` directory, and standard cross-harness user directories.
pub fn discover_skills(active_roots: &[PathBuf]) -> Vec<DiscoveredSkill> {
    let mut search_dirs: Vec<(String, PathBuf)> = Vec::new();

    // 1. Project-local skills inside active trusted workspace roots (highest priority).
    for root in active_roots {
        for rel in [
            ".utter/skills",
            ".agents/skills",
            ".claude/skills",
            ".omp/skills",
            "docs/skills",
            "docs/SKILLS",
        ] {
            let dir = root.join(rel);
            if let Ok(verified) = crate::harness::permission::verify_existing_path_within_roots(
                &dir,
                std::slice::from_ref(root),
            ) {
                search_dirs.push(("workspace".to_string(), verified));
            }
        }
    }

    // 2. Utter's own profile skills directory.
    search_dirs.push((
        "utter".to_string(),
        crate::storage::data_dir().join("skills"),
    ));

    // 3. Cross-harness user skill directories.
    if let Some(home) = dirs::home_dir() {
        for (label, rel) in [
            ("agents", ".agents/skills"),
            ("claude", ".claude/skills"),
            ("codex", ".codex/skills"),
            ("cursor", ".cursor/skills"),
            ("gemini", ".gemini/config/skills"),
            ("gemini", ".gemini/skills"),
            ("omp", ".omp/skills"),
            ("windsurf", ".windsurf/skills"),
        ] {
            search_dirs.push((label.to_string(), home.join(rel)));
        }
    }

    discover_skills_in_roots(&search_dirs)
}

/// Scans a list of `(source_label, root_dir)` pairs for flat `<dir>/SKILL.md` entries.
pub fn discover_skills_in_roots(roots: &[(String, PathBuf)]) -> Vec<DiscoveredSkill> {
    let mut out: Vec<DiscoveredSkill> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    for (source, root) in roots {
        if out.len() >= MAX_DISCOVERED_SKILLS {
            break;
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut child_dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        child_dirs.sort();

        for dir in child_dirs {
            if out.len() >= MAX_DISCOVERED_SKILLS {
                break;
            }
            let skill_file = dir.join("SKILL.md");
            if !skill_file.is_file()
                || (source == "workspace"
                    && crate::harness::permission::verify_existing_path_within_roots(
                        &skill_file,
                        std::slice::from_ref(root),
                    )
                    .is_err())
            {
                continue;
            }
            let Some(dir_name) = dir.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(head) = read_bounded_utf8(&skill_file, MAX_FRONTMATTER_READ_BYTES) else {
                continue;
            };
            let (name, description) = parse_skill_frontmatter(&head, dir_name);
            let key = name.to_ascii_lowercase();
            if seen_names.insert(key) {
                out.push(DiscoveredSkill {
                    name,
                    description,
                    source: source.clone(),
                    path: skill_file,
                });
            }
        }
    }

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    out
}

/// Reads the full body of a discovered `SKILL.md` file (bounded to `MAX_SKILL_BODY_CHARS`).
pub fn load_skill_body(skill: &DiscoveredSkill) -> anyhow::Result<String> {
    let raw = read_bounded_utf8(&skill.path, MAX_SKILL_BODY_BYTES)?;
    Ok(truncate_output(raw.trim(), MAX_SKILL_BODY_CHARS))
}

/// Finds a discovered skill by exact (case-insensitive) name or directory stem.
pub fn find_skill_by_name<'a>(
    skills: &'a [DiscoveredSkill],
    name: &str,
) -> Option<&'a DiscoveredSkill> {
    let q = name.trim().to_ascii_lowercase();
    let q = q.strip_prefix("skill:").unwrap_or(&q).trim();
    if q.is_empty() {
        return None;
    }
    skills.iter().find(|s| {
        s.name.to_ascii_lowercase() == q
            || s.path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|dir| dir.eq_ignore_ascii_case(q))
    })
}

/// Matches discovered local `SKILL.md` packs for the composer `/` slash palette.
/// Supports bare queries (`aside`, `voxtral`, `mistral`) as well as `skill:`-prefixed queries.
pub fn match_slash_skills<'a>(
    skills: &'a [DiscoveredSkill],
    slash_input: &str,
) -> Vec<DiscoveredSkill> {
    let trimmed = slash_input.trim_start();
    if !trimmed.starts_with('/') || trimmed.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let raw_query = trimmed[1..].to_ascii_lowercase();
    if raw_query.is_empty() {
        return skills.to_vec();
    }
    let query = raw_query.strip_prefix("skill:").unwrap_or(&raw_query);
    let mut ranked: Vec<(u8, &'a DiscoveredSkill)> = Vec::new();
    for skill in skills {
        let name_lower = skill.name.to_ascii_lowercase();
        let dir_lower = skill
            .path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let prefixed = format!("skill:{name_lower}");
        let desc_lower = skill.description.to_ascii_lowercase();

        let rank = if query.is_empty()
            || name_lower.starts_with(query)
            || dir_lower.starts_with(query)
            || prefixed.starts_with(&raw_query)
        {
            Some(0)
        } else if name_lower.contains(query) || dir_lower.contains(query) {
            Some(1)
        } else if desc_lower.contains(query) {
            Some(2)
        } else {
            None
        };
        if let Some(r) = rank {
            ranked.push((r, skill));
        }
    }
    ranked.sort_by(|(ra, a), (rb, b)| {
        ra.cmp(rb).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    ranked.into_iter().map(|(_, s)| s.clone()).collect()
}

/// Parses an explicit `/skill:<name> [prompt]` or `/<skill-name> [prompt]` invocation
/// against discovered skills (ignoring built-in `SLASH_COMMANDS` slugs).
pub fn parse_slash_skill_invocation<'a>(
    value: &str,
    skills: &'a [DiscoveredSkill],
) -> Option<(&'a DiscoveredSkill, String)> {
    let trimmed = value.trim();
    let rest = trimmed.strip_prefix('/')?;
    let (token, args) = match rest.find(char::is_whitespace) {
        Some(idx) => (&rest[..idx], rest[idx..].trim().to_string()),
        None => (rest, String::new()),
    };
    let lower = token.to_ascii_lowercase();
    if let Some(skill_name) = lower.strip_prefix("skill:") {
        let skill = find_skill_by_name(skills, skill_name)?;
        return Some((skill, args));
    }
    if crate::commands::SLASH_COMMANDS
        .iter()
        .any(|c| c.slug == lower)
    {
        return None;
    }
    let skill = find_skill_by_name(skills, &lower)?;
    Some((skill, args))
}

/// Finds discovered skills whose name (or primary token, e.g. `aside` in `aside-browser`)
/// is explicitly mentioned in the user's message(s).
pub fn match_mentioned_skills<'a>(
    skills: &'a [DiscoveredSkill],
    user_texts: &[&str],
) -> Vec<&'a DiscoveredSkill> {
    let mut matched = Vec::new();
    for skill in skills {
        let name_lower = skill.name.to_ascii_lowercase();
        let primary_token = name_lower.split(['-', '_']).next().unwrap_or("").trim();
        let hit = user_texts.iter().any(|text| {
            contains_word_ci(text, &name_lower)
                || (primary_token.len() >= 4
                    && if primary_token == "aside" {
                        crate::harness::on_demand::mentions_aside(text)
                    } else {
                        contains_word_ci(text, primary_token)
                    })
        });
        if hit {
            matched.push(skill);
        }
    }
    matched
}

fn contains_word_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let lower = haystack.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut start = 0;
    while let Some(rel) = lower[start..].find(needle_lower) {
        let idx = start + rel;
        let end = idx + needle_lower.len();
        start = end;
        let prev_word = idx > 0 && is_word_byte(bytes[idx - 1]);
        let next_word = end < bytes.len() && is_word_byte(bytes[end]);
        if !prev_word && !next_word {
            return true;
        }
    }
    false
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> anyhow::Result<String> {
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(max_bytes.min(8192));
    file.take(max_bytes as u64).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Parses YAML frontmatter (`name`, `description`) from a `SKILL.md` file.
pub fn parse_skill_frontmatter(text: &str, fallback_name: &str) -> (String, String) {
    let trimmed = text.trim_start_matches('\u{feff}');
    let mut name: Option<String> = None;
    let mut desc: Option<String> = None;

    if let Some(rest) = trimmed.strip_prefix("---") {
        let rest = rest.strip_prefix('\r').unwrap_or(rest);
        if let Some(rest) = rest.strip_prefix('\n') {
            let mut in_desc_block = false;
            let mut desc_lines: Vec<String> = Vec::new();
            for line in rest.lines() {
                let t = line.trim();
                if t == "---" {
                    break;
                }
                if in_desc_block {
                    if line.starts_with(' ') || line.starts_with('\t') {
                        if !t.is_empty() {
                            desc_lines.push(t.to_string());
                        }
                        continue;
                    } else {
                        in_desc_block = false;
                    }
                }
                if let Some(v) = line.strip_prefix("name:") {
                    let clean = unquote_yaml_scalar(v);
                    if !clean.is_empty() {
                        name = Some(clean);
                    }
                } else if let Some(v) = line.strip_prefix("description:") {
                    let v_trim = v.trim();
                    if matches!(v_trim, ">" | "|" | ">-" | "|-") {
                        in_desc_block = true;
                    } else {
                        let clean = unquote_yaml_scalar(v);
                        if !clean.is_empty() {
                            desc = Some(clean);
                        }
                    }
                }
            }
            if desc.is_none() && !desc_lines.is_empty() {
                desc = Some(desc_lines.join(" "));
            }
        }
    }

    let final_name = name.unwrap_or_else(|| fallback_name.trim().to_string());
    let final_desc = desc
        .map(|d| truncate_output(d.trim(), MAX_DESCRIPTION_CHARS))
        .unwrap_or_default();
    (final_name, final_desc)
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].trim().to_string()
    } else {
        s.to_string()
    }
}

/// Read-only progressive-disclosure tool for loading discovered `SKILL.md` files on demand.
pub struct ReadSkillTool;

impl Tool for ReadSkillTool {
    fn name(&self) -> &'static str {
        "read_skill"
    }

    fn description(&self) -> &'static str {
        "List discovered local SKILL.md capability packs (when `name` is omitted) or load the full instructions of one named skill on demand."
    }

    fn perm(&self) -> PermLevel {
        PermLevel::Read
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Exact skill name to load. Omit to list all discovered local skills with descriptions."
                }
            }
        })
    }

    fn execute(&self, args: &Value, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        if let Some(interrupted) = ctx.interruption_result("read_skill") {
            return Ok(interrupted);
        }
        let skills = discover_skills(&ctx.roots);
        let requested = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let Some(name) = requested else {
            if skills.is_empty() {
                return Ok(
                    ToolResult::ok("No local SKILL.md packs discovered.").with_summary("0 skills")
                );
            }
            let mut out = String::from("Discovered local skills:\n");
            for s in &skills {
                if s.description.is_empty() {
                    out.push_str(&format!("- {} [{}]\n", s.name, s.source));
                } else {
                    out.push_str(&format!("- {} [{}]: {}\n", s.name, s.source, s.description));
                }
            }
            return Ok(ToolResult::ok(out).with_summary(format!("{} skills", skills.len())));
        };

        let Some(skill) = find_skill_by_name(&skills, name) else {
            let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
            let avail = if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            };
            return Ok(ToolResult::err(format!(
                "Skill `{name}` not found. Available local skills: {avail}."
            )));
        };

        if let Some(interrupted) = ctx.interruption_result("read_skill") {
            return Ok(interrupted);
        }

        match load_skill_body(skill) {
            Ok(body) => Ok(ToolResult::ok(format!(
                "# Skill: {} ({})\n\n{}",
                skill.name,
                skill.path.display(),
                body
            ))
            .with_summary(skill.name.clone())),
            Err(err) => Ok(ToolResult::err(format!(
                "Failed to read skill `{}`: {err}",
                skill.name
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_frontmatter_handles_inline_quoted_and_folded_descriptions() {
        let inline = "---\nname: aside-browser\ndescription: \"Drive Aside browser via aside exec\"\n---\n# Body\n";
        assert_eq!(
            parse_skill_frontmatter(inline, "fallback"),
            (
                "aside-browser".to_string(),
                "Drive Aside browser via aside exec".to_string()
            )
        );

        let folded = "---\nname: demo\ndescription: >\n  Line one\n  line two.\n---\nBody";
        assert_eq!(
            parse_skill_frontmatter(folded, "fallback"),
            ("demo".to_string(), "Line one line two.".to_string())
        );

        let no_fm = "# Just markdown";
        assert_eq!(
            parse_skill_frontmatter(no_fm, "my-skill"),
            ("my-skill".to_string(), String::new())
        );
    }

    #[test]
    fn discover_skills_in_roots_respects_priority_and_deduplicates() {
        let base = std::env::temp_dir().join(format!(
            "utter-skills-test-{}",
            crate::harness::test_unique_id()
        ));
        let workspace_skills = base.join("workspace");
        let user_skills = base.join("user");
        std::fs::create_dir_all(workspace_skills.join("aside-browser")).unwrap();
        std::fs::create_dir_all(user_skills.join("aside-browser")).unwrap();
        std::fs::create_dir_all(user_skills.join("obsidian")).unwrap();

        std::fs::write(
            workspace_skills.join("aside-browser/SKILL.md"),
            "---\nname: aside-browser\ndescription: Workspace override\n---\nWorkspace body",
        )
        .unwrap();
        std::fs::write(
            user_skills.join("aside-browser/SKILL.md"),
            "---\nname: aside-browser\ndescription: User default\n---\nUser body",
        )
        .unwrap();
        std::fs::write(
            user_skills.join("obsidian/SKILL.md"),
            "---\nname: obsidian\ndescription: Work with Obsidian vaults\n---\nObsidian body",
        )
        .unwrap();

        let roots = vec![
            ("workspace".to_string(), workspace_skills),
            ("gemini".to_string(), user_skills),
        ];
        let found = discover_skills_in_roots(&roots);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "aside-browser");
        assert_eq!(found[0].description, "Workspace override");
        assert_eq!(found[0].source, "workspace");
        assert_eq!(found[1].name, "obsidian");

        let mentioned = match_mentioned_skills(&found, &["open up aside browser"]);
        assert_eq!(mentioned.len(), 1);
        assert_eq!(mentioned[0].name, "aside-browser");

        let not_mentioned = match_mentioned_skills(&found, &["aside from that, fix main.rs"]);
        assert!(not_mentioned.is_empty());

        // Slash menu querying (bare, prefixed, directory stem, description).
        let slash_aside = match_slash_skills(&found, "/aside");
        assert_eq!(slash_aside.len(), 1);
        assert_eq!(slash_aside[0].name, "aside-browser");

        let slash_prefixed = match_slash_skills(&found, "/skill:obs");
        assert_eq!(slash_prefixed.len(), 1);
        assert_eq!(slash_prefixed[0].name, "obsidian");

        let slash_desc = match_slash_skills(&found, "/vaults");
        assert_eq!(slash_desc.len(), 1);
        assert_eq!(slash_desc[0].name, "obsidian");

        let slash_all = match_slash_skills(&found, "/");
        assert_eq!(slash_all.len(), 2);

        // Explicit slash invocation parsing.
        let (invoked, args) =
            parse_slash_skill_invocation("/skill:aside-browser open example.com", &found).unwrap();
        assert_eq!(invoked.name, "aside-browser");
        assert_eq!(args, "open example.com");

        let (invoked_bare, args_bare) =
            parse_slash_skill_invocation("/obsidian list notes", &found).unwrap();
        assert_eq!(invoked_bare.name, "obsidian");
        assert_eq!(args_bare, "list notes");

        // Built-in slash commands are never shadowed by skill parsing.
        assert!(parse_slash_skill_invocation("/book summarize", &found).is_none());

        let _ = std::fs::remove_dir_all(base);
    }
}

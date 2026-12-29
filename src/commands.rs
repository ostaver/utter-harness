use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCommandId {
    Book,
    Goal,
    Compact,
    New,
    Export,
    Switch,
    Effort,
    Usage,
    Theme,
    Rename,
    Fork,
    Stats,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCommandKind {
    Skill,
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommandDef {
    pub id: SlashCommandId,
    pub slug: &'static str,
    pub name: &'static str,
    pub trigger: &'static str,
    pub kind: SlashCommandKind,
}

pub const SLASH_COMMANDS: &[SlashCommandDef] = &[
    SlashCommandDef {
        id: SlashCommandId::Book,
        slug: "book",
        name: "Book",
        trigger: "/book",
        kind: SlashCommandKind::Skill,
    },
    SlashCommandDef {
        id: SlashCommandId::Goal,
        slug: "goal",
        name: "Goal",
        trigger: "/goal",
        kind: SlashCommandKind::Skill,
    },
    SlashCommandDef {
        id: SlashCommandId::Switch,
        slug: "switch",
        name: "Switch Model",
        trigger: "/switch",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Effort,
        slug: "effort",
        name: "Effort",
        trigger: "/effort",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Usage,
        slug: "usage",
        name: "Usage",
        trigger: "/usage",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Compact,
        slug: "compact",
        name: "Compact",
        trigger: "/compact",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::New,
        slug: "new",
        name: "New Chat",
        trigger: "/new",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Export,
        slug: "export",
        name: "Export",
        trigger: "/export",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Theme,
        slug: "theme",
        name: "Theme",
        trigger: "/theme",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Rename,
        slug: "rename",
        name: "Rename",
        trigger: "/rename",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Fork,
        slug: "fork",
        name: "Fork",
        trigger: "/fork",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Stats,
        slug: "stats",
        name: "Stats",
        trigger: "/stats",
        kind: SlashCommandKind::Action,
    },
    SlashCommandDef {
        id: SlashCommandId::Settings,
        slug: "settings",
        name: "Settings",
        trigger: "/settings",
        kind: SlashCommandKind::Action,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSlashCommand {
    pub id: SlashCommandId,
    pub args: String,
}

pub fn match_slash_menu(value: &str) -> Option<(String, Vec<SlashCommandDef>)> {
    let trimmed = value.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }
    if trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let query = trimmed[1..].to_ascii_lowercase();
    let commands: Vec<SlashCommandDef> = SLASH_COMMANDS
        .iter()
        .copied()
        .filter(|cmd| {
            cmd.slug.starts_with(&query) || cmd.name.to_ascii_lowercase().contains(&query)
        })
        .collect();
    if commands.is_empty() {
        return None;
    }
    Some((query, commands))
}

pub fn parse_slash_command(value: &str) -> Option<ParsedSlashCommand> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?is)^/([a-z0-9_-]+)(?:\s+([\s\S]*))?$").unwrap());
    let trimmed = value.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let caps = re.captures(trimmed)?;
    let slug = caps.get(1)?.as_str().to_ascii_lowercase();
    let cmd = SLASH_COMMANDS.iter().find(|c| c.slug == slug)?;
    let args = caps
        .get(2)
        .map(|m| m.as_str().trim().to_string())
        .unwrap_or_default();
    Some(ParsedSlashCommand { id: cmd.id, args })
}

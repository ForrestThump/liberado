//! Personal Markdown skills catalog for the main agent.
//!
//! Skills are plain UTF-8 Markdown files (`*.md` or `<folder>/SKILL.md`) with lightweight
//! frontmatter (`name`, `description`, `tools`, `always`). They guide the personal assistant
//! on recurring workflows (brain dump, task breakdown, evening sweep, context recovery) and
//! suggest relevant tools. Skills are advisory only — they never grant capabilities.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Maximum bytes of combined active skill bodies injected into one turn.
pub const MAX_ACTIVE_SKILL_BYTES: usize = 4096;

/// One parsed personal skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub recommended_tools: Vec<String>,
    pub always: bool,
    pub body: String,
    pub source_path: Option<PathBuf>,
}

/// Read-only collection of personal skills loaded from local directories.
#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    entries: Vec<SkillEntry>,
}

impl SkillCatalog {
    /// Build a catalog from an explicit list of skill entries (used in tests and fixtures).
    pub fn from_entries(entries: Vec<SkillEntry>) -> Self {
        Self { entries }
    }

    /// Load skills from one or more directories. Later directories override earlier entries
    /// with the same skill name so user vault skills override shipped defaults.
    pub fn load_from_dirs(dirs: &[PathBuf]) -> Self {
        let mut by_name: BTreeMap<String, SkillEntry> = BTreeMap::new();
        for dir in dirs {
            for file in discover_skill_files(dir) {
                if let Ok(raw) = std::fs::read_to_string(&file)
                    && let Some(entry) = parse_skill_markdown(&raw, Some(file))
                {
                    by_name.insert(entry.name.clone(), entry);
                }
            }
        }
        Self {
            entries: by_name.into_values().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[SkillEntry] {
        &self.entries
    }

    pub fn find(&self, name: &str) -> Option<&SkillEntry> {
        let needle = name.trim();
        self.entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(needle))
    }

    /// Render matched skills plus a compact one-line index of remaining skills the agent can
    /// load on demand with `load_skill`.
    pub fn render_turn_context(&self, active_names: &[String]) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let mut active: Vec<&SkillEntry> = Vec::new();
        let mut inactive: Vec<&SkillEntry> = Vec::new();
        for entry in &self.entries {
            let selected = entry.always
                || active_names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&entry.name));
            if selected {
                active.push(entry);
            } else {
                inactive.push(entry);
            }
        }
        format_skill_sections(&active, &inactive, MAX_ACTIVE_SKILL_BYTES)
    }
}

fn discover_skill_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == "md") {
            paths.push(path);
        } else if path.is_dir() {
            let nested = path.join("SKILL.md");
            if nested.is_file() {
                paths.push(nested);
            }
        }
    }
    paths.sort();
    paths
}

/// Parse optional `---` frontmatter and Markdown body into a [`SkillEntry`].
pub fn parse_skill_markdown(raw: &str, source_path: Option<PathBuf>) -> Option<SkillEntry> {
    let (meta, body) = split_frontmatter(raw);
    let body = body.trim().to_string();
    if body.is_empty() {
        return None;
    }
    let mut name = fallback_name(source_path.as_deref());
    let mut description = first_prose_line(&body);
    let mut recommended_tools = Vec::new();
    let mut always = false;

    if let Some(frontmatter) = meta {
        parse_frontmatter_fields(
            frontmatter,
            &mut name,
            &mut description,
            &mut recommended_tools,
            &mut always,
        );
    }
    let name = name.trim().to_string();
    if name.is_empty() {
        return None;
    }
    Some(SkillEntry {
        name,
        description: description.trim().to_string(),
        recommended_tools,
        always,
        body,
        source_path,
    })
}

fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let Some(rest) = trimmed
        .strip_prefix("---\r\n")
        .or_else(|| trimmed.strip_prefix("---\n"))
    else {
        return (None, trimmed);
    };
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        if line.trim() == "---" {
            let meta = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return (Some(meta), body);
        }
        offset += line.len();
    }
    (None, trimmed)
}

fn parse_frontmatter_fields(
    meta: &str,
    name: &mut String,
    description: &mut String,
    tools: &mut Vec<String>,
    always: &mut bool,
) {
    let mut in_tools_list = false;
    for line in meta.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if in_tools_list && let Some(item) = trimmed.strip_prefix("- ") {
            let cleaned = strip_quotes(item.trim());
            if !cleaned.is_empty() {
                tools.push(cleaned);
            }
            continue;
        }
        in_tools_list = false;
        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let val = val.trim();
        match key.trim() {
            "name" => *name = strip_quotes(val),
            "description" => *description = strip_quotes(val),
            "always" => *always = val.eq_ignore_ascii_case("true"),
            "tools" => {
                if val.is_empty() {
                    in_tools_list = true;
                } else {
                    tools.extend(parse_inline_list(val));
                }
            }
            _ => {}
        }
    }
}

fn parse_inline_list(raw: &str) -> Vec<String> {
    let inner = raw.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .map(|part| strip_quotes(part.trim()))
        .filter(|s| !s.is_empty())
        .collect()
}

fn strip_quotes(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string()
}

fn fallback_name(path: Option<&Path>) -> String {
    let Some(path) = path else {
        return String::new();
    };
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if stem.eq_ignore_ascii_case("SKILL") {
        return path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
    }
    stem.to_string()
}

fn first_prose_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect()
}

fn format_skill_sections(
    active: &[&SkillEntry],
    inactive: &[&SkillEntry],
    max_bytes: usize,
) -> Option<String> {
    let mut out = String::new();
    if !active.is_empty() {
        out.push_str("# Active Skills\n\n");
        for skill in active {
            let block = format!("## Skill: {}\n{}\n\n", skill.name, skill.body);
            if out.len() + block.len() > max_bytes {
                break;
            }
            out.push_str(&block);
        }
    }
    if !inactive.is_empty() {
        out.push_str("Other available skills (call `load_skill` to read): ");
        let summaries: Vec<String> = inactive
            .iter()
            .map(|s| format!("{} ({})", s.name, s.description))
            .collect();
        out.push_str(&summaries.join("; "));
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_with_inline_and_multiline_tools() {
        let raw = "---\nname: brain-dump\ndescription: Turn messy thoughts into tasks\ntools: [liberado-life:life_create_task, liberado-life:life_append_daily_note]\nalways: false\n---\n\nSort each thought cleanly.";
        let skill = parse_skill_markdown(raw, None).expect("parsed skill");
        assert_eq!(skill.name, "brain-dump");
        assert_eq!(skill.description, "Turn messy thoughts into tasks");
        assert_eq!(
            skill.recommended_tools,
            vec![
                "liberado-life:life_create_task",
                "liberado-life:life_append_daily_note"
            ]
        );
        assert!(!skill.always);
        assert_eq!(skill.body, "Sort each thought cleanly.");

        let multi = "---\nname: sweep\ndescription: Evening review\ntools:\n  - liberado-life:life_list_tasks\n  - liberado-life:life_snooze_task\nalways: true\n---\nReview open items.";
        let skill2 = parse_skill_markdown(multi, None).expect("parsed multiline");
        assert_eq!(skill2.recommended_tools.len(), 2);
        assert!(skill2.always);
    }

    #[test]
    fn loads_flat_and_nested_skills_with_later_dir_override() {
        let base = tempfile::tempdir().unwrap();
        let override_dir = tempfile::tempdir().unwrap();

        std::fs::write(
            base.path().join("brain-dump.md"),
            "---\nname: brain-dump\ndescription: base\n---\nBase body",
        )
        .unwrap();
        let nested = base.path().join("evening-sweep");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(
            nested.join("SKILL.md"),
            "---\ndescription: nested skill\n---\nNested body",
        )
        .unwrap();

        std::fs::write(
            override_dir.path().join("brain-dump.md"),
            "---\nname: brain-dump\ndescription: custom\n---\nCustom body",
        )
        .unwrap();

        let catalog = SkillCatalog::load_from_dirs(&[
            base.path().to_path_buf(),
            override_dir.path().to_path_buf(),
        ]);
        assert_eq!(catalog.entries().len(), 2);
        assert_eq!(catalog.find("brain-dump").unwrap().body, "Custom body");
        assert_eq!(catalog.find("evening-sweep").unwrap().body, "Nested body");
    }

    #[test]
    fn renders_active_body_and_inactive_index() {
        let catalog = SkillCatalog::from_entries(vec![
            SkillEntry {
                name: "brain-dump".into(),
                description: "Capture thoughts".into(),
                recommended_tools: vec![],
                always: false,
                body: "Capture fast.".into(),
                source_path: None,
            },
            SkillEntry {
                name: "task-breakdown".into(),
                description: "Split big tasks".into(),
                recommended_tools: vec![],
                always: false,
                body: "Pick one 5-min step.".into(),
                source_path: None,
            },
        ]);

        let rendered = catalog
            .render_turn_context(&["brain-dump".into()])
            .expect("rendered");
        assert!(rendered.contains("## Skill: brain-dump"));
        assert!(rendered.contains("Capture fast."));
        assert!(rendered.contains("load_skill"));
        assert!(rendered.contains("task-breakdown (Split big tasks)"));
        assert!(!rendered.contains("Pick one 5-min step."));
    }
}

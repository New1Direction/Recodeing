//! Visual QA and gameplay/app testing checklist model backed by standard Markdown.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

const MAX_CHECKLIST_BYTES: u64 = 2 * 1024 * 1024;

/// Status of a single checklist verification item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecklistStatus {
    #[default]
    Pending,
    Running,
    Pass,
    Fail,
    Skip,
}

impl ChecklistStatus {
    /// Canonical snake_case string name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Skip => "skip",
        }
    }

    /// Parse status from flexible human/LLM spellings.
    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" | "todo" | "open" | "reset" | "0" => Some(Self::Pending),
            "running" | "in_progress" | "in-progress" | "wip" | "active" | "~" => {
                Some(Self::Running)
            }
            "pass" | "passed" | "done" | "ok" | "x" | "p" => Some(Self::Pass),
            "fail" | "failed" | "error" | "broken" | "!" | "f" => Some(Self::Fail),
            "skip" | "skipped" | "n/a" | "na" | "-" => Some(Self::Skip),
            _ => None,
        }
    }

    /// Markdown checkbox marker character (`[ ]`, `[~]`, `[x]`, `[!]`, `[-]`).
    pub fn marker(self) -> char {
        match self {
            Self::Pending => ' ',
            Self::Running => '~',
            Self::Pass => 'x',
            Self::Fail => '!',
            Self::Skip => '-',
        }
    }

    /// Compact terminal icon for TUI rendering.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Pending => "○",
            Self::Running => "◐",
            Self::Pass => "✓",
            Self::Fail => "✗",
            Self::Skip => "–",
        }
    }

    /// Cycle through statuses on Space press in interactive checklist navigation.
    pub fn cycle_next(self) -> Self {
        match self {
            Self::Pending => Self::Running,
            Self::Running => Self::Pass,
            Self::Pass => Self::Fail,
            Self::Fail => Self::Skip,
            Self::Skip => Self::Pending,
        }
    }
}

/// One verification item parsed from a Markdown task list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistItem {
    /// Stable 1-based item index string (`"1"`, `"2"`, ...).
    pub id: String,
    /// Enclosing `##` or `###` section header, if any.
    pub section: Option<String>,
    /// Item label text.
    pub title: String,
    /// Current status.
    pub status: ChecklistStatus,
    /// Optional single-line evidence/note stored beneath the item as `  > ...`.
    pub evidence: Option<String>,
    #[serde(skip)]
    line_index: usize,
    #[serde(skip)]
    evidence_line_index: Option<usize>,
    #[serde(skip)]
    line_indent: String,
    #[serde(skip)]
    bullet_char: char,
}

/// Aggregate progress counts for display and MCP status summaries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub running: usize,
    pub pending: usize,
    pub skipped: usize,
    pub percent_done: u8,
}

/// Parsed Markdown QA checklist with lossless round-trip updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checklist {
    pub title: String,
    pub source_path: Option<PathBuf>,
    pub items: Vec<ChecklistItem>,
    raw_lines: Vec<String>,
    trailing_newline: bool,
}

fn parse_task_line(line: &str) -> Option<(String, char, ChecklistStatus, String)> {
    let trimmed_start = line.trim_start_matches([' ', '\t']);
    let indent_len = line.len().saturating_sub(trimmed_start.len());
    let indent = line[..indent_len].to_string();

    let mut chars = trimmed_start.chars();
    let bullet = chars.next()?;
    if bullet != '-' && bullet != '*' {
        return None;
    }
    if chars.next()? != ' ' {
        return None;
    }
    let after_bullet = &trimmed_start[2..];
    if !after_bullet.starts_with('[') {
        return None;
    }
    let rest = &after_bullet[1..];
    let marker = rest.chars().next()?;
    let after_marker = &rest[marker.len_utf8()..];
    if !after_marker.starts_with("] ") && after_marker != "]" {
        return None;
    }
    let status = match marker {
        ' ' => ChecklistStatus::Pending,
        '~' => ChecklistStatus::Running,
        'x' | 'X' => ChecklistStatus::Pass,
        '!' => ChecklistStatus::Fail,
        '-' => ChecklistStatus::Skip,
        _ => return None,
    };
    let title = after_marker
        .strip_prefix(']')
        .unwrap_or("")
        .trim()
        .to_string();
    Some((indent, bullet, status, title))
}

fn parse_evidence_line(line: &str) -> Option<String> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let indent_len = line.len().saturating_sub(trimmed.len());
    if indent_len == 0 {
        return None;
    }
    let text = trimmed.strip_prefix('>')?.trim();
    Some(text.to_string())
}

fn fallback_title(source_path: Option<&Path>) -> String {
    source_path
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Checklist")
        .to_string()
}

impl Checklist {
    /// Parse Markdown text into a structured checklist, preserving non-item lines for editing.
    pub fn parse_markdown(text: &str, source_path: Option<PathBuf>) -> Self {
        let trailing_newline = text.ends_with('\n');
        let mut raw_lines: Vec<String> = text
            .lines()
            .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
            .collect();
        if text.is_empty() {
            raw_lines.clear();
        }

        let mut title: Option<String> = None;
        let mut current_section: Option<String> = None;
        let mut items: Vec<ChecklistItem> = Vec::new();
        let mut in_fence = false;

        let mut idx = 0usize;
        while idx < raw_lines.len() {
            let line = &raw_lines[idx];
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                in_fence = !in_fence;
                idx += 1;
                continue;
            }
            if in_fence {
                idx += 1;
                continue;
            }
            if let Some(h1) = trimmed.strip_prefix("# ") {
                if title.is_none() {
                    let t = h1.trim();
                    if !t.is_empty() {
                        title = Some(t.to_string());
                    }
                }
                idx += 1;
                continue;
            }
            if let Some(h2) = trimmed
                .strip_prefix("### ")
                .or_else(|| trimmed.strip_prefix("## "))
            {
                let sec = h2.trim();
                if !sec.is_empty() {
                    current_section = Some(sec.to_string());
                }
                idx += 1;
                continue;
            }

            if let Some((line_indent, bullet_char, status, item_title)) = parse_task_line(line) {
                let mut evidence = None;
                let mut evidence_line_index = None;
                if let Some(next_line) = raw_lines.get(idx + 1)
                    && let Some(ev) = parse_evidence_line(next_line)
                {
                    if !ev.is_empty() {
                        evidence = Some(ev);
                    }
                    evidence_line_index = Some(idx + 1);
                }
                let id = (items.len() + 1).to_string();
                items.push(ChecklistItem {
                    id,
                    section: current_section.clone(),
                    title: item_title,
                    status,
                    evidence,
                    line_index: idx,
                    evidence_line_index,
                    line_indent,
                    bullet_char,
                });
                if evidence_line_index.is_some() {
                    idx += 2;
                    continue;
                }
            }

            idx += 1;
        }

        Self {
            title: title.unwrap_or_else(|| fallback_title(source_path.as_deref())),
            source_path,
            items,
            raw_lines,
            trailing_newline: trailing_newline || text.is_empty(),
        }
    }

    /// Load a Markdown checklist file (bounded to 2 MiB).
    pub fn load(path: &Path) -> io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        if meta.len() > MAX_CHECKLIST_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "checklist {} exceeds {MAX_CHECKLIST_BYTES} bytes",
                    path.display()
                ),
            ));
        }
        let text = std::fs::read_to_string(path)?;
        Ok(Self::parse_markdown(&text, Some(path.to_path_buf())))
    }

    /// Render the checklist back to Markdown with updated markers and evidence lines.
    pub fn to_markdown(&self) -> String {
        if self.raw_lines.is_empty() && self.items.is_empty() {
            return String::new();
        }
        let mut out = self.raw_lines.join("\n");
        if self.trailing_newline && !out.is_empty() {
            out.push('\n');
        }
        out
    }

    /// Atomically write the updated Markdown back to [`Self::source_path`].
    pub fn save(&self) -> io::Result<()> {
        let Some(path) = &self.source_path else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "checklist has no source path to save to",
            ));
        };
        let content = self.to_markdown();
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut rand_bytes = [0u8; 4];
        let _ = getrandom::fill(&mut rand_bytes);
        let nonce: u32 = u32::from_le_bytes(rand_bytes);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("checklist.md");
        let tmp_path = parent.join(format!(
            ".{file_name}.{}.{nonce:08x}.tmp",
            std::process::id()
        ));
        std::fs::write(&tmp_path, content.as_bytes())?;
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    /// Find an item index by exact `"id"`, `"#<id>"`, or unique case-insensitive substring match.
    pub fn resolve_index(&self, id_or_query: &str) -> Result<usize, String> {
        let query = id_or_query.trim();
        if query.is_empty() {
            return Err("checklist item id or query cannot be empty".to_string());
        }
        let stripped = query.strip_prefix('#').unwrap_or(query);
        if let Some(pos) = self.items.iter().position(|item| item.id == stripped) {
            return Ok(pos);
        }
        let lower = query.to_ascii_lowercase();
        let matches: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.title.to_ascii_lowercase().contains(&lower))
            .map(|(i, _)| i)
            .collect();
        match matches.as_slice() {
            [only] => Ok(*only),
            [] => Err(format!("no checklist item matches `{query}`")),
            many => {
                let ids: Vec<&str> = many.iter().map(|&i| self.items[i].id.as_str()).collect();
                Err(format!(
                    "query `{query}` matches multiple checklist items (#{})",
                    ids.join(", #")
                ))
            }
        }
    }

    /// Update an item's status (and optionally replace/insert its single-line evidence quote).
    pub fn set_status(
        &mut self,
        id_or_query: &str,
        status: ChecklistStatus,
        evidence: Option<String>,
    ) -> Result<ChecklistItem, String> {
        let idx = self.resolve_index(id_or_query)?;
        let line_index = self.items[idx].line_index;
        let line_indent = self.items[idx].line_indent.clone();
        let bullet_char = self.items[idx].bullet_char;
        let title = self.items[idx].title.clone();

        if let Some(slot) = self.raw_lines.get_mut(line_index) {
            *slot = format!("{line_indent}{bullet_char} [{}] {title}", status.marker());
        }
        self.items[idx].status = status;

        if let Some(raw_evidence) = evidence {
            let sanitized = raw_evidence
                .replace(['\r', '\n'], " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !sanitized.is_empty() {
                let rendered_evidence = format!("{line_indent}  > {sanitized}");
                if let Some(ev_idx) = self.items[idx].evidence_line_index {
                    if let Some(slot) = self.raw_lines.get_mut(ev_idx) {
                        *slot = rendered_evidence;
                    }
                } else {
                    let insert_at = line_index + 1;
                    self.raw_lines.insert(insert_at, rendered_evidence);
                    self.items[idx].evidence_line_index = Some(insert_at);
                    for later in self.items.iter_mut().skip(idx + 1) {
                        later.line_index += 1;
                        if let Some(ev) = &mut later.evidence_line_index {
                            *ev += 1;
                        }
                    }
                }
                self.items[idx].evidence = Some(sanitized);
            }
        }

        Ok(self.items[idx].clone())
    }

    /// Aggregate item counts and completion percentage (`pass + skip` over `total`).
    pub fn summary(&self) -> ChecklistSummary {
        let total = self.items.len();
        let mut passed = 0usize;
        let mut failed = 0usize;
        let mut running = 0usize;
        let mut pending = 0usize;
        let mut skipped = 0usize;
        for item in &self.items {
            match item.status {
                ChecklistStatus::Pass => passed += 1,
                ChecklistStatus::Fail => failed += 1,
                ChecklistStatus::Running => running += 1,
                ChecklistStatus::Pending => pending += 1,
                ChecklistStatus::Skip => skipped += 1,
            }
        }
        let completed = passed + skipped;
        let percent_done = completed
            .saturating_mul(100)
            .checked_div(total)
            .unwrap_or(0)
            .min(100) as u8;
        ChecklistSummary {
            total,
            passed,
            failed,
            running,
            pending,
            skipped,
            percent_done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# Gameplay & Visual QA

Intro notes preserved verbatim.

## Spawn & Camera
- [ ] Frame rate stays >= 60fps at spawn
- [~] Lighting matches reference screenshot
  > Comparing chunk brightness
- [x] Inventory key opens panel

## Agent Pathing
* [!] Villager trade room reachable
* [-] Water shader reflection (skipped on software GL)

Trailing footer note.
";

    #[test]
    fn parses_all_statuses_sections_and_evidence() {
        let cl = Checklist::parse_markdown(SAMPLE, None);
        assert_eq!(cl.title, "Gameplay & Visual QA");
        assert_eq!(cl.items.len(), 5);

        assert_eq!(cl.items[0].id, "1");
        assert_eq!(cl.items[0].section.as_deref(), Some("Spawn & Camera"));
        assert_eq!(cl.items[0].status, ChecklistStatus::Pending);
        assert_eq!(cl.items[0].evidence, None);

        assert_eq!(cl.items[1].id, "2");
        assert_eq!(cl.items[1].status, ChecklistStatus::Running);
        assert_eq!(
            cl.items[1].evidence.as_deref(),
            Some("Comparing chunk brightness")
        );

        assert_eq!(cl.items[2].status, ChecklistStatus::Pass);
        assert_eq!(cl.items[3].section.as_deref(), Some("Agent Pathing"));
        assert_eq!(cl.items[3].status, ChecklistStatus::Fail);
        assert_eq!(cl.items[4].status, ChecklistStatus::Skip);

        let sum = cl.summary();
        assert_eq!(sum.total, 5);
        assert_eq!(sum.passed, 1);
        assert_eq!(sum.failed, 1);
        assert_eq!(sum.running, 1);
        assert_eq!(sum.pending, 1);
        assert_eq!(sum.skipped, 1);
        assert_eq!(sum.percent_done, 40);
    }

    #[test]
    fn updating_multiple_items_preserves_prose_and_adjusts_offsets() {
        let mut cl = Checklist::parse_markdown(SAMPLE, None);
        // Insert new evidence under item #1, then update #2 and #4 afterwards.
        let u1 = cl
            .set_status("1", ChecklistStatus::Pass, Some("62.4 fps avg".into()))
            .unwrap();
        assert_eq!(u1.status, ChecklistStatus::Pass);

        let u4 = cl
            .set_status(
                "Villager",
                ChecklistStatus::Pass,
                Some("Doorway cleared".into()),
            )
            .unwrap();
        assert_eq!(u4.id, "4");

        let rendered = cl.to_markdown();
        assert!(rendered.contains("Intro notes preserved verbatim."));
        assert!(rendered.contains("- [x] Frame rate stays >= 60fps at spawn\n  > 62.4 fps avg"));
        assert!(rendered.contains("* [x] Villager trade room reachable\n  > Doorway cleared"));
        assert!(rendered.contains("Trailing footer note."));
    }

    #[test]
    fn save_and_reload_roundtrips_cleanly() {
        let dir = std::env::temp_dir().join(format!("recode-cl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("qa.md");
        std::fs::write(&path, SAMPLE).unwrap();

        let mut cl = Checklist::load(&path).unwrap();
        cl.set_status("#2", ChecklistStatus::Pass, Some("delta < 1%".into()))
            .unwrap();
        cl.save().unwrap();

        let reloaded = Checklist::load(&path).unwrap();
        assert_eq!(reloaded.items[1].status, ChecklistStatus::Pass);
        assert_eq!(reloaded.items[1].evidence.as_deref(), Some("delta < 1%"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Headless TUI snapshot, find, cell inspection, and interaction engine for MCP & tests.

use crate::render::{LayoutGeometry, compute_layout, draw};
use crate::sanitize::redact_and_sanitize;
use crate::state::{AppState, EntryKind, PaneFocus, ToolStatus, UiAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use recode_core::checklist::{Checklist, ChecklistStatus, ChecklistSummary};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RectInfo {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl RectInfo {
    fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x
            && x < self.x.saturating_add(self.width)
            && y >= self.y
            && y < self.y.saturating_add(self.height)
    }
}

impl From<ratatui::layout::Rect> for RectInfo {
    fn from(r: ratatui::layout::Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentRef {
    pub name: String,
    pub kind: String,
    pub bounds: RectInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotChecklistItem {
    pub id: String,
    pub section: Option<String>,
    pub title: String,
    pub status: ChecklistStatus,
    pub evidence: Option<String>,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotChecklist {
    pub title: String,
    pub path: Option<String>,
    pub summary: ChecklistSummary,
    pub items: Vec<SnapshotChecklistItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotModal {
    pub title: String,
    pub options: Vec<String>,
    pub selected: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuiSnapshot {
    pub width: u16,
    pub height: u16,
    pub focus: PaneFocus,
    pub running: bool,
    pub mode: String,
    pub model: String,
    pub theme: String,
    pub input: String,
    pub cursor: usize,
    pub screen: Vec<String>,
    pub components: Vec<ComponentRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checklist: Option<SnapshotChecklist>,
    pub recent_entries: Vec<SnapshotEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modal: Option<SnapshotModal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellInfo {
    pub x: u16,
    pub y: u16,
    pub symbol: String,
    pub fg: String,
    pub bg: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TuiAction {
    Press {
        key: String,
    },
    Type {
        text: String,
    },
    Click {
        x: u16,
        y: u16,
    },
    Wheel {
        direction: String,
        lines: Option<u16>,
    },
    Focus {
        pane: PaneFocus,
    },
    SetChecklistStatus {
        id: String,
        status: ChecklistStatus,
        evidence: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuiActResult {
    pub actions: Vec<String>,
    pub snapshot: TuiSnapshot,
}

fn render_to_buffer(
    state: &AppState,
    width: u16,
    height: u16,
) -> (ratatui::buffer::Buffer, LayoutGeometry) {
    let w = width.clamp(20, 400);
    let h = height.clamp(6, 200);
    let backend = TestBackend::new(w, h);
    let area = ratatui::layout::Rect::new(0, 0, w, h);
    let geom = compute_layout(area, state);
    let Ok(mut terminal) = Terminal::new(backend);
    let _ = terminal.draw(|frame| draw(frame, state));
    let buf = terminal.backend().buffer().clone();
    (buf, geom)
}

fn buffer_screen_lines(buf: &ratatui::buffer::Buffer) -> Vec<String> {
    let area = buf.area;
    let mut lines = Vec::with_capacity(usize::from(area.height));
    for y in 0..area.height {
        let mut row = String::with_capacity(usize::from(area.width));
        for x in 0..area.width {
            if let Some(cell) = buf.cell((x, y)) {
                row.push_str(cell.symbol());
            } else {
                row.push(' ');
            }
        }
        lines.push(row.trim_end().to_string());
    }
    lines
}

/// Render `state` cleanly into ANSI-free screen lines, structured component bounds, and checklist state.
pub fn build_snapshot(state: &AppState, width: u16, height: u16) -> TuiSnapshot {
    let (buf, geom) = render_to_buffer(state, width, height);
    let screen = buffer_screen_lines(&buf);

    let mut components = vec![ComponentRef {
        name: "StatusBar".into(),
        kind: "status_bar".into(),
        bounds: geom.status.into(),
        label: Some(screen.first().cloned().unwrap_or_default()),
        status: Some(
            if state.status.running {
                "running"
            } else {
                "idle"
            }
            .into(),
        ),
        actions: vec![],
    }];

    if let Some(cl_rect) = geom.checklist {
        components.push(ComponentRef {
            name: "ChecklistPane".into(),
            kind: "checklist_pane".into(),
            bounds: cl_rect.into(),
            label: state.checklist.as_ref().map(|c| c.title.clone()),
            status: Some(
                if state.focus == PaneFocus::Checklist {
                    "focused"
                } else {
                    "unfocused"
                }
                .into(),
            ),
            actions: vec!["focus".into(), "click".into(), "press".into()],
        });
    }

    for (id, row_rect) in &geom.checklist_rows {
        let item_meta = state
            .checklist
            .as_ref()
            .and_then(|cl| cl.items.iter().find(|it| it.id == *id));
        components.push(ComponentRef {
            name: format!("ChecklistItem:{id}"),
            kind: "checklist_item".into(),
            bounds: (*row_rect).into(),
            label: item_meta.map(|it| it.title.clone()),
            status: item_meta.map(|it| it.status.as_str().to_string()),
            actions: vec!["click".into(), "set_checklist_status".into()],
        });
    }

    components.push(ComponentRef {
        name: "TranscriptPane".into(),
        kind: "transcript".into(),
        bounds: geom.transcript.into(),
        label: None,
        status: None,
        actions: vec!["wheel".into(), "click".into()],
    });

    components.push(ComponentRef {
        name: "InputBox".into(),
        kind: "input".into(),
        bounds: geom.input.into(),
        label: Some(redact_and_sanitize(&state.input)),
        status: Some(
            if state.focus == PaneFocus::Agent {
                "focused"
            } else {
                "unfocused"
            }
            .into(),
        ),
        actions: vec!["type".into(), "press".into(), "click".into()],
    });

    if let Some(modal_rect) = geom.modal {
        components.push(ComponentRef {
            name: "ModalPrompt".into(),
            kind: "modal".into(),
            bounds: modal_rect.into(),
            label: state.modal.as_ref().map(|m| m.question.title.clone()),
            status: Some("open".into()),
            actions: vec!["press".into()],
        });
    }

    let checklist = state.checklist.as_ref().map(|cl| SnapshotChecklist {
        title: cl.title.clone(),
        path: cl.source_path.as_ref().map(|p| p.display().to_string()),
        summary: cl.summary(),
        items: cl
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| SnapshotChecklistItem {
                id: item.id.clone(),
                section: item.section.clone(),
                title: item.title.clone(),
                status: item.status,
                evidence: item.evidence.clone(),
                selected: i == state.checklist_selected,
            })
            .collect(),
    });

    let start_entry = state.entries.len().saturating_sub(12);
    let recent_entries = state.entries[start_entry..]
        .iter()
        .map(|entry| {
            let kind = match &entry.kind {
                EntryKind::User => "user".into(),
                EntryKind::Thinking => "thinking".into(),
                EntryKind::Assistant => "assistant".into(),
                EntryKind::Notice { is_error } => {
                    if *is_error {
                        "notice_error".into()
                    } else {
                        "notice".into()
                    }
                }
                EntryKind::Meter => "meter".into(),
                EntryKind::ToolCall { name, status, .. } => {
                    let st = match status {
                        ToolStatus::Running => "running",
                        ToolStatus::Done => "done",
                        ToolStatus::Error => "error",
                    };
                    format!("tool:{name}:{st}")
                }
            };
            SnapshotEntry {
                kind,
                text: entry.text.clone(),
            }
        })
        .collect();

    let modal = state.modal.as_ref().map(|m| SnapshotModal {
        title: m.question.title.clone(),
        options: m.question.options.clone(),
        selected: m.selected,
    });

    TuiSnapshot {
        width: buf.area.width,
        height: buf.area.height,
        focus: state.focus,
        running: state.status.running,
        mode: state.status.mode.clone(),
        model: state.status.model.clone(),
        theme: state.theme.id.clone(),
        input: redact_and_sanitize(&state.input),
        cursor: state.cursor,
        screen,
        components,
        checklist,
        recent_entries,
        modal,
    }
}

/// Find `(x, y)` screen cell coordinates where `needle` appears on the rendered screen.
pub fn find_in_snapshot(
    state: &AppState,
    width: u16,
    height: u16,
    needle: &str,
) -> Vec<(u16, u16)> {
    if needle.is_empty() {
        return Vec::new();
    }
    let (buf, _) = render_to_buffer(state, width, height);
    let screen = buffer_screen_lines(&buf);
    let mut hits = Vec::new();
    for (row_idx, line) in screen.iter().enumerate() {
        let mut search_from = 0usize;
        while let Some(byte_off) = line[search_from..].find(needle) {
            let char_col = line[..search_from + byte_off].chars().count();
            hits.push((char_col as u16, row_idx as u16));
            search_from += byte_off + needle.len();
        }
    }
    hits
}

/// Inspect a single rendered cell `(x, y)`.
pub fn cell_in_snapshot(
    state: &AppState,
    width: u16,
    height: u16,
    x: u16,
    y: u16,
) -> Option<CellInfo> {
    let (buf, _) = render_to_buffer(state, width, height);
    if x >= buf.area.width || y >= buf.area.height {
        return None;
    }
    let cell = buf.cell((x, y))?;
    Some(CellInfo {
        x,
        y,
        symbol: cell.symbol().to_string(),
        fg: format!("{:?}", cell.fg),
        bg: format!("{:?}", cell.bg),
    })
}

/// Parse key names like `"enter"`, `"tab"`, `"shift+tab"`, `"ctrl+b"`, `"down"`, `"x"`, `"space"`.
pub fn parse_key_event(raw: &str) -> Result<KeyEvent, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("key specification cannot be empty".into());
    }
    let parts: Vec<&str> = trimmed.split('+').collect();
    if parts.len() > 1 {
        let mut mods = KeyModifiers::NONE;
        for modifier in &parts[..parts.len() - 1] {
            match modifier.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= KeyModifiers::CONTROL,
                "shift" => mods |= KeyModifiers::SHIFT,
                "alt" | "meta" => mods |= KeyModifiers::ALT,
                other => return Err(format!("unknown key modifier `{other}`")),
            }
        }
        let key_token = parts[parts.len() - 1].trim();
        let code = parse_single_key(key_token)?;
        let code = if mods.contains(KeyModifiers::SHIFT) && code == KeyCode::Tab {
            KeyCode::BackTab
        } else {
            code
        };
        return Ok(KeyEvent::new(code, mods));
    }

    let code = parse_single_key(trimmed)?;
    let mods = if code == KeyCode::BackTab {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    Ok(KeyEvent::new(code, mods))
}

fn parse_single_key(token: &str) -> Result<KeyCode, String> {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "enter" | "return" => Ok(KeyCode::Enter),
        "esc" | "escape" => Ok(KeyCode::Esc),
        "tab" => Ok(KeyCode::Tab),
        "backtab" => Ok(KeyCode::BackTab),
        "backspace" => Ok(KeyCode::Backspace),
        "del" | "delete" => Ok(KeyCode::Delete),
        "up" => Ok(KeyCode::Up),
        "down" => Ok(KeyCode::Down),
        "left" => Ok(KeyCode::Left),
        "right" => Ok(KeyCode::Right),
        "home" => Ok(KeyCode::Home),
        "end" => Ok(KeyCode::End),
        "pageup" | "pgup" => Ok(KeyCode::PageUp),
        "pagedown" | "pgdown" => Ok(KeyCode::PageDown),
        "space" => Ok(KeyCode::Char(' ')),
        _ => {
            let mut chars = token.chars();
            let Some(ch) = chars.next() else {
                return Err("empty key name".into());
            };
            if chars.next().is_some() {
                return Err(format!("unknown key `{token}`"));
            }
            Ok(KeyCode::Char(ch))
        }
    }
}

fn describe_ui_action(action: &UiAction) -> &'static str {
    match action {
        UiAction::None => "none",
        UiAction::SubmitPrompt(_) => "submit_prompt",
        UiAction::SwitchModel(_) => "switch_model",
        UiAction::OpenResumePicker => "open_resume_picker",
        UiAction::ResumeTake(_) => "resume_take",
        UiAction::SetEffort(_) => "set_effort",
        UiAction::SetAccess(_) => "set_access",
        UiAction::SetUntil(_) => "set_until",
        UiAction::TeleportWeb => "teleport_web",
        UiAction::UndoTurn(_) => "undo_turn",
        UiAction::RedoTurn => "redo_turn",
        UiAction::Handoff(_) => "handoff",
        UiAction::Side(_) => "side",
        UiAction::Mcp(_) => "mcp",
        UiAction::Sandbox(_) => "sandbox",
        UiAction::InlineShell(_) => "inline_shell",
        UiAction::LoadChecklist(_) => "load_checklist",
        UiAction::SaveChecklist => "save_checklist",
        UiAction::CopyClipboard { .. } => "copy_clipboard",
        UiAction::OpenRewindPicker => "open_rewind_picker",
        UiAction::Rewind(_) => "rewind",
        UiAction::CancelTurn => "cancel_turn",
        UiAction::AnswerModal(_) => "answer_modal",
        UiAction::Quit => "quit",
    }
}

/// Apply one programmatic interaction action to `state` and return triggered action notes + last `UiAction`.
pub fn apply_tui_action(
    state: &mut AppState,
    width: u16,
    height: u16,
    action: TuiAction,
) -> Result<(Vec<String>, UiAction), String> {
    let mut notes = Vec::new();
    let mut last_ui_action = UiAction::None;

    match action {
        TuiAction::Press { key } => {
            let ev = parse_key_event(&key)?;
            last_ui_action = state.handle_key(ev);
            notes.push(format!(
                "press:{key}:{}",
                describe_ui_action(&last_ui_action)
            ));
        }
        TuiAction::Type { text } => {
            if state.focus == PaneFocus::Checklist {
                state.focus = PaneFocus::Agent;
            }
            for ch in text.chars() {
                if !ch.is_control() {
                    let act =
                        state.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
                    if !matches!(act, UiAction::None) {
                        last_ui_action = act;
                    }
                }
            }
            notes.push(format!("type:{}chars", text.chars().count()));
        }
        TuiAction::Click { x, y } => {
            let area = ratatui::layout::Rect::new(0, 0, width.clamp(20, 400), height.clamp(6, 200));
            let geom = compute_layout(area, state);
            if let Some((item_id, _)) = geom
                .checklist_rows
                .iter()
                .find(|(_, rect)| RectInfo::from(*rect).contains(x, y))
            {
                if let Some(cl) = &state.checklist
                    && let Some(pos) = cl.items.iter().position(|it| it.id == *item_id)
                {
                    state.checklist_selected = pos;
                }
                state.focus = PaneFocus::Checklist;
                notes.push(format!("click:checklist_item:{item_id}"));
            } else if geom
                .checklist
                .is_some_and(|rect| RectInfo::from(rect).contains(x, y))
            {
                state.focus = PaneFocus::Checklist;
                notes.push("click:checklist_pane".into());
            } else if RectInfo::from(geom.input).contains(x, y)
                || RectInfo::from(geom.transcript).contains(x, y)
            {
                state.focus = PaneFocus::Agent;
                notes.push("click:agent_pane".into());
            } else {
                notes.push(format!("click:{x},{y}"));
            }
        }
        TuiAction::Wheel { direction, lines } => {
            let delta = lines.unwrap_or(3);
            match direction.trim().to_ascii_lowercase().as_str() {
                "up" => {
                    state.scroll_from_bottom = state.scroll_from_bottom.saturating_add(delta);
                }
                "down" => {
                    state.scroll_from_bottom = state.scroll_from_bottom.saturating_sub(delta);
                }
                other => return Err(format!("unknown wheel direction `{other}`; use up or down")),
            }
            notes.push(format!("wheel:{direction}:{delta}"));
        }
        TuiAction::Focus { pane } => {
            if pane == PaneFocus::Checklist && (state.checklist.is_none() || !state.show_checklist)
            {
                return Err("cannot focus checklist pane when no checklist is visible".into());
            }
            state.focus = pane;
            notes.push(format!("focus:{pane:?}"));
        }
        TuiAction::SetChecklistStatus {
            id,
            status,
            evidence,
        } => {
            let clean_ev = evidence
                .as_deref()
                .map(redact_and_sanitize)
                .filter(|s| !s.is_empty());
            let Some(cl) = &mut state.checklist else {
                return Err("no checklist loaded in this session".into());
            };
            let item = cl.set_status(&id, status, clean_ev)?;
            if let Some(pos) = cl.items.iter().position(|it| it.id == item.id) {
                state.checklist_selected = pos;
            }
            state.show_checklist = true;
            cl.save()
                .map_err(|err| format!("failed to persist checklist: {err}"))?;
            last_ui_action = UiAction::SaveChecklist;
            notes.push(format!("checklist:{}:{}", item.id, item.status.as_str()));
        }
    }

    Ok((notes, last_ui_action))
}

/// Self-contained headless TUI controller used by `recode mcp serve` and tests.
pub struct HeadlessTui {
    pub state: AppState,
    pub width: u16,
    pub height: u16,
}

impl HeadlessTui {
    pub fn new(state: AppState, width: u16, height: u16) -> Self {
        Self {
            state,
            width: width.clamp(20, 400),
            height: height.clamp(6, 200),
        }
    }

    pub fn load_checklist(&mut self, path: &Path) -> Result<(), String> {
        let cl = Checklist::load(path)
            .map_err(|err| format!("cannot load checklist {}: {err}", path.display()))?;
        self.state.set_checklist(Some(cl));
        Ok(())
    }

    pub fn snapshot(&self) -> TuiSnapshot {
        build_snapshot(&self.state, self.width, self.height)
    }

    pub fn find(&self, text: &str) -> Vec<(u16, u16)> {
        find_in_snapshot(&self.state, self.width, self.height, text)
    }

    pub fn cell(&self, x: u16, y: u16) -> Option<CellInfo> {
        cell_in_snapshot(&self.state, self.width, self.height, x, y)
    }

    pub fn act(&mut self, steps: Vec<TuiAction>) -> Result<TuiActResult, String> {
        let mut actions = Vec::new();
        for step in steps {
            let (mut notes, ui_action) =
                apply_tui_action(&mut self.state, self.width, self.height, step)?;
            if matches!(ui_action, UiAction::SaveChecklist)
                && let Some(cl) = &self.state.checklist
                && cl.source_path.is_some()
            {
                cl.save()
                    .map_err(|err| format!("failed to save checklist: {err}"))?;
            }
            actions.append(&mut notes);
        }
        Ok(TuiActResult {
            actions,
            snapshot: self.snapshot(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::StatusInfo;

    fn test_state() -> AppState {
        AppState::new(
            StatusInfo {
                model: "claude-sonnet-5-5".into(),
                provider: "anthropic".into(),
                mode: "smart".into(),
                gate_mode: "ask".into(),
                take_id: "tk_01".into(),
                context_used: None,
                context_window: None,
                total_input_tokens: 0,
                total_output_tokens: 0,
                running: false,
                show_thinking: false,
                spinner_tick: 0,
                project: None,
                booth: None,
                network: None,
                unplugged: false,
            },
            Vec::new(),
        )
    }

    #[test]
    fn split_screen_snapshot_find_click_and_act_roundtrip() {
        let dir = std::env::temp_dir().join(format!("recode-headless-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cl_path = dir.join("qa.md");
        std::fs::write(
            &cl_path,
            "# Visual QA\n## World\n- [ ] Spawn chunk renders\n- [ ] Villager room door opens\n",
        )
        .unwrap();

        let mut tui = HeadlessTui::new(test_state(), 110, 30);
        tui.load_checklist(&cl_path).unwrap();

        let snap = tui.snapshot();
        assert!(snap.screen.iter().any(|l| l.contains("QA: Visual QA")));
        assert!(
            snap.screen
                .iter()
                .any(|l| l.contains("Spawn chunk renders"))
        );
        assert!(snap.components.iter().any(|c| c.name == "ChecklistPane"));
        assert!(snap.components.iter().any(|c| c.name == "ChecklistItem:2"));

        let hits = tui.find("Villager room");
        assert!(!hits.is_empty(), "{:?}", snap.screen);
        let (hx, hy) = hits[0];
        let cell = tui.cell(hx, hy).unwrap();
        assert_eq!(cell.symbol, "V");

        // Click on item #2 and press 'x' to mark pass.
        let res = tui
            .act(vec![
                TuiAction::Click { x: hx, y: hy },
                TuiAction::Press { key: "x".into() },
            ])
            .unwrap();
        assert_eq!(res.snapshot.focus, PaneFocus::Checklist);
        assert_eq!(
            res.snapshot.checklist.as_ref().unwrap().items[1].status,
            ChecklistStatus::Pass
        );

        // Programmatic checklist update persists cleanly to Markdown.
        let res2 = tui
            .act(vec![
                TuiAction::SetChecklistStatus {
                    id: "1".into(),
                    status: ChecklistStatus::Fail,
                    evidence: Some("chunk missing west corner".into()),
                },
                TuiAction::Focus {
                    pane: PaneFocus::Agent,
                },
                TuiAction::Type {
                    text: "/status".into(),
                },
            ])
            .unwrap();
        assert_eq!(res2.snapshot.input, "/status");
        let saved = std::fs::read_to_string(&cl_path).unwrap();
        assert!(saved.contains("- [!] Spawn chunk renders"));
        assert!(saved.contains("chunk missing west corner"));
        assert!(saved.contains("- [x] Villager room door opens"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

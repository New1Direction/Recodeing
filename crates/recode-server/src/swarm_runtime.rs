//! Multi-agent Swarm runtime: coordinator + dynamic worker roster, shared public board with
//! reactive `@mention` wakeups, optional Git worktree isolation, live tool streaming, task groups,
//! capture timeline, and JSON persistence under `<data_dir>/swarms/`.

use crate::Shared;
use crate::stop_signal::StopSignal;
use crate::worktree_commit::Refused;
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

mod actions;
mod add_members;
mod board;
mod demo;
mod disk;
mod model_choice;
mod tasks_and_captures;
mod worker_process;
mod worker_turn;
mod worktrees;

use board::{
    avatar_seed_for, bounded_str, default_title_from_goal, format_summary, random_hex,
    summarize_text,
};
pub(crate) use board::{compute_task_counts, now_ms};
use demo::build_demo_swarm;
use disk::{delete_swarm_from_disk, load_swarms_from_disk, save_swarm_to_disk};
use model_choice::{current_routing_model, resolve_model_provider};
use worktrees::{refuse_to_lose, remove_worker_worktree};

pub(crate) const MAX_SWARMS: usize = 32;
pub(crate) const MAX_MEMBERS: usize = 16;
pub(crate) const MAX_POSTS: usize = 500;
pub(crate) const MAX_TRANSCRIPT_TURNS: usize = 60;
pub(crate) const MAX_CAPTURES: usize = 48;
pub(crate) const MAX_AUTO_WAKE_HOPS: u32 = 30;
const WORKER_TURN_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_DIFF_BYTES: usize = 64 * 1024;
const MAX_SUMMARY_CHARS: usize = 280;
const MAX_STDERR_TAIL_BYTES: usize = 4096;
const MAX_LIVE_STREAM_BYTES: usize = 4096;
const MERGE_CHECK_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmStatus {
    Running,
    Idle,
    Done,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceMode {
    #[default]
    Inherit,
    Share,
    Branch,
}

impl WorkspaceMode {
    pub(crate) fn from_str_opt(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("share") => Self::Share,
            Some("branch") => Self::Branch,
            _ => Self::Inherit,
        }
    }

    pub(crate) fn is_isolated(self) -> bool {
        matches!(self, Self::Share | Self::Branch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MemberState {
    Working,
    Waiting,
    Done,
    Stopped,
    Killed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PostKind {
    Brief,
    Post,
    Done,
    Status,
    System,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MemberTurn {
    pub(crate) role: String,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) tools: Vec<String>,
    pub(crate) timestamp_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SwarmMember {
    pub(crate) name: String,
    pub(crate) role: String,
    pub(crate) avatar_seed: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider: Option<String>,
    pub(crate) model: String,
    pub(crate) workspace: WorkspaceMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) branch: Option<String>,
    pub(crate) state: MemberState,
    pub(crate) brief: String,
    pub(crate) current_activity: String,
    #[serde(default)]
    pub(crate) live_stream: String,
    pub(crate) last_summary: String,
    /// Said when the member's worker may do less than the level allowed when its turn was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) access_note: Option<String>,
    pub(crate) post_count: u32,
    pub(crate) created_at_ms: u64,
    pub(crate) updated_at_ms: u64,
    #[serde(default)]
    pub(crate) transcript: Vec<MemberTurn>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct BoardPost {
    pub(crate) seq: u64,
    pub(crate) author: String,
    #[serde(default)]
    pub(crate) mentions: Vec<String>,
    pub(crate) body: String,
    pub(crate) kind: PostKind,
    #[serde(default)]
    pub(crate) waiting_on: Vec<String>,
    pub(crate) created_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TaskItem {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TaskGroup {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) items: Vec<TaskItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SwarmCapture {
    pub(crate) id: String,
    pub(crate) caption: String,
    pub(crate) run_label: String,
    pub(crate) path: String,
    pub(crate) created_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SwarmRecord {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) goal: String,
    pub(crate) project: String,
    pub(crate) status: SwarmStatus,
    pub(crate) created_at_ms: u64,
    pub(crate) updated_at_ms: u64,
    pub(crate) next_seq: u64,
    pub(crate) auto_wake_hops: u32,
    #[serde(default)]
    pub(crate) members: Vec<SwarmMember>,
    #[serde(default)]
    pub(crate) posts: Vec<BoardPost>,
    #[serde(default)]
    pub(crate) groups: Vec<TaskGroup>,
    #[serde(default)]
    pub(crate) captures: Vec<SwarmCapture>,
    #[serde(default)]
    pub(crate) unread_cursors: HashMap<String, u64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SwarmSummary {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) status: SwarmStatus,
    pub(crate) member_count: usize,
    pub(crate) working_count: usize,
    pub(crate) post_count: usize,
    pub(crate) tasks_done: usize,
    pub(crate) tasks_total: usize,
    pub(crate) created_at_ms: u64,
    pub(crate) updated_at_ms: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct SwarmNotify {
    pub(crate) swarm_id: String,
    pub(crate) seq: u64,
}

pub(crate) struct SwarmManager {
    swarms: Mutex<BTreeMap<String, SwarmRecord>>,
    active_id: Mutex<Option<String>>,
    controls: Mutex<HashMap<(String, String), Arc<StopSignal>>>,
    events: broadcast::Sender<SwarmNotify>,
    loaded: AtomicBool,
}

impl Default for SwarmManager {
    fn default() -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            swarms: Mutex::new(BTreeMap::new()),
            active_id: Mutex::new(None),
            controls: Mutex::new(HashMap::new()),
            events,
            loaded: AtomicBool::new(false),
        }
    }
}

impl SwarmManager {
    fn ensure_loaded(&self, data_dir: Option<&Path>) {
        if self.loaded.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(dir) = data_dir else {
            return;
        };
        let loaded = load_swarms_from_disk(dir);
        if let Ok(mut guard) = self.swarms.lock() {
            for record in loaded {
                guard.entry(record.id.clone()).or_insert(record);
            }
            if let Ok(mut active) = self.active_id.lock()
                && active.is_none()
            {
                *active = guard
                    .values()
                    .max_by_key(|r| r.updated_at_ms)
                    .map(|r| r.id.clone());
            }
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<SwarmNotify> {
        self.events.subscribe()
    }

    fn emit(&self, swarm_id: &str, seq: u64) {
        let _ = self.events.send(SwarmNotify {
            swarm_id: swarm_id.to_string(),
            seq,
        });
    }

    pub(crate) fn cancel_all(&self) {
        if let Ok(mut ctrls) = self.controls.lock() {
            for (_, stop) in ctrls.drain() {
                stop.stop();
            }
        }
    }

    pub(crate) fn list_summaries(
        &self,
        state: &Shared,
        current: bool,
    ) -> (Option<String>, Vec<SwarmSummary>) {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        self.ensure_loaded(data_dir.as_deref());
        let active = self.active_id.lock().ok().and_then(|g| g.clone());
        let project = state.current_project();
        let mut items: Vec<SwarmSummary> = self
            .swarms
            .lock()
            .map(|g| {
                g.values()
                    .filter(|s| !current || Path::new(&s.project) == project)
                    .map(format_summary)
                    .collect()
            })
            .unwrap_or_default();
        items.sort_by_key(|b| std::cmp::Reverse(b.updated_at_ms));
        (active.filter(|id| items.iter().any(|s| s.id == *id)), items)
    }

    pub(crate) fn resolve_swarm_id(&self, state: &Shared, requested: &str) -> Option<String> {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        self.ensure_loaded(data_dir.as_deref());
        let trimmed = requested.trim();
        if !trimmed.is_empty() && trimmed != "active" && trimmed != "current" {
            let exists = self
                .swarms
                .lock()
                .map(|g| g.contains_key(trimmed))
                .unwrap_or(false);
            if exists {
                return Some(trimmed.to_string());
            }
            return None;
        }
        if let Ok(active) = self.active_id.lock()
            && let Some(id) = active.as_ref()
        {
            return Some(id.clone());
        }
        self.swarms.lock().ok().and_then(|g| {
            g.values()
                .max_by_key(|r| r.updated_at_ms)
                .map(|r| r.id.clone())
        })
    }

    pub(crate) fn get_swarm(&self, state: &Shared, id: &str) -> Option<SwarmRecord> {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        self.ensure_loaded(data_dir.as_deref());
        self.swarms.lock().ok().and_then(|g| g.get(id).cloned())
    }

    pub(crate) fn create_swarm(
        &self,
        state: &Shared,
        title: Option<&str>,
        goal: &str,
        demo: bool,
        coordinator_provider: Option<&str>,
        coordinator_model: Option<&str>,
    ) -> Result<SwarmRecord, String> {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        self.ensure_loaded(data_dir.as_deref());
        let project = state.current_project();
        let (default_provider, default_model) = current_routing_model(state);
        let model = coordinator_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_model);
        let provider = if coordinator_model.is_some_and(|s| !s.trim().is_empty()) {
            resolve_model_provider(state, coordinator_provider, &model, default_provider)
        } else {
            coordinator_provider
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or(default_provider)
        };

        let record = if demo {
            let mut demo_rec = build_demo_swarm(&project, provider, model);
            if let Some(custom_title) = title.map(str::trim).filter(|s| !s.is_empty()) {
                demo_rec.title = bounded_str(&redact_string(custom_title).0, 140);
            }
            demo_rec
        } else {
            new_swarm(&project, title, goal, provider, model)
        };

        if let Ok(mut guard) = self.swarms.lock() {
            while guard.len() >= MAX_SWARMS {
                if let Some(oldest_id) = guard
                    .values()
                    .min_by_key(|r| r.updated_at_ms)
                    .map(|r| r.id.clone())
                {
                    guard.remove(&oldest_id);
                    if let Some(dir) = data_dir.as_deref() {
                        delete_swarm_from_disk(dir, &oldest_id);
                    }
                } else {
                    break;
                }
            }
            guard.insert(record.id.clone(), record.clone());
        }
        if let Ok(mut active) = self.active_id.lock() {
            *active = Some(record.id.clone());
        }
        if let Some(dir) = data_dir.as_deref() {
            save_swarm_to_disk(dir, &record);
        }
        self.emit(&record.id, record.next_seq);
        Ok(record)
    }

    pub(crate) async fn delete_swarm(
        &self,
        state: &Shared,
        swarm_id: &str,
        may_lose: bool,
    ) -> Result<bool, Refused> {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        self.ensure_loaded(data_dir.as_deref());
        let project = state.current_project();
        if !may_lose && let Some(record) = self.get_swarm(state, swarm_id) {
            refuse_to_lose(&project, &record.members).await?;
        }
        let _ = self.action_stop_swarm(state, swarm_id);
        let worktrees: Vec<PathBuf> = self
            .swarms
            .lock()
            .ok()
            .and_then(|g| g.get(swarm_id).cloned())
            .map(|r| {
                r.members
                    .into_iter()
                    .filter_map(|m| m.worktree_path.map(PathBuf::from))
                    .collect()
            })
            .unwrap_or_default();
        for wt in worktrees {
            remove_worker_worktree(&project, &wt).await;
        }

        let removed = self
            .swarms
            .lock()
            .map(|mut g| g.remove(swarm_id).is_some())
            .unwrap_or(false);
        if let Ok(mut active) = self.active_id.lock()
            && active.as_deref() == Some(swarm_id)
        {
            *active = self.swarms.lock().ok().and_then(|g| {
                g.values()
                    .max_by_key(|r| r.updated_at_ms)
                    .map(|r| r.id.clone())
            });
        }
        if let Some(dir) = data_dir.as_deref() {
            delete_swarm_from_disk(dir, swarm_id);
        }
        Ok(removed)
    }
}

fn new_swarm(
    project: &Path,
    title: Option<&str>,
    goal: &str,
    provider: Option<String>,
    model: String,
) -> SwarmRecord {
    let clean_goal = bounded_str(&redact_string(goal.trim()).0, 4096);
    let clean_title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| bounded_str(&redact_string(s).0, 140))
        .unwrap_or_else(|| default_title_from_goal(&clean_goal));
    let now = now_ms();
    let id = format!("sw-{}", random_hex(4));
    let coordinator = SwarmMember {
        name: "coordinator".to_string(),
        role: "Coordinator".to_string(),
        avatar_seed: avatar_seed_for("coordinator"),
        provider,
        model,
        workspace: WorkspaceMode::Inherit,
        worktree_path: None,
        branch: None,
        state: MemberState::Working,
        brief: clean_goal.clone(),
        current_activity: "Coordinating swarm".to_string(),
        live_stream: String::new(),
        last_summary: if clean_goal.is_empty() {
            "Coordinator standing by to assign workers.".to_string()
        } else {
            summarize_text(&clean_goal)
        },
        access_note: None,
        post_count: 0,
        created_at_ms: now,
        updated_at_ms: now,
        transcript: Vec::new(),
    };
    SwarmRecord {
        id,
        title: clean_title,
        goal: clean_goal,
        project: project.display().to_string(),
        status: SwarmStatus::Idle,
        created_at_ms: now,
        updated_at_ms: now,
        next_seq: 1,
        auto_wake_hops: 0,
        members: vec![coordinator],
        posts: Vec::new(),
        groups: vec![TaskGroup {
            id: "tasks".to_string(),
            title: "Tasks".to_string(),
            items: Vec::new(),
        }],
        captures: Vec::new(),
        unread_cursors: HashMap::new(),
    }
}

#[cfg(all(test, unix))]
mod access_tests;
#[cfg(test)]
mod loss_tests;
#[cfg(all(test, unix))]
mod stop_tests;
#[cfg(test)]
mod tests;

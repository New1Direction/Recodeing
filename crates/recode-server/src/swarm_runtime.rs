//! Multi-agent Swarm runtime: coordinator + dynamic worker roster, shared public board with
//! reactive `@mention` wakeups, optional Git worktree isolation, live tool streaming, task groups,
//! capture timeline, and JSON persistence under `<data_dir>/swarms/`.

use crate::Shared;
use crate::worktree_api::thread_permission_args;
use recode_line::{
    ContentBlock, Delta, OutMessage, Parsed, StreamEvent, SystemMessage, parse_out_line,
};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Notify, broadcast};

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

#[derive(Clone)]
struct WorkerControl {
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

pub(crate) struct SwarmManager {
    swarms: Mutex<BTreeMap<String, SwarmRecord>>,
    active_id: Mutex<Option<String>>,
    controls: Mutex<HashMap<(String, String), WorkerControl>>,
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

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0_u8; bytes.min(16)];
    let _ = getrandom::fill(&mut buf);
    hex::encode(buf)
}

pub(crate) fn avatar_seed_for(name: &str) -> u8 {
    let mut hash: u32 = 2166136261;
    for b in name.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16777619);
    }
    (hash % 12) as u8
}

pub(crate) fn validate_member_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 24 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

pub(crate) fn validate_worker_name(name: &str) -> Result<(), &'static str> {
    if !validate_member_name(name) {
        return Err(
            "worker name must start with a-z/0-9 and use at most 24 chars of a-z, 0-9, -, _",
        );
    }
    if name == "all" || name == "coordinator" || name.starts_with("coordinator-") {
        return Err("worker name cannot be `all`, `coordinator`, or `coordinator-*`");
    }
    Ok(())
}

pub(crate) fn parse_mentions(body: &str, roster: &[SwarmMember]) -> Vec<String> {
    let known: HashSet<&str> = roster.iter().map(|m| m.name.as_str()).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let prev_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b'.');
            if prev_ok {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_lowercase()
                        || bytes[end].is_ascii_digit()
                        || bytes[end] == b'-'
                        || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end > start && end - start <= 24 {
                    let token = &body[start..end];
                    if (token == "all" || known.contains(token)) && seen.insert(token.to_string()) {
                        out.push(token.to_string());
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

pub(crate) fn has_done_marker(body: &str) -> bool {
    let upper = body.to_ascii_uppercase();
    upper.contains("[DONE]")
        || upper.lines().any(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("DONE:") || trimmed == "DONE"
        })
}

fn summarize_text(text: &str) -> String {
    let clean = redact_string(text).0;
    let collapsed = clean
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("```"))
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for (count, ch) in collapsed.chars().enumerate() {
        if count >= MAX_SUMMARY_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn bounded_str(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut cut = max_bytes;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &text[..cut])
}

fn default_title_from_goal(goal: &str) -> String {
    let trimmed = goal.lines().next().unwrap_or("").trim();
    if trimmed.is_empty() {
        return "Untitled Swarm".to_string();
    }
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(64).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn save_swarm_to_disk(data_dir: &Path, record: &SwarmRecord) {
    let dir = data_dir.join("swarms");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("{}.json", record.id));
    let Ok(bytes) = serde_json::to_vec(record) else {
        return;
    };
    if path.exists() {
        let _ = crate::atomic_file::replace(&path, &bytes);
    } else {
        let _ = crate::atomic_file::create(&path, &bytes);
    }
}

fn delete_swarm_from_disk(data_dir: &Path, swarm_id: &str) {
    let path = data_dir.join("swarms").join(format!("{swarm_id}.json"));
    let _ = fs::remove_file(path);
    crate::swarm_api::jam::forget(data_dir, swarm_id);
}

fn load_swarms_from_disk(data_dir: &Path) -> Vec<SwarmRecord> {
    let dir = data_dir.join("swarms");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        if let Ok(mut record) = serde_json::from_slice::<SwarmRecord>(&raw) {
            // Any worker left `Working` across a server restart becomes `Stopped` cleanly.
            let mut changed = false;
            for member in &mut record.members {
                if member.state == MemberState::Working {
                    member.state = MemberState::Stopped;
                    member.current_activity.clear();
                    changed = true;
                }
            }
            if record.status == SwarmStatus::Running && changed {
                record.status = SwarmStatus::Stopped;
            }
            out.push(record);
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.updated_at_ms));
    out.truncate(MAX_SWARMS);
    out
}

pub(crate) fn compute_task_counts(groups: &[TaskGroup]) -> (usize, usize) {
    let mut done = 0_usize;
    let mut total = 0_usize;
    for g in groups {
        for item in &g.items {
            total += 1;
            if item.status == "done" {
                done += 1;
            }
        }
    }
    (done, total)
}

fn recompute_swarm_status(record: &mut SwarmRecord) {
    let workers: Vec<&SwarmMember> = record
        .members
        .iter()
        .filter(|m| m.name != "coordinator" && m.state != MemberState::Killed)
        .collect();
    if workers.iter().any(|m| m.state == MemberState::Working) {
        record.status = SwarmStatus::Running;
        return;
    }
    if !workers.is_empty() && workers.iter().all(|m| m.state == MemberState::Done) {
        record.status = SwarmStatus::Done;
        return;
    }
    if workers.iter().any(|m| m.state == MemberState::Waiting) {
        record.status = SwarmStatus::Idle;
        return;
    }
    if workers.iter().any(|m| m.state == MemberState::Stopped) {
        record.status = SwarmStatus::Stopped;
        return;
    }
    record.status = SwarmStatus::Idle;
}

fn append_board_post(
    record: &mut SwarmRecord,
    author: &str,
    body: String,
    kind: PostKind,
    override_mentions: Option<Vec<String>>,
) -> BoardPost {
    let clean_body = redact_string(body.trim()).0;
    let mentions =
        override_mentions.unwrap_or_else(|| parse_mentions(&clean_body, &record.members));
    let waiting_on: Vec<String> = if matches!(kind, PostKind::Post | PostKind::Brief) {
        mentions
            .iter()
            .filter(|m| *m != author && *m != "coordinator")
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    // Clear waiting_on on prior posts addressed to `author` when `author` replies.
    if matches!(kind, PostKind::Post | PostKind::Done | PostKind::Status) {
        for prev in &mut record.posts {
            prev.waiting_on.retain(|w| w != author && w != "all");
        }
    }

    let seq = record.next_seq;
    record.next_seq = record.next_seq.saturating_add(1);
    let now = now_ms();
    let post = BoardPost {
        seq,
        author: author.to_string(),
        mentions,
        body: bounded_str(&clean_body, 16 * 1024),
        kind,
        waiting_on,
        created_at_ms: now,
    };
    if let Some(member) = record.members.iter_mut().find(|m| m.name == author) {
        member.post_count = member.post_count.saturating_add(1);
        member.updated_at_ms = now;
    }
    record.posts.push(post.clone());
    if record.posts.len() > MAX_POSTS {
        let excess = record.posts.len() - MAX_POSTS;
        record.posts.drain(0..excess);
    }
    record.updated_at_ms = now;
    post
}

fn format_summary(record: &SwarmRecord) -> SwarmSummary {
    let (tasks_done, tasks_total) = compute_task_counts(&record.groups);
    let working_count = record
        .members
        .iter()
        .filter(|m| m.state == MemberState::Working)
        .count();
    SwarmSummary {
        id: record.id.clone(),
        title: record.title.clone(),
        status: record.status,
        member_count: record
            .members
            .iter()
            .filter(|m| m.state != MemberState::Killed)
            .count(),
        working_count,
        post_count: record.posts.len(),
        tasks_done,
        tasks_total,
        created_at_ms: record.created_at_ms,
        updated_at_ms: record.updated_at_ms,
    }
}

fn current_routing_model(state: &Shared) -> (Option<String>, String) {
    if let Ok(guard) = state.routing_state.lock() {
        let provider = guard
            .provider
            .clone()
            .or_else(|| state.config.intro.provider.clone());
        let model = guard
            .model
            .clone()
            .or_else(|| state.config.intro.model.clone())
            .unwrap_or_else(|| "default".to_string());
        return (provider, model);
    }
    (
        state.config.intro.provider.clone(),
        state
            .config
            .intro
            .model
            .clone()
            .unwrap_or_else(|| "default".to_string()),
    )
}

fn infer_provider_from_model(model: &str) -> Option<&'static str> {
    let lower = model.trim().to_ascii_lowercase();
    if lower.starts_with("gemini-") {
        Some("gemini")
    } else if lower.starts_with("claude-") {
        Some("anthropic")
    } else if lower.starts_with("gpt-") {
        Some("openai")
    } else {
        None
    }
}

fn resolve_model_provider(
    state: &Shared,
    explicit_provider: Option<&str>,
    model: &str,
    default_provider: Option<String>,
) -> Option<String> {
    if let Some(p) = explicit_provider.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(p.to_string());
    }
    let live = crate::providers_api::live_available_models(state);
    if let Some(found) = live.iter().find(|m| m.model == model || m.label == model) {
        return Some(found.provider.clone());
    }
    if let Some(inferred) = infer_provider_from_model(model) {
        return Some(inferred.to_string());
    }
    default_provider
}

fn build_demo_swarm(project: &Path, provider: Option<String>, model: String) -> SwarmRecord {
    let now = now_ms();
    let t0 = now.saturating_sub(14 * 60 * 1000);
    let id = format!("sw-{}", random_hex(4));
    let step_ms = 55_000_u64;

    let raw_posts = vec![
        (
            "coordinator",
            vec!["rigging"],
            PostKind::Brief,
            "@rigging Phase A assignment: verify character/RPD asset integrity across `assets/characters/`, fix broken bone bindings & ensure zero missing references. Reply `@coordinator [DONE]` when verified.",
            vec![],
        ),
        (
            "coordinator",
            vec!["qa-verifier"],
            PostKind::Brief,
            "@qa-verifier Standby QA assignment — wait for `@rigging`, `@vfx-combat`, and `@arena-fx` completions, then run full collision + particle parity verification in sandbox.",
            vec!["qa-verifier"],
        ),
        (
            "coordinator",
            vec!["vfx-combat"],
            PostKind::Brief,
            "@vfx-combat Phase B assignment: harden melee collision wall-impact triggers & golden shockwave indicator timing under high frame deltas.",
            vec![],
        ),
        (
            "coordinator",
            vec!["arena-fx"],
            PostKind::Brief,
            "@arena-fx Phase B assignment: eliminate camera jitter on multi-hit impact frames and sync round-over slow-motion envelope.",
            vec![],
        ),
        (
            "rigging",
            vec!["coordinator"],
            PostKind::Done,
            "[DONE] @coordinator Verified complete character/RPD asset integrity: 14 skeletons clean, fixed 2 clavicle IK constraints, zero orphaned weights. Ready for `@qa-verifier`.",
            vec![],
        ),
        (
            "vfx-combat",
            vec!["arena-fx", "coordinator"],
            PostKind::Post,
            "@arena-fx Wired wall-impact shockwave shader + golden burst emitter. @coordinator hitstop window clamped to `48ms..90ms` so frames never drop.",
            vec![],
        ),
        (
            "arena-fx",
            vec!["vfx-combat", "coordinator"],
            PostKind::Done,
            "[DONE] @vfx-combat @coordinator Synced slow-motion camera envelope and eliminated sub-pixel jitter during simultaneous multi-hit collisions.",
            vec![],
        ),
        (
            "vfx-combat",
            vec!["qa-verifier", "coordinator"],
            PostKind::Done,
            "[DONE] @qa-verifier @coordinator All melee collision, golden indicator, and ballistic VFX emitters verified clean on arm64 & x86_64 targets.",
            vec![],
        ),
        (
            "monitor",
            vec!["coordinator"],
            PostKind::Status,
            "@coordinator Periodic check: 3 workers completed cleanly (`rigging`, `arena-fx`, `vfx-combat`). `@qa-verifier` actively validating final integration suite.",
            vec![],
        ),
        (
            "coordinator",
            vec!["qa-verifier"],
            PostKind::Post,
            "@qa-verifier All three upstream slices landed cleanly. Proceed with full regression verification and report checksums + frame timing deltas.",
            vec!["qa-verifier"],
        ),
    ];

    let mut posts = Vec::new();
    let mut seq = 1_u64;
    for (idx, (author, mentions, kind, body, waiting_on)) in raw_posts.into_iter().enumerate() {
        posts.push(BoardPost {
            seq,
            author: author.to_string(),
            mentions: mentions.into_iter().map(str::to_string).collect(),
            body: body.to_string(),
            kind,
            waiting_on: waiting_on.into_iter().map(str::to_string).collect(),
            created_at_ms: t0 + (idx as u64) * step_ms,
        });
        seq += 1;
    }

    let make_member = |name: &str,
                       role: &str,
                       state: MemberState,
                       brief: &str,
                       activity: &str,
                       summary: &str,
                       post_count: u32| SwarmMember {
        name: name.to_string(),
        role: role.to_string(),
        avatar_seed: avatar_seed_for(name),
        provider: provider.clone(),
        model: model.clone(),
        workspace: if name == "coordinator" || name == "monitor" {
            WorkspaceMode::Inherit
        } else {
            WorkspaceMode::Share
        },
        worktree_path: None,
        branch: None,
        state,
        brief: brief.to_string(),
        current_activity: activity.to_string(),
        live_stream: String::new(),
        last_summary: summary.to_string(),
        post_count,
        created_at_ms: t0,
        updated_at_ms: now,
        transcript: vec![MemberTurn {
            role: "assistant".to_string(),
            text: summary.to_string(),
            tools: vec![
                "Read engine/physics.rs".to_string(),
                "Patch shaders/impact.wgsl".to_string(),
                "Run cargo test --lib".to_string(),
            ],
            timestamp_ms: now,
        }],
    };

    let members = vec![
        make_member(
            "coordinator",
            "Coordinator",
            MemberState::Working,
            "Coordinate multi-agent execution, assign parallel slices, review handoffs, and synthesize final results.",
            "Monitoring qa-verifier integration run",
            "Coordinating Phase A/B completion and final QA integration gate.",
            5,
        ),
        make_member(
            "qa-verifier",
            "QA Verifier",
            MemberState::Working,
            "Run end-to-end verification and collision determinism checks once implementation workers finish.",
            "Run cargo test -p combat_sim --release",
            "Running collision shockwave and multi-hit frame parity suite across targets.",
            0,
        ),
        make_member(
            "rigging",
            "Rigging Specialist",
            MemberState::Done,
            "Audit and repair character skeleton / RPD constraint bindings.",
            "",
            "[DONE] Verified 14 character skeletons, repaired 2 clavicle IK bindings, zero missing weights.",
            1,
        ),
        make_member(
            "vfx-combat",
            "VFX & Ballistics",
            MemberState::Done,
            "Harden wall-impact golden shockwave indicator and hitstop window clamping.",
            "",
            "[DONE] Wired golden shockwave emitter and clamped hitstop to 48ms..90ms.",
            2,
        ),
        make_member(
            "arena-fx",
            "Arena & Camera FX",
            MemberState::Done,
            "Remove multi-hit collision camera jitter and synchronize round-over slow-motion envelope.",
            "",
            "[DONE] Eliminated sub-pixel camera jitter and smoothed slow-motion transition curve.",
            1,
        ),
        make_member(
            "monitor",
            "Monitor",
            MemberState::Waiting,
            "Watch board cadence and nudge stalled `@mentions`.",
            "",
            "All 3 build slices marked done; qa-verifier running final integration verification.",
            1,
        ),
    ];

    let groups = vec![TaskGroup {
        id: "tasks".to_string(),
        title: "Tasks".to_string(),
        items: vec![
            TaskItem {
                id: "t1".to_string(),
                title: "Character skeleton & clavicle IK parity audit".to_string(),
                status: "done".to_string(),
                owner: Some("rigging".to_string()),
            },
            TaskItem {
                id: "t2".to_string(),
                title: "Wall-impact golden shockwave indicator & hitstop".to_string(),
                status: "done".to_string(),
                owner: Some("vfx-combat".to_string()),
            },
            TaskItem {
                id: "t3".to_string(),
                title: "Multi-hit camera envelope & jitter elimination".to_string(),
                status: "done".to_string(),
                owner: Some("arena-fx".to_string()),
            },
            TaskItem {
                id: "t4".to_string(),
                title: "Monitor board health & unblock handoffs".to_string(),
                status: "done".to_string(),
                owner: Some("monitor".to_string()),
            },
            TaskItem {
                id: "t5".to_string(),
                title: "Deterministic sandbox collision parity suite".to_string(),
                status: "in_progress".to_string(),
                owner: Some("qa-verifier".to_string()),
            },
            TaskItem {
                id: "t6".to_string(),
                title: "Merge verified worktrees & publish release notes".to_string(),
                status: "pending".to_string(),
                owner: Some("coordinator".to_string()),
            },
        ],
    }];

    SwarmRecord {
        id,
        title: "Engine/physics hardening & wall-impact VFX".to_string(),
        goal: "Parallel verification and hardening of character rigging, combat wall-impact VFX, camera envelope, and deterministic QA checks.".to_string(),
        project: project.display().to_string(),
        status: SwarmStatus::Running,
        created_at_ms: t0,
        updated_at_ms: now,
        next_seq: seq,
        auto_wake_hops: 0,
        members,
        posts,
        groups,
        captures: Vec::new(),
        unread_cursors: HashMap::new(),
    }
}

async fn is_git_repo(dir: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn create_worker_worktree(
    project: &Path,
    data_dir: &Path,
    swarm_id: &str,
    member_name: &str,
) -> Result<(PathBuf, String), String> {
    if !is_git_repo(project).await {
        return Err("project is not a git repository; using shared workspace".to_string());
    }
    let wt_parent = data_dir.join("swarms").join(swarm_id);
    fs::create_dir_all(&wt_parent).map_err(|e| format!("create worktree dir: {e}"))?;
    let wt_path = wt_parent.join(format!("wt-{member_name}"));
    let branch = format!("recode/swarm-{swarm_id}-{member_name}");
    if wt_path.exists() {
        let _ = Command::new("git")
            .args(["worktree", "remove", "--force"])
            .arg(&wt_path)
            .current_dir(project)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    let out = Command::new("git")
        .args(["worktree", "add", "-B", &branch])
        .arg(&wt_path)
        .arg("HEAD")
        .current_dir(project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("git worktree add: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "git worktree add failed".to_string()
        } else {
            stderr
        });
    }
    Ok((wt_path, branch))
}

async fn remove_worker_worktree(project: &Path, wt_path: &Path) {
    let _ = Command::new("git")
        .args(["worktree", "remove", "--force"])
        .arg(wt_path)
        .current_dir(project)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

fn summarize_tool_activity(name: &str, input: &Value) -> String {
    let target = input
        .get("path")
        .or_else(|| input.get("pattern"))
        .or_else(|| input.get("command"))
        .or_else(|| input.get("action"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let short_target = if target.chars().count() > 48 {
        let s: String = target.chars().take(48).collect();
        format!("{s}…")
    } else {
        target.to_string()
    };
    let clean_target = redact_string(&short_target).0;
    if clean_target.is_empty() {
        name.to_string()
    } else {
        format!("{name} {clean_target}")
    }
}

fn active_permission_flags(state: &Shared) -> [&'static str; 4] {
    let gate_mode = state
        .permission_state
        .lock()
        .map(|g| g.gate_mode.clone())
        .unwrap_or_else(|_| state.config.intro.gate.clone());
    thread_permission_args(&gate_mode, &state.config.intro.booth)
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
            for (_, ctrl) in ctrls.drain() {
                ctrl.cancelled.store(true, Ordering::SeqCst);
                ctrl.cancel_notify.notify_waiters();
            }
        }
    }

    pub(crate) fn list_summaries(&self, state: &Shared) -> (Option<String>, Vec<SwarmSummary>) {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        self.ensure_loaded(data_dir.as_deref());
        let active = self.active_id.lock().ok().and_then(|g| g.clone());
        let mut items: Vec<SwarmSummary> = self
            .swarms
            .lock()
            .map(|g| g.values().map(format_summary).collect())
            .unwrap_or_default();
        items.sort_by_key(|b| std::cmp::Reverse(b.updated_at_ms));
        (active, items)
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

    pub(crate) async fn handle_action(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let resolved_id = self
            .resolve_swarm_id(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| "`action` is required.".to_string())?;

        match action {
            "status" => {
                let record = self
                    .get_swarm(state, &resolved_id)
                    .ok_or_else(|| "Swarm not found.".to_string())?;
                Ok(json!({ "ok": true, "swarm": record }))
            }
            "models" => {
                let mut models: Vec<Value> = crate::providers_api::live_available_models(state)
                    .iter()
                    .map(|m| json!({ "provider": m.provider, "model": m.model, "label": m.label }))
                    .collect();
                if models.is_empty() {
                    let (p, m) = current_routing_model(state);
                    models.push(json!({ "provider": p, "model": m, "label": m }));
                }
                Ok(json!({ "ok": true, "models": models }))
            }
            "title" => {
                let title = payload
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "`title` cannot be empty.".to_string())?;
                let clean = bounded_str(&redact_string(title).0, 140);
                let data_dir = state.resolve_dirs().map(|d| d.data);
                let mut out_record = None;
                if let Ok(mut guard) = self.swarms.lock()
                    && let Some(rec) = guard.get_mut(&resolved_id)
                {
                    rec.title = clean.clone();
                    rec.updated_at_ms = now_ms();
                    if let Some(dir) = data_dir.as_deref() {
                        save_swarm_to_disk(dir, rec);
                    }
                    out_record = Some(rec.clone());
                }
                let rec = out_record.ok_or_else(|| "Swarm not found.".to_string())?;
                self.emit(&resolved_id, rec.next_seq);
                Ok(json!({ "ok": true, "title": clean, "swarm": rec }))
            }
            "add" => self.action_add(state, &resolved_id, payload).await,
            "post" => self.action_post(state, &resolved_id, payload).await,
            "model" => self.action_switch_model(state, &resolved_id, payload),
            "kill" => self.action_kill_member(state, &resolved_id, payload).await,
            "tasks" => self.action_update_tasks(state, &resolved_id, payload),
            "capture" => self.action_add_capture(state, &resolved_id, payload).await,
            "stop" => self.action_stop_swarm(state, &resolved_id),
            "wait" => self.action_wait(state, &resolved_id, payload).await,
            _ => Err(format!("Unsupported swarm action `{action}`.")),
        }
    }

    async fn action_add(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let base_name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| "`name` is required for `add`.".to_string())?;
        let brief = payload
            .get("brief")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`brief` is required for `add`.".to_string())?;
        let role = payload
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Worker");
        let caller = payload
            .get("author")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| validate_member_name(s))
            .unwrap_or("coordinator");
        let workspace =
            WorkspaceMode::from_str_opt(payload.get("workspace").and_then(Value::as_str));

        let tasks_vec: Vec<String> = payload
            .get("tasks")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let n = payload
            .get("n")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 8) as usize;

        let specs: Vec<(String, String)> = if !tasks_vec.is_empty() {
            if tasks_vec.len() > 8 {
                return Err("At most 8 sharded tasks can be added at once.".to_string());
            }
            tasks_vec
                .iter()
                .enumerate()
                .map(|(idx, slice)| {
                    let worker_name = format!("{base_name}-{}", idx + 1);
                    let full_brief = format!("{brief}\n\nYour assigned slice: {slice}");
                    (worker_name, full_brief)
                })
                .collect()
        } else if n > 1 {
            (1..=n)
                .map(|idx| (format!("{base_name}-{idx}"), brief.to_string()))
                .collect()
        } else {
            vec![(base_name.to_string(), brief.to_string())]
        };

        for (worker_name, _) in &specs {
            validate_worker_name(worker_name).map_err(str::to_string)?;
        }

        let (default_provider, default_model) = current_routing_model(state);
        let chosen_model = payload
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_model);
        let explicit_provider = payload.get("provider").and_then(Value::as_str);
        let chosen_provider =
            resolve_model_provider(state, explicit_provider, &chosen_model, default_provider);

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let project = state.current_project();

        let mut added_names = Vec::with_capacity(specs.len());
        let mut system_notes = Vec::new();
        let mut prepared_worktrees: Vec<(String, WorkspaceMode, Option<String>, Option<String>)> =
            Vec::with_capacity(specs.len());

        for (worker_name, _) in &specs {
            if workspace.is_isolated()
                && let Some(dir) = data_dir.as_deref()
            {
                match create_worker_worktree(&project, dir, swarm_id, worker_name).await {
                    Ok((wt_path, branch)) => {
                        prepared_worktrees.push((
                            worker_name.clone(),
                            workspace,
                            Some(wt_path.display().to_string()),
                            Some(branch),
                        ));
                    }
                    Err(reason) => {
                        system_notes
                            .push(format!("Worktree fallback for @{worker_name}: {reason}"));
                        prepared_worktrees.push((
                            worker_name.clone(),
                            WorkspaceMode::Inherit,
                            None,
                            None,
                        ));
                    }
                }
            } else {
                prepared_worktrees.push((worker_name.clone(), workspace, None, None));
            }
        }

        let last_seq = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            let active_count = rec
                .members
                .iter()
                .filter(|m| m.state != MemberState::Killed)
                .count();
            if active_count + specs.len() > MAX_MEMBERS {
                return Err(format!(
                    "Swarm already has {active_count} members (max {MAX_MEMBERS})."
                ));
            }
            for (worker_name, _) in &specs {
                if rec
                    .members
                    .iter()
                    .any(|m| m.name == *worker_name && m.state != MemberState::Killed)
                {
                    return Err(format!("Member `@{worker_name}` already exists."));
                }
            }

            let fork_source = payload
                .get("fork")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let forked_transcript = if let Some(ref src_name) = fork_source {
                let src = rec
                    .members
                    .iter()
                    .find(|m| m.name == *src_name)
                    .ok_or_else(|| format!("Fork source `@{src_name}` not found in roster."))?;
                let start = src.transcript.len().saturating_sub(12);
                src.transcript[start..].to_vec()
            } else {
                Vec::new()
            };

            let now = now_ms();
            for ((worker_name, worker_brief), (_, eff_ws, wt_path, branch)) in
                specs.iter().zip(prepared_worktrees)
            {
                let clean_brief = bounded_str(&redact_string(worker_brief).0, 8192);
                rec.members.retain(|m| m.name != *worker_name);
                rec.members.push(SwarmMember {
                    name: worker_name.clone(),
                    role: bounded_str(&redact_string(role).0, 48),
                    avatar_seed: avatar_seed_for(worker_name),
                    provider: chosen_provider.clone(),
                    model: chosen_model.clone(),
                    workspace: eff_ws,
                    worktree_path: wt_path,
                    branch,
                    state: MemberState::Working,
                    brief: clean_brief.clone(),
                    current_activity: "Queued brief…".to_string(),
                    live_stream: String::new(),
                    last_summary: summarize_text(&clean_brief),
                    post_count: 0,
                    created_at_ms: now,
                    updated_at_ms: now,
                    transcript: forked_transcript.clone(),
                });

                let fork_note = fork_source
                    .as_deref()
                    .map(|src| format!(" (forked from @{src})"))
                    .unwrap_or_default();
                let brief_post_body = if clean_brief.contains(&format!("@{worker_name}")) {
                    format!("{clean_brief}{fork_note}")
                } else {
                    format!("@{worker_name} {clean_brief}{fork_note}")
                };
                append_board_post(
                    rec,
                    caller,
                    brief_post_body,
                    PostKind::Brief,
                    Some(vec![worker_name.clone()]),
                );
                rec.unread_cursors.insert(worker_name.clone(), 0);
                added_names.push(worker_name.clone());
            }

            for note in system_notes {
                append_board_post(rec, "coordinator", note, PostKind::System, Some(vec![]));
            }
            rec.auto_wake_hops = 0;
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            rec.next_seq
        };

        self.emit(swarm_id, last_seq);

        for name in &added_names {
            self.spawn_worker_turn(state, swarm_id, name);
        }

        let record = self.get_swarm(state, swarm_id);
        Ok(json!({
            "ok": true,
            "added": added_names,
            "swarm": record
        }))
    }

    async fn action_post(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let body = payload
            .get("body")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`body` is required for `post`.".to_string())?;
        let author = payload
            .get("author")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| validate_member_name(s) || *s == "user")
            .unwrap_or("user");
        let requested_kind = payload.get("kind").and_then(Value::as_str);
        let kind = match requested_kind {
            Some("done") => PostKind::Done,
            Some("status") => PostKind::Status,
            Some("system") => PostKind::System,
            Some("brief") => PostKind::Brief,
            _ if has_done_marker(body) => PostKind::Done,
            _ => PostKind::Post,
        };

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (post, wake_targets, seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;

            if author == "user" || author == "coordinator" {
                rec.auto_wake_hops = 0;
            }
            let effective_author = Some(author)
                .filter(|a| *a != "user")
                .unwrap_or("coordinator");
            let post = append_board_post(rec, effective_author, body.to_string(), kind, None);

            if kind == PostKind::Done
                && let Some(member) = rec.members.iter_mut().find(|m| m.name == effective_author)
                && effective_author != "coordinator"
            {
                member.state = MemberState::Done;
                member.current_activity.clear();
                member.last_summary = summarize_text(&post.body);
            }

            let mut targets = Vec::new();
            let mentions_all = post.mentions.iter().any(|m| m == "all");
            for member in &mut rec.members {
                if member.name == effective_author || member.name == "coordinator" {
                    continue;
                }
                // A person who names a finished member wants more from it.
                let recalled = author == "user" && member.state == MemberState::Done;
                if (recalled || matches!(member.state, MemberState::Waiting | MemberState::Stopped))
                    && ((mentions_all && !recalled)
                        || post.mentions.iter().any(|m| m == &member.name))
                    && rec.auto_wake_hops < MAX_AUTO_WAKE_HOPS
                {
                    member.state = MemberState::Working;
                    member.current_activity = "Waking on @mention…".to_string();
                    targets.push(member.name.clone());
                }
            }
            if !targets.is_empty() {
                rec.auto_wake_hops = rec.auto_wake_hops.saturating_add(1);
            }
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (post, targets, rec.next_seq, rec.clone())
        };

        self.emit(swarm_id, seq);
        for target in wake_targets {
            self.spawn_worker_turn(state, swarm_id, &target);
        }

        Ok(json!({ "ok": true, "post": post, "swarm": record_clone }))
    }

    fn action_switch_model(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let model = payload
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`model` is required.".to_string())?;
        let target_name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("coordinator");
        let explicit_provider = resolve_model_provider(
            state,
            payload.get("provider").and_then(Value::as_str),
            model,
            None,
        );
        let resume = payload
            .get("resume")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reason = payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (seq, should_wake, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            let member = rec
                .members
                .iter_mut()
                .find(|m| m.name == target_name)
                .ok_or_else(|| format!("Member `@{target_name}` not found."))?;
            if member.state == MemberState::Working && target_name != "coordinator" {
                return Err(format!(
                    "Cannot switch model while `@{target_name}` is actively working."
                ));
            }
            if member.state == MemberState::Killed {
                return Err(format!("Member `@{target_name}` has been killed."));
            }
            member.model = bounded_str(&redact_string(model).0, 120);
            if let Some(p) = explicit_provider {
                member.provider = Some(p);
            }
            member.updated_at_ms = now_ms();
            let wake = resume && target_name != "coordinator";
            if wake {
                member.state = MemberState::Working;
                member.current_activity = format!("Resuming on {}…", member.model);
            }

            let note = if reason.is_empty() {
                format!("Switched @{target_name} model to `{model}`.")
            } else {
                format!("Switched @{target_name} model to `{model}` ({reason}).")
            };
            append_board_post(
                rec,
                "coordinator",
                note,
                PostKind::System,
                Some(vec![target_name.to_string()]),
            );
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, wake, rec.clone())
        };

        self.emit(swarm_id, seq);
        if should_wake {
            self.spawn_worker_turn(state, swarm_id, target_name);
        }
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    async fn action_kill_member(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "`name` is required for `kill`.".to_string())?;
        if name == "coordinator" {
            return Err("Cannot kill coordinator; stop the swarm instead.".to_string());
        }

        if let Ok(mut ctrls) = self.controls.lock()
            && let Some(ctrl) = ctrls.remove(&(swarm_id.to_string(), name.to_string()))
        {
            ctrl.cancelled.store(true, Ordering::SeqCst);
            ctrl.cancel_notify.notify_waiters();
        }

        let data_dir = state.resolve_dirs().map(|d| d.data);
        let project = state.current_project();
        let (wt_to_remove, seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            let member = rec
                .members
                .iter_mut()
                .find(|m| m.name == name)
                .ok_or_else(|| format!("Member `@{name}` not found."))?;
            let wt = member.worktree_path.take().map(PathBuf::from);
            member.state = MemberState::Killed;
            member.current_activity.clear();
            member.updated_at_ms = now_ms();
            append_board_post(
                rec,
                "coordinator",
                format!("Ended @{name} and cleaned up its workspace."),
                PostKind::System,
                Some(vec![name.to_string()]),
            );
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (wt, rec.next_seq, rec.clone())
        };

        if let Some(wt_path) = wt_to_remove {
            remove_worker_worktree(&project, &wt_path).await;
        }
        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    fn action_update_tasks(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;

            if let Some(groups_val) = payload.get("groups") {
                let parsed: Vec<TaskGroup> = serde_json::from_value(groups_val.clone())
                    .map_err(|e| format!("Invalid `groups`: {e}"))?;
                rec.groups = parsed
                    .into_iter()
                    .take(16)
                    .map(|mut g| {
                        g.title = bounded_str(&redact_string(&g.title).0, 120);
                        g.items.truncate(48);
                        for item in &mut g.items {
                            item.title = bounded_str(&redact_string(&item.title).0, 180);
                            item.status = match item.status.as_str() {
                                "done" | "in_progress" | "blocked" => item.status.clone(),
                                _ => "pending".to_string(),
                            };
                        }
                        g
                    })
                    .collect();
            } else if let Some(task_title) = payload
                .get("task_title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let group_title = payload
                    .get("group")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Tasks");
                let owner = payload
                    .get("owner")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("pending");
                let clean_status = match status {
                    "done" | "in_progress" | "blocked" => status.to_string(),
                    _ => "pending".to_string(),
                };
                let target_group = if let Some(g) = rec
                    .groups
                    .iter_mut()
                    .find(|g| g.title.eq_ignore_ascii_case(group_title) || g.id == group_title)
                {
                    g
                } else {
                    rec.groups.push(TaskGroup {
                        id: format!("grp-{}", rec.groups.len() + 1),
                        title: bounded_str(&redact_string(group_title).0, 120),
                        items: Vec::new(),
                    });
                    rec.groups
                        .last_mut()
                        .ok_or_else(|| "Unable to create task group.".to_string())?
                };
                let task_id = payload
                    .get("task_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("t-{}", random_hex(3)));
                if let Some(existing) = target_group
                    .items
                    .iter_mut()
                    .find(|i| i.id == task_id || i.title == task_title)
                {
                    existing.title = bounded_str(&redact_string(task_title).0, 180);
                    existing.status = clean_status;
                    if owner.is_some() {
                        existing.owner = owner;
                    }
                } else {
                    target_group.items.push(TaskItem {
                        id: task_id,
                        title: bounded_str(&redact_string(task_title).0, 180),
                        status: clean_status,
                        owner,
                    });
                }
            } else if let Some(task_id) = payload
                .get("task_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("done");
                let clean_status = match status {
                    "done" | "in_progress" | "blocked" => status.to_string(),
                    _ => "pending".to_string(),
                };
                for g in &mut rec.groups {
                    if let Some(item) = g.items.iter_mut().find(|i| i.id == task_id) {
                        item.status = clean_status.clone();
                    }
                }
            } else {
                return Err("`groups`, `task_title`, or `task_id` is required.".to_string());
            }

            rec.updated_at_ms = now_ms();
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, rec.clone())
        };

        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    async fn action_add_capture(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let from_field = payload
            .get("from_field")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let caption = payload
            .get("caption")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if from_field {
                "Field Browser visual capture"
            } else {
                "Captured visual verification frame"
            });
        let run_label = payload
            .get("run_label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Run");

        let project = state.current_project();
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let cap_id = format!("cap-{}", random_hex(4));

        let canonical = if from_field {
            let Some(data_url) = state.field_manager.latest_screenshot_data_url().await else {
                return Err("Field Browser has no active screenshot yet. Open Browser first or provide an image path.".to_string());
            };
            let b64 = data_url
                .strip_prefix("data:image/jpeg;base64,")
                .or_else(|| data_url.strip_prefix("data:image/png;base64,"))
                .ok_or_else(|| "Unsupported screenshot format from Field Browser.".to_string())?;
            let ext = if data_url.starts_with("data:image/png") {
                "png"
            } else {
                "jpg"
            };
            let bytes = decode_base64_standard(b64)?;
            let dir = data_dir
                .as_deref()
                .ok_or_else(|| {
                    "Recodeing data directory unavailable for Field capture.".to_string()
                })?
                .join("swarms")
                .join(swarm_id);
            fs::create_dir_all(&dir).map_err(|e| format!("Create capture directory: {e}"))?;
            let out_path = dir.join(format!("{cap_id}.{ext}"));
            crate::atomic_file::create(&out_path, &bytes)
                .map_err(|e| format!("Save Field capture: {e}"))?;
            fs::canonicalize(&out_path).unwrap_or(out_path)
        } else {
            let raw_path = payload
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "`path` (or `from_field: true`) is required for `capture`.".to_string()
                })?;
            let candidate = Path::new(raw_path);
            let resolved = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                project.join(candidate)
            };
            let canonical = fs::canonicalize(&resolved)
                .map_err(|e| format!("Capture path not found ({}): {e}", resolved.display()))?;
            let canonical_proj = fs::canonicalize(&project).unwrap_or_else(|_| project.clone());
            let allowed_in_proj = canonical.starts_with(&canonical_proj);
            let allowed_in_data = data_dir
                .as_deref()
                .and_then(|d| fs::canonicalize(d).ok())
                .is_some_and(|d| canonical.starts_with(d));
            if !allowed_in_proj && !allowed_in_data {
                return Err(
                    "Capture path must stay inside project or Recodeing data folder.".to_string(),
                );
            }
            let ext = canonical
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
                return Err("Capture file must be png, jpg, jpeg, webp, or gif.".to_string());
            }
            canonical
        };

        let (seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            let label = if run_label == "Run" {
                format!("Run {}", rec.captures.len() + 1)
            } else {
                bounded_str(&redact_string(run_label).0, 48)
            };
            rec.captures.push(SwarmCapture {
                id: cap_id,
                caption: bounded_str(&redact_string(caption).0, 180),
                run_label: label,
                path: canonical.display().to_string(),
                created_at_ms: now_ms(),
            });
            if rec.captures.len() > MAX_CAPTURES {
                let excess = rec.captures.len() - MAX_CAPTURES;
                rec.captures.drain(0..excess);
            }
            rec.updated_at_ms = now_ms();
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, rec.clone())
        };

        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    fn action_stop_swarm(&self, state: &Shared, swarm_id: &str) -> Result<Value, String> {
        if let Ok(mut ctrls) = self.controls.lock() {
            let keys: Vec<(String, String)> = ctrls
                .keys()
                .filter(|(sid, _)| sid == swarm_id)
                .cloned()
                .collect();
            for key in keys {
                if let Some(ctrl) = ctrls.remove(&key) {
                    ctrl.cancelled.store(true, Ordering::SeqCst);
                    ctrl.cancel_notify.notify_waiters();
                }
            }
        }
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let (seq, record_clone) = {
            let mut guard = self
                .swarms
                .lock()
                .map_err(|_| "Swarm state lock unavailable.".to_string())?;
            let rec = guard
                .get_mut(swarm_id)
                .ok_or_else(|| "Swarm not found.".to_string())?;
            for member in &mut rec.members {
                if member.state == MemberState::Working {
                    member.state = MemberState::Stopped;
                    member.current_activity.clear();
                }
            }
            rec.status = SwarmStatus::Stopped;
            rec.updated_at_ms = now_ms();
            append_board_post(
                rec,
                "coordinator",
                "Swarm paused by operator.".to_string(),
                PostKind::System,
                Some(vec![]),
            );
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, rec.clone())
        };
        self.emit(swarm_id, seq);
        Ok(json!({ "ok": true, "swarm": record_clone }))
    }

    async fn action_wait(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        payload: &Value,
    ) -> Result<Value, String> {
        let timeout_secs = payload
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 180);
        let after_seq = payload.get("after_seq").and_then(Value::as_u64);
        let mut rx = self.subscribe();

        let initial = self
            .get_swarm(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        if let Some(since) = after_seq
            && initial.next_seq > since + 1
        {
            return Ok(json!({ "ok": true, "swarm": initial, "timed_out": false }));
        }
        if initial
            .members
            .iter()
            .filter(|m| m.name != "coordinator")
            .all(|m| m.state != MemberState::Working)
        {
            return Ok(json!({ "ok": true, "swarm": initial, "timed_out": false }));
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                let latest = self
                    .get_swarm(state, swarm_id)
                    .ok_or_else(|| "Swarm not found.".to_string())?;
                return Ok(json!({ "ok": true, "swarm": latest, "timed_out": true }));
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(notice)) if notice.swarm_id == swarm_id => {
                    let latest = self
                        .get_swarm(state, swarm_id)
                        .ok_or_else(|| "Swarm not found.".to_string())?;
                    let workers_settled = latest
                        .members
                        .iter()
                        .filter(|m| m.name != "coordinator")
                        .all(|m| m.state != MemberState::Working);
                    if workers_settled
                        || after_seq.is_some_and(|s| notice.seq > s + 1 || latest.next_seq > s + 1)
                    {
                        return Ok(json!({ "ok": true, "swarm": latest, "timed_out": false }));
                    }
                }
                Ok(Ok(_)) => continue,
                Ok(Err(_)) | Err(_) => {
                    let latest = self
                        .get_swarm(state, swarm_id)
                        .ok_or_else(|| "Swarm not found.".to_string())?;
                    return Ok(json!({ "ok": true, "swarm": latest, "timed_out": true }));
                }
            }
        }
    }

    pub(crate) async fn delete_swarm(
        &self,
        state: &Shared,
        swarm_id: &str,
    ) -> Result<bool, String> {
        let data_dir = state.resolve_dirs().map(|d| d.data);
        self.ensure_loaded(data_dir.as_deref());
        let _ = self.action_stop_swarm(state, swarm_id);

        let project = state.current_project();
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

    pub(crate) async fn member_diff(
        &self,
        state: &Shared,
        swarm_id: &str,
        member_name: &str,
    ) -> Result<Value, String> {
        let rec = self
            .get_swarm(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        let member = rec
            .members
            .iter()
            .find(|m| m.name == member_name)
            .ok_or_else(|| format!("Member `@{member_name}` not found."))?;
        let Some(wt_path_str) = member.worktree_path.as_deref() else {
            return Ok(json!({
                "ok": true,
                "isolated": false,
                "branch": Value::Null,
                "worktree_path": Value::Null,
                "stat": "",
                "diff": "Worker shares the main project workspace (no separate worktree diff)."
            }));
        };
        let wt_path = Path::new(wt_path_str);
        if !wt_path.exists() {
            return Err("Worker worktree path no longer exists.".to_string());
        }

        let status_out = Command::new("git")
            .args(["status", "--short"])
            .current_dir(wt_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("git status: {e}"))?;
        let diff_out = Command::new("git")
            .args(["diff", "HEAD"])
            .current_dir(wt_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("git diff: {e}"))?;

        let stat = String::from_utf8_lossy(&status_out.stdout)
            .trim()
            .to_string();
        let mut diff_text = String::from_utf8_lossy(&diff_out.stdout).to_string();
        if diff_text.trim().is_empty()
            && let Some(branch) = member.branch.as_deref()
        {
            let commit_diff = Command::new("git")
                .args(["diff", &format!("HEAD...{branch}")])
                .current_dir(state.current_project())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
                .await;
            if let Ok(out) = commit_diff {
                diff_text = String::from_utf8_lossy(&out.stdout).to_string();
            }
        }
        let clean_diff = bounded_str(&redact_string(&diff_text).0, MAX_DIFF_BYTES);
        Ok(json!({
            "ok": true,
            "isolated": true,
            "branch": member.branch,
            "worktree_path": wt_path_str,
            "stat": stat,
            "diff": if clean_diff.trim().is_empty() { "No uncommitted or branch changes yet.".to_string() } else { clean_diff }
        }))
    }

    pub(crate) async fn merge_member(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        member_name: &str,
        check_cmd: Option<&str>,
    ) -> Result<Value, String> {
        let rec = self
            .get_swarm(state, swarm_id)
            .ok_or_else(|| "Swarm not found.".to_string())?;
        let member = rec
            .members
            .iter()
            .find(|m| m.name == member_name)
            .ok_or_else(|| format!("Member `@{member_name}` not found."))?;
        let wt_path_str = member
            .worktree_path
            .as_deref()
            .ok_or_else(|| "Member has no isolated worktree to merge.".to_string())?;
        let branch = member
            .branch
            .as_deref()
            .ok_or_else(|| "Member has no worktree branch.".to_string())?;
        let wt_path = Path::new(wt_path_str);
        let project = state.current_project();

        let clean_check = check_cmd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(cmd_str) = clean_check.as_deref() {
            let mut check = Command::new("sh");
            check
                .args(["-c", cmd_str])
                .current_dir(wt_path)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let out = tokio::time::timeout(MERGE_CHECK_TIMEOUT, check.output())
                .await
                .map_err(|_| {
                    format!(
                        "Pre-merge check `{}` timed out after {}s.",
                        redact_string(cmd_str).0,
                        MERGE_CHECK_TIMEOUT.as_secs()
                    )
                })?
                .map_err(|e| format!("Failed to run pre-merge check: {e}"))?;
            if !out.status.success() {
                let mut combined = String::new();
                let s_out = String::from_utf8_lossy(&out.stdout);
                let s_err = String::from_utf8_lossy(&out.stderr);
                if !s_out.trim().is_empty() {
                    combined.push_str(s_out.trim());
                }
                if !s_err.trim().is_empty() {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(s_err.trim());
                }
                let detail = bounded_str(&redact_string(&combined).0, 4096);
                return Err(format!(
                    "Pre-merge check failed (status {}):\n{}",
                    out.status.code().unwrap_or(-1),
                    if detail.is_empty() {
                        "(no output)".to_string()
                    } else {
                        detail
                    }
                ));
            }
        }

        let main_status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&project)
            .stdout(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("git status (main workspace): {e}"))?;
        let main_dirty = !String::from_utf8_lossy(&main_status.stdout)
            .trim()
            .is_empty();
        let merge_in_progress = project.join(".git/MERGE_HEAD").exists();
        if main_dirty || merge_in_progress {
            return Err(format!(
                "Your main workspace has uncommitted changes or an unfinished merge. Commit, stash, or checkpoint them before merging `{branch}`."
            ));
        }

        let status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(wt_path)
            .stdout(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("git status: {e}"))?;
        if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
            let _ = Command::new("git")
                .args(["add", "-A"])
                .current_dir(wt_path)
                .status()
                .await;
            let commit_msg = format!("swarm({swarm_id}): apply @{member_name} changes");
            let commit = Command::new("git")
                .args(["commit", "-m", &commit_msg])
                .current_dir(wt_path)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .await
                .map_err(|e| format!("git commit: {e}"))?;
            if !commit.status.success() {
                return Err(format!(
                    "Commit failed in worker worktree: {}",
                    String::from_utf8_lossy(&commit.stderr).trim()
                ));
            }
        }

        let merge = Command::new("git")
            .args(["merge", "--no-edit", branch])
            .current_dir(&project)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("git merge: {e}"))?;
        let stdout = String::from_utf8_lossy(&merge.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&merge.stderr).trim().to_string();
        if !merge.status.success() {
            let unmerged_out = Command::new("git")
                .args(["diff", "--name-only", "--diff-filter=U"])
                .current_dir(&project)
                .stdout(Stdio::piped())
                .output()
                .await
                .ok();
            let conflicts: Vec<String> = unmerged_out
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .take(12)
                        .map(|line| redact_string(line).0)
                        .collect()
                })
                .unwrap_or_default();
            let _ = Command::new("git")
                .args(["merge", "--abort"])
                .current_dir(&project)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            let detail = if conflicts.is_empty() {
                bounded_str(&redact_string(&format!("{stdout}\n{stderr}")).0, 1024)
            } else {
                format!("Conflicting file(s): {}", conflicts.join(", "))
            };
            return Err(format!(
                "Merge conflict merging `{branch}` — merge aborted cleanly so your main workspace is untouched (worker branch `{branch}` remains available for inspection). {detail}"
            ));
        }

        let check_note = clean_check
            .as_deref()
            .map(|cmd_str| format!(" (verified: `{}`)", redact_string(cmd_str).0))
            .unwrap_or_default();
        let data_dir = state.resolve_dirs().map(|d| d.data);
        let seq = if let Ok(mut guard) = self.swarms.lock()
            && let Some(rec_mut) = guard.get_mut(swarm_id)
        {
            append_board_post(
                rec_mut,
                "coordinator",
                format!("Merged branch `{branch}` from @{member_name} into workspace{check_note}."),
                PostKind::System,
                Some(vec![member_name.to_string()]),
            );
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec_mut);
            }
            rec_mut.next_seq
        } else {
            0
        };
        if seq > 0 {
            self.emit(swarm_id, seq);
        }

        Ok(json!({
            "ok": true,
            "branch": branch,
            "check_passed": clean_check.is_some(),
            "output": if stdout.is_empty() {
                format!("Merged cleanly{check_note}.")
            } else if check_note.is_empty() {
                stdout
            } else {
                format!("{stdout}\nVerified: {}", clean_check.as_deref().unwrap_or_default())
            }
        }))
    }

    fn spawn_worker_turn(self: &Arc<Self>, state: &Arc<Shared>, swarm_id: &str, member_name: &str) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        if let Ok(mut ctrls) = self.controls.lock()
            && let Some(prev) = ctrls.insert(
                (swarm_id.to_string(), member_name.to_string()),
                WorkerControl {
                    cancelled: cancelled.clone(),
                    cancel_notify: cancel_notify.clone(),
                },
            )
        {
            prev.cancelled.store(true, Ordering::SeqCst);
            prev.cancel_notify.notify_waiters();
        }
        let mgr = Arc::clone(self);
        let st = Arc::clone(state);
        let sid = swarm_id.to_string();
        let name = member_name.to_string();
        tokio::spawn(async move {
            mgr.run_worker_turn(st, sid, name, cancelled, cancel_notify)
                .await;
        });
    }

    async fn run_worker_turn(
        self: Arc<Self>,
        state: Arc<Shared>,
        swarm_id: String,
        member_name: String,
        cancelled: Arc<AtomicBool>,
        cancel_notify: Arc<Notify>,
    ) {
        let Ok(_permit) = state.agent_run_semaphore.clone().acquire_owned().await else {
            return;
        };
        if cancelled.load(Ordering::SeqCst) {
            return;
        }

        let (prompt, workdir, provider, model, cursor_at_start, is_live) = {
            let Ok(mut guard) = self.swarms.lock() else {
                return;
            };
            let Some(rec) = guard.get_mut(&swarm_id) else {
                return;
            };
            let cursor = *rec.unread_cursors.get(&member_name).unwrap_or(&0);
            let Some(member) = rec.members.iter().find(|m| m.name == member_name).cloned() else {
                return;
            };
            if member.state == MemberState::Killed {
                return;
            }
            let unread: Vec<String> = rec
                .posts
                .iter()
                .filter(|p| p.seq > cursor)
                .map(|p| {
                    let kind_label = match p.kind {
                        PostKind::Brief => "BRIEF",
                        PostKind::Done => "DONE",
                        PostKind::Status => "STATUS",
                        PostKind::System => "SYSTEM",
                        PostKind::Post => "POST",
                    };
                    format!("[#{} @{} ({kind_label})]: {}", p.seq, p.author, p.body)
                })
                .collect();
            let history_tail: Vec<String> = member
                .transcript
                .iter()
                .rev()
                .take(4)
                .rev()
                .map(|t| format!("{}: {}", t.role, bounded_str(&t.text, 600)))
                .collect();
            let ws_desc = match (&member.worktree_path, &member.branch) {
                (Some(path), Some(branch)) => {
                    format!("Isolated Git worktree `{path}` on branch `{branch}`")
                }
                _ => format!("Shared project workspace `{}`", rec.project),
            };
            let full_prompt = format!(
                "You are `@{name}` (role: {role}) in Recodeing Swarm \"{title}\" (`{sid}`).\n\
                Overall Swarm Goal: {goal}\n\
                Workspace: {ws_desc}\n\n\
                Your Assignment / Brief:\n{brief}\n\n\
                {hist}\
                Unread Board Posts:\n{board}\n\n\
                Instructions:\n\
                - Complete your assigned slice carefully inside your workspace.\n\
                - Do NOT run unrelated destructive actions outside your assigned scope.\n{canvas}\
                - Report concisely to `@coordinator` (and any relevant `@member`) summarizing concrete files/results.\n\
                - Include `[DONE]` in your final reply once your assigned work is complete.",
                canvas = crate::swarm_api::jam::worker_note(&state, &rec.id),
                name = member.name,
                role = member.role,
                title = rec.title,
                sid = rec.id,
                goal = rec.goal,
                brief = member.brief,
                hist = if history_tail.is_empty() {
                    String::new()
                } else {
                    format!("Recent prior turns:\n{}\n\n", history_tail.join("\n"))
                },
                board = if unread.is_empty() {
                    "(none)".to_string()
                } else {
                    unread.join("\n")
                }
            );
            let latest_seq = rec.next_seq.saturating_sub(1);
            if let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name) {
                m.state = MemberState::Working;
                m.current_activity = "Running turn…".to_string();
                m.live_stream.clear();
                m.updated_at_ms = now_ms();
            }
            recompute_swarm_status(rec);
            let dir = member
                .worktree_path
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .unwrap_or_else(|| PathBuf::from(&rec.project));
            let live = state.config.intro.mode == "live";
            (
                full_prompt,
                dir,
                member.provider,
                member.model,
                latest_seq,
                live,
            )
        };

        let mut observed_tools: Vec<String> = Vec::new();
        let outcome_text: Result<String, String> = if is_live {
            self.run_live_child_turn(
                &state,
                &swarm_id,
                &member_name,
                &workdir,
                &prompt,
                provider.as_deref(),
                &model,
                &cancelled,
                &cancel_notify,
                &mut observed_tools,
            )
            .await
        } else {
            self.run_simulated_turn(
                &swarm_id,
                &member_name,
                &prompt,
                &cancelled,
                &cancel_notify,
                &mut observed_tools,
            )
            .await
        };

        if let Ok(mut ctrls) = self.controls.lock() {
            ctrls.remove(&(swarm_id.clone(), member_name.clone()));
        }
        if cancelled.load(Ordering::SeqCst) {
            return;
        }

        let (reply_text, is_error) = match outcome_text {
            Ok(txt) => (txt, false),
            Err(err) => (format!("Worker error: {err}"), true),
        };
        let clean_reply = bounded_str(&redact_string(reply_text.trim()).0, 12 * 1024);
        let mark_done = !is_error && has_done_marker(&clean_reply);
        let data_dir = state.resolve_dirs().map(|d| d.data);

        let (seq, wake_targets) = {
            let Ok(mut guard) = self.swarms.lock() else {
                return;
            };
            let Some(rec) = guard.get_mut(&swarm_id) else {
                return;
            };
            let now = now_ms();
            let already_posted = rec
                .posts
                .iter()
                .any(|p| p.seq > cursor_at_start && p.author == member_name);

            if let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name) {
                if m.state == MemberState::Killed {
                    return;
                }
                m.current_activity.clear();
                m.live_stream.clear();
                m.last_summary = summarize_text(&clean_reply);
                m.updated_at_ms = now;
                m.state = if is_error {
                    MemberState::Stopped
                } else if mark_done {
                    MemberState::Done
                } else {
                    MemberState::Waiting
                };
                m.transcript.push(MemberTurn {
                    role: "assistant".to_string(),
                    text: clean_reply.clone(),
                    tools: observed_tools,
                    timestamp_ms: now,
                });
                if m.transcript.len() > MAX_TRANSCRIPT_TURNS {
                    let excess = m.transcript.len() - MAX_TRANSCRIPT_TURNS;
                    m.transcript.drain(0..excess);
                }
            }

            let mut wake = Vec::new();
            if !already_posted && !clean_reply.is_empty() {
                let kind = if mark_done {
                    PostKind::Done
                } else if is_error {
                    PostKind::Status
                } else {
                    PostKind::Post
                };
                let post = append_board_post(rec, &member_name, clean_reply, kind, None);
                let mentions_all = post.mentions.iter().any(|m| m == "all");
                for m in &mut rec.members {
                    if m.name == member_name || m.name == "coordinator" {
                        continue;
                    }
                    if matches!(m.state, MemberState::Waiting | MemberState::Stopped)
                        && (mentions_all || post.mentions.iter().any(|x| x == &m.name))
                        && rec.auto_wake_hops < MAX_AUTO_WAKE_HOPS
                    {
                        m.state = MemberState::Working;
                        m.current_activity = "Waking on @mention…".to_string();
                        wake.push(m.name.clone());
                    }
                }
                if !wake.is_empty() {
                    rec.auto_wake_hops = rec.auto_wake_hops.saturating_add(1);
                }
            }
            rec.unread_cursors
                .insert(member_name.clone(), rec.next_seq.saturating_sub(1));
            recompute_swarm_status(rec);
            if let Some(dir) = data_dir.as_deref() {
                save_swarm_to_disk(dir, rec);
            }
            (rec.next_seq, wake)
        };

        self.emit(&swarm_id, seq);
        for target in wake_targets {
            self.spawn_worker_turn(&state, &swarm_id, &target);
        }
    }

    async fn run_simulated_turn(
        &self,
        swarm_id: &str,
        member_name: &str,
        prompt: &str,
        cancelled: &Arc<AtomicBool>,
        cancel_notify: &Arc<Notify>,
        observed_tools: &mut Vec<String>,
    ) -> Result<String, String> {
        let steps = [
            "Read project manifest",
            "Search relevant symbols",
            "Verify changes",
        ];
        for step in steps {
            if cancelled.load(Ordering::SeqCst) {
                return Err("Stopped by user".to_string());
            }
            observed_tools.push(step.to_string());
            if let Ok(mut guard) = self.swarms.lock()
                && let Some(rec) = guard.get_mut(swarm_id)
                && let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name)
            {
                m.current_activity = step.to_string();
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(60)) => {}
                _ = cancel_notify.notified() => return Err("Stopped by user".to_string()),
            }
        }
        let summary_line = prompt
            .lines()
            .find(|l| !l.trim().is_empty() && !l.starts_with("You are "))
            .unwrap_or("Completed assigned slice.")
            .trim();
        Ok(format!(
            "@coordinator [DONE] @{member_name} finished local verification pass ({summary_line})."
        ))
    }

    fn update_member_activity(&self, swarm_id: &str, member_name: &str, label: &str) {
        let emit_seq = if let Ok(mut guard) = self.swarms.lock()
            && let Some(rec) = guard.get_mut(swarm_id)
            && let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name)
        {
            if m.current_activity == label {
                None
            } else {
                m.current_activity = label.to_string();
                m.updated_at_ms = now_ms();
                rec.next_seq = rec.next_seq.saturating_add(1);
                Some(rec.next_seq)
            }
        } else {
            None
        };
        if let Some(seq) = emit_seq {
            self.emit(swarm_id, seq);
        }
    }

    fn append_member_stream(&self, swarm_id: &str, member_name: &str, chunk: &str, emit_now: bool) {
        if chunk.is_empty() {
            return;
        }
        let clean = redact_string(chunk).0;
        let emit_seq = if let Ok(mut guard) = self.swarms.lock()
            && let Some(rec) = guard.get_mut(swarm_id)
            && let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name)
        {
            m.live_stream.push_str(&clean);
            if m.live_stream.len() > MAX_LIVE_STREAM_BYTES {
                let mut start = m.live_stream.len() - MAX_LIVE_STREAM_BYTES;
                while start < m.live_stream.len() && !m.live_stream.is_char_boundary(start) {
                    start += 1;
                }
                m.live_stream.drain(..start);
            }
            m.updated_at_ms = now_ms();
            if emit_now {
                rec.next_seq = rec.next_seq.saturating_add(1);
                Some(rec.next_seq)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(seq) = emit_seq {
            self.emit(swarm_id, seq);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_live_child_turn(
        &self,
        state: &Arc<Shared>,
        swarm_id: &str,
        member_name: &str,
        workdir: &Path,
        prompt: &str,
        provider: Option<&str>,
        model: &str,
        cancelled: &Arc<AtomicBool>,
        cancel_notify: &Arc<Notify>,
        observed_tools: &mut Vec<String>,
    ) -> Result<String, String> {
        let mut cmd = Command::new(&state.config.executable);
        cmd.current_dir(workdir);
        cmd.args([
            "-x",
            prompt,
            "--stream-json",
            "--partial-messages",
            "--no-save",
            "--max-requests",
            "24",
        ]);
        cmd.args(active_permission_flags(state));
        if let Some(p) = provider.filter(|s| !s.trim().is_empty()) {
            cmd.args(["--provider", p]);
        }
        if !model.trim().is_empty() && model != "default" {
            cmd.args(["--model", model]);
        }
        cmd.env("RECODE_SWARM_API_URL", &state.origin)
            .env("RECODE_SWARM_API_TOKEN", &state.token)
            .env("RECODE_SWARM_ID", swarm_id)
            .env("RECODE_SWARM_MEMBER", member_name);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start worker process: {e}"))?;
        let stderr_task = child
            .stderr
            .take()
            .map(|stderr| tokio::spawn(read_stderr_tail(stderr)));
        let Some(stdout) = child.stdout.take() else {
            return Err("Worker stdout unavailable".to_string());
        };
        let mut lines = BufReader::new(stdout).lines();
        let mut last_assistant_text = String::new();
        let mut final_result_text = String::new();
        let mut result_error: Option<String> = None;

        let mut line_no = 0_u64;
        let deadline = tokio::time::Instant::now() + WORKER_TURN_TIMEOUT;
        let mut last_stream_emit = tokio::time::Instant::now() - Duration::from_secs(1);
        loop {
            if cancelled.load(Ordering::SeqCst) {
                let _ = child.kill().await;
                return Err("Stopped by user".to_string());
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                let _ = child.kill().await;
                return Err(format!(
                    "Worker timed out after {}s",
                    WORKER_TURN_TIMEOUT.as_secs()
                ));
            }
            let next_line = tokio::select! {
                res = tokio::time::timeout(remaining, lines.next_line()) => res,
                _ = cancel_notify.notified() => {
                    let _ = child.kill().await;
                    return Err("Stopped by user".to_string());
                }
            };
            match next_line {
                Ok(Ok(Some(line))) => {
                    line_no = line_no.saturating_add(1);
                    if let Ok(Parsed::Known(boxed)) = parse_out_line(&line, line_no) {
                        match *boxed {
                            OutMessage::System(SystemMessage::ToolStarted {
                                name, input, ..
                            }) => {
                                let label = summarize_tool_activity(&name, &input);
                                if observed_tools.len() < 32 {
                                    observed_tools.push(label.clone());
                                }
                                self.update_member_activity(swarm_id, member_name, &label);
                            }
                            OutMessage::Assistant(a) => {
                                let mut buf = String::new();
                                for block in a.message.content {
                                    match block {
                                        ContentBlock::Text { text } => {
                                            if !buf.is_empty() {
                                                buf.push('\n');
                                            }
                                            buf.push_str(&text);
                                        }
                                        ContentBlock::ToolUse { name, input, .. } => {
                                            let label = summarize_tool_activity(&name, &input);
                                            if observed_tools.len() < 32 {
                                                observed_tools.push(label.clone());
                                            }
                                            self.update_member_activity(
                                                swarm_id,
                                                member_name,
                                                &label,
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                                if !buf.trim().is_empty() {
                                    last_assistant_text = buf;
                                }
                            }
                            OutMessage::StreamEvent(ev) => {
                                if let StreamEvent::ContentBlockDelta { delta, .. } = ev.event {
                                    let chunk = match delta {
                                        Delta::TextDelta { text } => Some(text),
                                        Delta::ThinkingDelta { thinking } => Some(thinking),
                                        _ => None,
                                    };
                                    if let Some(chunk) = chunk {
                                        let emit_now = last_stream_emit.elapsed()
                                            >= Duration::from_millis(250);
                                        if emit_now {
                                            last_stream_emit = tokio::time::Instant::now();
                                        }
                                        self.append_member_stream(
                                            swarm_id,
                                            member_name,
                                            &chunk,
                                            emit_now,
                                        );
                                    }
                                }
                            }
                            OutMessage::Result(res) => {
                                if res.is_error
                                    && let Some(err) = res.error
                                    && !err.trim().is_empty()
                                {
                                    result_error = Some(err);
                                }
                                if let Some(txt) = res.result
                                    && !txt.trim().is_empty()
                                {
                                    final_result_text = txt;
                                }
                            }
                            _ => {}
                        }
                    } else if let Ok(val) = serde_json::from_str::<Value>(&line) {
                        if val.get("is_error").and_then(Value::as_bool) == Some(true)
                            && let Some(err) = val.get("error").and_then(Value::as_str)
                            && !err.trim().is_empty()
                        {
                            result_error = Some(err.to_string());
                        }
                        if let Some(txt) = val.get("result").and_then(Value::as_str)
                            && !txt.trim().is_empty()
                        {
                            final_result_text = txt.to_string();
                        }
                    }
                }
                Ok(Ok(None)) => break,
                Ok(Err(e)) => return Err(format!("Reading worker stream: {e}")),
                Err(_) => {
                    let _ = child.kill().await;
                    return Err(format!(
                        "Worker timed out after {}s",
                        WORKER_TURN_TIMEOUT.as_secs()
                    ));
                }
            }
        }

        let status = child
            .wait()
            .await
            .map_err(|e| format!("Waiting on worker exit: {e}"))?;
        let stderr_tail = match stderr_task {
            Some(handle) => match tokio::time::timeout(Duration::from_secs(2), handle).await {
                Ok(Ok(tail)) => tail,
                _ => String::new(),
            },
            None => String::new(),
        };
        let text = if !final_result_text.trim().is_empty() {
            final_result_text
        } else {
            last_assistant_text
        };
        if !status.success() && text.trim().is_empty() {
            let code = status.code().unwrap_or(-1);
            let msg = if let Some(err) = result_error {
                err
            } else if !stderr_tail.trim().is_empty() {
                format!("Worker exited with status {code}: {}", stderr_tail.trim())
            } else {
                format!("Worker exited with status {code}")
            };
            return Err(redact_string(&msg).0);
        }
        Ok(if text.trim().is_empty() {
            format!("@coordinator [DONE] @{member_name} finished.")
        } else {
            text
        })
    }
}

async fn read_stderr_tail<R: AsyncRead + Unpin>(mut reader: R) -> String {
    let mut tail = Vec::new();
    let mut buf = [0_u8; 2048];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > MAX_STDERR_TAIL_BYTES * 2 {
                    let drop_to = tail.len().saturating_sub(MAX_STDERR_TAIL_BYTES);
                    tail.drain(..drop_to);
                }
            }
        }
    }
    if tail.len() > MAX_STDERR_TAIL_BYTES {
        let drop_to = tail.len() - MAX_STDERR_TAIL_BYTES;
        tail.drain(..drop_to);
    }
    redact_string(&String::from_utf8_lossy(&tail)).0
}

fn decode_base64_standard(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) || clean.is_empty() {
        return Err("invalid base64 screenshot length".to_string());
    }
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid character in base64 screenshot".to_string()),
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return Err("invalid base64 padding".to_string());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_member(name: &str) -> SwarmMember {
        SwarmMember {
            name: name.to_string(),
            role: "Worker".to_string(),
            avatar_seed: avatar_seed_for(name),
            provider: None,
            model: "test-model".to_string(),
            workspace: WorkspaceMode::Inherit,
            worktree_path: None,
            branch: None,
            state: MemberState::Waiting,
            brief: "test".to_string(),
            current_activity: String::new(),
            live_stream: String::new(),
            last_summary: String::new(),
            post_count: 0,
            created_at_ms: 0,
            updated_at_ms: 0,
            transcript: Vec::new(),
        }
    }

    #[test]
    fn validates_worker_names_strictly() {
        assert!(validate_worker_name("rigging").is_ok());
        assert!(validate_worker_name("qa-verifier_1").is_ok());
        assert!(validate_worker_name("all").is_err());
        assert!(validate_worker_name("coordinator").is_err());
        assert!(validate_worker_name("coordinator-2").is_err());
        assert!(validate_worker_name("-bad").is_err());
        assert!(validate_worker_name("Upper").is_err());
        assert!(validate_worker_name(&"a".repeat(25)).is_err());
    }

    #[test]
    fn parses_mentions_with_dedup_and_emails_ignored() {
        let roster = vec![
            sample_member("coordinator"),
            sample_member("qa-verifier"),
            sample_member("vfx_combat"),
        ];
        let body = "Check with foo@qa-verifier.com, then notify @qa-verifier, @vfx_combat, @qa-verifier and @all or @unknown.";
        let parsed = parse_mentions(body, &roster);
        assert_eq!(parsed, vec!["qa-verifier", "vfx_combat", "all"]);
    }

    #[test]
    fn detects_done_markers_cleanly() {
        assert!(has_done_marker("All checks green [done]."));
        assert!(has_done_marker("[DONE] Verified everything."));
        assert!(has_done_marker("DONE: ready for review"));
        assert!(!has_done_marker("I am not done yet, working on tests."));
    }

    #[test]
    fn demo_swarm_populates_consistent_progress_and_posts() {
        let rec = build_demo_swarm(Path::new("/tmp/project"), None, "demo-model".to_string());
        assert!(!rec.id.is_empty());
        assert_eq!(rec.members.len(), 6);
        assert_eq!(rec.posts.len(), 10);
        let (done, total) = compute_task_counts(&rec.groups);
        assert_eq!(done, 4);
        assert_eq!(total, 6);
    }

    #[test]
    fn base64_decoder_round_trips_and_rejects_bad_input() {
        assert_eq!(decode_base64_standard("SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(decode_base64_standard("QUI=").unwrap(), b"AB");
        assert_eq!(decode_base64_standard("QUJD").unwrap(), b"ABC");
        assert!(decode_base64_standard("abc").is_err());
        assert!(decode_base64_standard("A=CD").is_err());
    }

    #[test]
    fn persistence_round_trip_resets_stuck_working_members() {
        let tmp = tempfile::tempdir().unwrap();
        let mut rec = build_demo_swarm(tmp.path(), None, "demo-model".to_string());
        rec.status = SwarmStatus::Running;
        save_swarm_to_disk(tmp.path(), &rec);
        let loaded = load_swarms_from_disk(tmp.path());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, rec.id);
        assert_eq!(loaded[0].status, SwarmStatus::Stopped);
        assert!(
            loaded[0]
                .members
                .iter()
                .all(|m| m.state != MemberState::Working)
        );
    }

    #[tokio::test]
    async fn member_diff_and_merge_member_apply_worktree_commit_to_main_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("repo");
        fs::create_dir_all(&project).unwrap();

        let init = std::process::Command::new("git")
            .args(["init"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(init.status.success());
        for args in [
            ["config", "user.email", "test@recode.dev"].as_slice(),
            ["config", "user.name", "Recode Test"].as_slice(),
        ] {
            let cfg = std::process::Command::new("git")
                .args(args)
                .current_dir(&project)
                .output()
                .unwrap();
            assert!(cfg.status.success());
        }
        fs::write(project.join("README.md"), "base\n").unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["add", "-A"])
                .current_dir(&project)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            std::process::Command::new("git")
                .args(["commit", "-m", "initial"])
                .current_dir(&project)
                .status()
                .unwrap()
                .success()
        );

        let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
            .ok()
            .unwrap();
        let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
        fs::create_dir_all(&dirs.data).unwrap();
        shared.dirs_override = Some(dirs.clone());
        *shared.project_dir.write().unwrap() = project.clone();
        let state = Arc::new(shared);

        let manager = state.swarm_manager.clone();
        let rec = manager
            .create_swarm(&state, None, "Worktree merge test", false, None, None)
            .unwrap();
        let (wt_path, branch) = create_worker_worktree(&project, &dirs.data, &rec.id, "builder")
            .await
            .unwrap();
        {
            let mut guard = manager.swarms.lock().unwrap();
            let rec_mut = guard.get_mut(&rec.id).unwrap();
            let mut worker = sample_member("builder");
            worker.workspace = WorkspaceMode::Share;
            worker.worktree_path = Some(wt_path.display().to_string());
            worker.branch = Some(branch.clone());
            rec_mut.members.push(worker);
        }

        fs::write(wt_path.join("feature.txt"), "shipped\n").unwrap();
        let diff = manager
            .member_diff(&state, &rec.id, "builder")
            .await
            .unwrap();
        assert_eq!(diff["isolated"], true);
        assert!(diff["stat"].as_str().unwrap().contains("feature.txt"));

        // Failing pre-merge check must refuse the merge without modifying the main repo.
        let blocked = manager
            .merge_member(&state, &rec.id, "builder", Some("false"))
            .await;
        assert!(blocked.is_err());
        assert!(!project.join("feature.txt").exists());

        // Passing pre-merge check merges cleanly.
        let merged = manager
            .merge_member(&state, &rec.id, "builder", Some("test -f feature.txt"))
            .await
            .unwrap();
        assert_eq!(merged["ok"], true);
        assert_eq!(merged["check_passed"], true);
        assert_eq!(
            fs::read_to_string(project.join("feature.txt")).unwrap(),
            "shipped\n"
        );
        remove_worker_worktree(&project, &wt_path).await;
    }

    #[tokio::test]
    async fn cross_provider_swarm_assigns_and_switches_opus_and_gemini_neon() {
        let tmp = tempfile::tempdir().unwrap();
        let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
            .ok()
            .unwrap();
        let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
        fs::create_dir_all(&dirs.data).unwrap();
        shared.dirs_override = Some(dirs);
        let state = Arc::new(shared);

        let manager = state.swarm_manager.clone();
        let rec = manager
            .create_swarm(
                &state,
                Some("Frontier Dual-Model Swarm"),
                "Architect with Opus 5.5 and verify with Gemini 4 Neon",
                false,
                Some("anthropic"),
                Some("claude-opus-5-5"),
            )
            .unwrap();
        assert_eq!(rec.members[0].provider.as_deref(), Some("anthropic"));
        assert_eq!(rec.members[0].model, "claude-opus-5-5");

        // Adding a Gemini 4 Neon worker without explicit `provider` must infer `gemini`,
        // not inherit `anthropic` from the coordinator.
        let added = manager
            .handle_action(
                &state,
                &rec.id,
                &json!({
                    "action": "add",
                    "name": "neon-worker",
                    "role": "Verifier",
                    "model": "gemini-4-neon",
                    "brief": "Run cross-model audit"
                }),
            )
            .await
            .unwrap();
        let worker = added["swarm"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "neon-worker")
            .unwrap();
        assert_eq!(worker["provider"], "gemini");
        assert_eq!(worker["model"], "gemini-4-neon");

        // Switching the coordinator or another waiting member updates both provider & model.
        let switched = manager
            .handle_action(
                &state,
                &rec.id,
                &json!({
                    "action": "model",
                    "name": "coordinator",
                    "model": "gemini-4-neon",
                    "reason": "Cross-provider handoff"
                }),
            )
            .await
            .unwrap();
        let coord = &switched["swarm"]["members"][0];
        assert_eq!(coord["provider"], "gemini");
        assert_eq!(coord["model"], "gemini-4-neon");
    }

    fn init_git_repo(project: &Path) {
        fs::create_dir_all(project).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init"])
                .current_dir(project)
                .output()
                .unwrap()
                .status
                .success()
        );
        for args in [
            ["config", "user.email", "test@recode.dev"].as_slice(),
            ["config", "user.name", "Recode Test"].as_slice(),
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(project)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        fs::write(project.join("shared.txt"), "line 1\nline 2\n").unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["add", "-A"])
                .current_dir(project)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            std::process::Command::new("git")
                .args(["commit", "-m", "initial"])
                .current_dir(project)
                .status()
                .unwrap()
                .success()
        );
    }

    #[tokio::test]
    async fn merge_member_rejects_dirty_main_workspace_without_modifying_files() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("repo");
        init_git_repo(&project);

        let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
            .ok()
            .unwrap();
        let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
        fs::create_dir_all(&dirs.data).unwrap();
        shared.dirs_override = Some(dirs.clone());
        *shared.project_dir.write().unwrap() = project.clone();
        let state = Arc::new(shared);

        let manager = state.swarm_manager.clone();
        let rec = manager
            .create_swarm(&state, None, "Dirty guard test", false, None, None)
            .unwrap();
        let (wt_path, branch) = create_worker_worktree(&project, &dirs.data, &rec.id, "builder")
            .await
            .unwrap();
        {
            let mut guard = manager.swarms.lock().unwrap();
            let rec_mut = guard.get_mut(&rec.id).unwrap();
            let mut worker = sample_member("builder");
            worker.workspace = WorkspaceMode::Share;
            worker.worktree_path = Some(wt_path.display().to_string());
            worker.branch = Some(branch.clone());
            rec_mut.members.push(worker);
        }

        fs::write(wt_path.join("worker.txt"), "from worker\n").unwrap();
        fs::write(project.join("uncommitted.txt"), "local work\n").unwrap();

        let err = manager
            .merge_member(&state, &rec.id, "builder", None)
            .await
            .unwrap_err();
        assert!(err.contains("uncommitted changes"), "{err}");
        assert!(!project.join("worker.txt").exists());
        assert_eq!(
            fs::read_to_string(project.join("uncommitted.txt")).unwrap(),
            "local work\n"
        );
        remove_worker_worktree(&project, &wt_path).await;
    }

    #[tokio::test]
    async fn merge_member_aborts_cleanly_on_conflict_and_reports_conflicting_files() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("repo");
        init_git_repo(&project);

        let mut shared = Arc::try_unwrap(crate::tests::test_state("mock", None))
            .ok()
            .unwrap();
        let dirs = crate::tests::temp_dirs(&tmp.path().join("recode-home"));
        fs::create_dir_all(&dirs.data).unwrap();
        shared.dirs_override = Some(dirs.clone());
        *shared.project_dir.write().unwrap() = project.clone();
        let state = Arc::new(shared);

        let manager = state.swarm_manager.clone();
        let rec = manager
            .create_swarm(&state, None, "Conflict abort test", false, None, None)
            .unwrap();
        let (wt_a, br_a) = create_worker_worktree(&project, &dirs.data, &rec.id, "worker-a")
            .await
            .unwrap();
        let (wt_b, br_b) = create_worker_worktree(&project, &dirs.data, &rec.id, "worker-b")
            .await
            .unwrap();
        {
            let mut guard = manager.swarms.lock().unwrap();
            let rec_mut = guard.get_mut(&rec.id).unwrap();
            for (name, wt, br) in [("worker-a", &wt_a, &br_a), ("worker-b", &wt_b, &br_b)] {
                let mut worker = sample_member(name);
                worker.workspace = WorkspaceMode::Share;
                worker.worktree_path = Some(wt.display().to_string());
                worker.branch = Some(br.clone());
                rec_mut.members.push(worker);
            }
        }

        fs::write(wt_a.join("shared.txt"), "worker-a line 1\nline 2\n").unwrap();
        fs::write(wt_b.join("shared.txt"), "worker-b line 1\nline 2\n").unwrap();

        let ok_a = manager
            .merge_member(&state, &rec.id, "worker-a", None)
            .await
            .unwrap();
        assert_eq!(ok_a["ok"], true);
        assert_eq!(
            fs::read_to_string(project.join("shared.txt")).unwrap(),
            "worker-a line 1\nline 2\n"
        );

        let err_b = manager
            .merge_member(&state, &rec.id, "worker-b", None)
            .await
            .unwrap_err();
        assert!(err_b.contains("aborted cleanly"), "{err_b}");
        assert!(err_b.contains("shared.txt"), "{err_b}");
        assert!(!project.join(".git/MERGE_HEAD").exists());
        let status_out = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&status_out.stdout)
                .trim()
                .is_empty()
        );
        assert_eq!(
            fs::read_to_string(project.join("shared.txt")).unwrap(),
            "worker-a line 1\nline 2\n"
        );

        remove_worker_worktree(&project, &wt_a).await;
        remove_worker_worktree(&project, &wt_b).await;
    }
}

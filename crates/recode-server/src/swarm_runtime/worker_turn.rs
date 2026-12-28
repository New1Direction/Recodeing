//! One turn of a worker: its prompt, its run, and what its answer does to the board.

use super::board::{
    append_board_post, bounded_str, has_done_marker, recompute_swarm_status, summarize_text,
};
use super::disk::save_swarm_to_disk;
use super::worktrees::real_folder;
use super::{
    MAX_AUTO_WAKE_HOPS, MAX_TRANSCRIPT_TURNS, MemberState, MemberTurn, PostKind, SwarmManager,
    SwarmMember, SwarmRecord, now_ms,
};
use crate::Shared;
use crate::run_access::RunAccess;
use crate::stop_signal::StopSignal;
use recode_tape::redact::redact_string;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Where a member works. One whose worktree is gone works nowhere: in the project it would change the person's own
/// files. The error says so to the person and the other members.
fn folder_of(member: &SwarmMember, project: &str) -> Result<PathBuf, String> {
    let Some(folder) = &member.worktree_path else {
        return Ok(PathBuf::from(project));
    };
    if Path::new(folder).is_dir() {
        return Ok(real_folder(folder));
    }
    let branch = member.branch.as_deref().unwrap_or("its branch");
    Err(format!(
        "the worktree of @{} is gone from {folder}, so nothing was run. What was committed there is on `{branch}`, if \
         that branch is still there. `git worktree prune`, then `git worktree add '{folder}' {branch}` brings the folder back",
        member.name
    ))
}

struct StartedTurn {
    prompt: String,
    workdir: Result<PathBuf, String>,
    provider: Option<String>,
    model: String,
    /// The newest post the member was shown.
    cursor_at_start: u64,
    is_live: bool,
}

pub(super) struct TurnResult {
    pub(super) clean_reply: String,
    pub(super) is_error: bool,
    pub(super) mark_done: bool,
    pub(super) observed_tools: Vec<String>,
}

impl SwarmManager {
    pub(super) fn spawn_worker_turn(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        member_name: &str,
    ) {
        let stop = Arc::new(StopSignal::default());
        if let Ok(mut ctrls) = self.controls.lock()
            && let Some(prev) = ctrls.insert(
                (swarm_id.to_string(), member_name.to_string()),
                stop.clone(),
            )
        {
            prev.stop();
        }
        let access = self.member_access(state, swarm_id, member_name);
        let mgr = Arc::clone(self);
        let st = Arc::clone(state);
        let sid = swarm_id.to_string();
        let name = member_name.to_string();
        tokio::spawn(async move {
            mgr.run_worker_turn(st, sid, name, access, stop).await;
        });
    }

    fn member_access(
        self: &Arc<Self>,
        state: &Arc<Shared>,
        swarm_id: &str,
        member_name: &str,
    ) -> RunAccess {
        let (manager, swarm_id) = (Arc::clone(self), swarm_id.to_owned());
        let member_name = member_name.to_owned();
        RunAccess::from_now_on(state, move |note| {
            if let Ok(mut swarms) = manager.swarms.lock()
                && let Some(swarm) = swarms.get_mut(&swarm_id)
                && let Some(member) = swarm.members.iter_mut().find(|m| m.name == member_name)
            {
                member.access_note = Some(note);
            }
        })
    }

    async fn run_worker_turn(
        self: Arc<Self>,
        state: Arc<Shared>,
        swarm_id: String,
        member_name: String,
        access: RunAccess,
        stop: Arc<StopSignal>,
    ) {
        let Ok(_permit) = state.agent_run_semaphore.clone().acquire_owned().await else {
            return;
        };
        if stop.is_stopped() {
            return;
        }

        let Some(turn) = self.begin_turn(&state, &swarm_id, &member_name) else {
            return;
        };

        let mut observed_tools: Vec<String> = Vec::new();
        let outcome_text: Result<String, String> = if let Err(gone) = &turn.workdir {
            Err(gone.clone())
        } else if let (true, Ok(workdir)) = (turn.is_live, &turn.workdir) {
            self.run_live_child_turn(
                &state,
                &swarm_id,
                &member_name,
                workdir,
                &turn.prompt,
                turn.provider.as_deref(),
                &turn.model,
                &access,
                &stop,
                &mut observed_tools,
            )
            .await
        } else {
            self.run_simulated_turn(
                &swarm_id,
                &member_name,
                &turn.prompt,
                &stop,
                &mut observed_tools,
            )
            .await
        };

        let (reply_text, is_error) = match outcome_text {
            Ok(txt) => (txt, false),
            Err(err) => (format!("Worker error: {err}"), true),
        };
        let clean_reply = bounded_str(&redact_string(reply_text.trim()).0, 12 * 1024);
        let mark_done = !is_error && has_done_marker(&clean_reply);
        let data_dir = state.resolve_dirs().map(|d| d.data);

        let result = TurnResult {
            clean_reply,
            is_error,
            mark_done,
            observed_tools,
        };
        let finished = self.finish_turn(
            data_dir.as_deref(),
            &swarm_id,
            &member_name,
            turn.cursor_at_start,
            result,
            &stop,
        );
        // Not before: a stop has to find this turn as long as it can still wake others.
        self.forget_turn(&swarm_id, &member_name, &stop);
        let Some((seq, wake_targets)) = finished else {
            return;
        };

        self.emit(&swarm_id, seq);
        for target in wake_targets {
            self.spawn_worker_turn(&state, &swarm_id, &target);
        }
    }

    /// A turn that was stopped can still be ending when the member's next one has begun, whose signal must stay.
    fn forget_turn(&self, swarm_id: &str, member_name: &str, stop: &Arc<StopSignal>) {
        if let Ok(mut ctrls) = self.controls.lock() {
            ctrls.retain(|(swarm, member), held| {
                swarm != swarm_id || member != member_name || !Arc::ptr_eq(held, stop)
            });
        }
    }

    /// Marks the member as working and reads what its turn needs. `None` when there is nothing to run.
    fn begin_turn(&self, state: &Shared, swarm_id: &str, member_name: &str) -> Option<StartedTurn> {
        let mut guard = self.swarms.lock().ok()?;
        let rec = guard.get_mut(swarm_id)?;
        let cursor = *rec.unread_cursors.get(member_name).unwrap_or(&0);
        let member = rec
            .members
            .iter()
            .find(|m| m.name == member_name)
            .cloned()?;
        // Whoever asks for a turn marks the member as working, so a stop came after that.
        if matches!(member.state, MemberState::Killed | MemberState::Stopped) {
            return None;
        }
        let full_prompt = turn_prompt(state, rec, &member, cursor);
        let latest_seq = rec.next_seq.saturating_sub(1);
        if let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name) {
            m.state = MemberState::Working;
            m.current_activity = "Running turn…".to_string();
            m.access_note = None;
            m.live_stream.clear();
            m.updated_at_ms = now_ms();
        }
        recompute_swarm_status(rec);
        let workdir = folder_of(&member, &rec.project);
        let live = state.config.intro.mode == "live";
        Some(StartedTurn {
            prompt: full_prompt,
            workdir,
            provider: member.provider,
            model: member.model,
            cursor_at_start: latest_seq,
            is_live: live,
        })
    }

    /// Puts the answer in the transcript and on the board. Returns the board's number and the members the answer
    /// wakes, or `None` when the member is gone or killed or its turn was stopped.
    pub(super) fn finish_turn(
        &self,
        data_dir: Option<&Path>,
        swarm_id: &str,
        member_name: &str,
        cursor_at_start: u64,
        result: TurnResult,
        stop: &StopSignal,
    ) -> Option<(u64, Vec<String>)> {
        let TurnResult {
            clean_reply,
            is_error,
            mark_done,
            observed_tools,
        } = result;
        let mut guard = self.swarms.lock().ok()?;
        let rec = guard.get_mut(swarm_id)?;
        // Asked while the swarm is locked: a stop that comes later finds the members that are woken here.
        if stop.is_stopped() {
            return None;
        }
        let now = now_ms();
        let already_posted = rec
            .posts
            .iter()
            .any(|p| p.seq > cursor_at_start && p.author == member_name);

        if let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name) {
            if m.state == MemberState::Killed {
                return None;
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
            let post = append_board_post(rec, member_name, clean_reply, kind, None);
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
            .insert(member_name.to_string(), rec.next_seq.saturating_sub(1));
        recompute_swarm_status(rec);
        if let Some(dir) = data_dir {
            save_swarm_to_disk(dir, rec);
        }
        Some((rec.next_seq, wake))
    }

    async fn run_simulated_turn(
        &self,
        swarm_id: &str,
        member_name: &str,
        prompt: &str,
        stop: &StopSignal,
        observed_tools: &mut Vec<String>,
    ) -> Result<String, String> {
        let steps = [
            "Read project manifest",
            "Search relevant symbols",
            "Verify changes",
        ];
        for step in steps {
            if stop.is_stopped() {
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
                _ = stop.stopped() => return Err("Stopped by user".to_string()),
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
}

fn turn_prompt(state: &Shared, rec: &SwarmRecord, member: &SwarmMember, cursor: u64) -> String {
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
    format!(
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
        canvas = crate::swarm_api::jam::worker_note(state, &rec.id),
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
    )
}

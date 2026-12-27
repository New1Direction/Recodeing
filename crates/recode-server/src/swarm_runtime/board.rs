//! The board's rules: names, mentions, posts, and what they make of a swarm's status.

use super::{
    BoardPost, MAX_POSTS, MAX_SUMMARY_CHARS, MemberState, PostKind, SwarmMember, SwarmRecord,
    SwarmStatus, SwarmSummary, TaskGroup,
};
use recode_tape::redact::redact_string;
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(super) fn random_hex(bytes: usize) -> String {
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

pub(super) fn summarize_text(text: &str) -> String {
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

pub(super) fn bounded_str(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut cut = max_bytes;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &text[..cut])
}

pub(super) fn default_title_from_goal(goal: &str) -> String {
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

pub(super) fn recompute_swarm_status(record: &mut SwarmRecord) {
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

pub(super) fn append_board_post(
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

pub(super) fn format_summary(record: &SwarmRecord) -> SwarmSummary {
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

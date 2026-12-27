//! The swarm that Load Live Demo Swarm shows.

use super::board::{avatar_seed_for, random_hex};
use super::{
    BoardPost, MemberState, MemberTurn, PostKind, SwarmMember, SwarmRecord, SwarmStatus, TaskGroup,
    TaskItem, WorkspaceMode, now_ms,
};
use std::collections::HashMap;
use std::path::Path;

pub(super) fn build_demo_swarm(
    project: &Path,
    provider: Option<String>,
    model: String,
) -> SwarmRecord {
    let now = now_ms();
    let t0 = now.saturating_sub(14 * 60 * 1000);
    let id = format!("sw-{}", random_hex(4));
    let step_ms = 55_000_u64;

    let mut posts = Vec::new();
    let mut seq = 1_u64;
    for (idx, (author, mentions, kind, body, waiting_on)) in demo_board().into_iter().enumerate() {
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
        members: demo_members(provider, model, t0, now),
        posts,
        groups: demo_groups(),
        captures: Vec::new(),
        unread_cursors: HashMap::new(),
    }
}

/// Author, mentions, kind, text, and whom the author waits for.
type DemoPost = (
    &'static str,
    Vec<&'static str>,
    PostKind,
    &'static str,
    Vec<&'static str>,
);

fn demo_board() -> Vec<DemoPost> {
    vec![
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
    ]
}

fn demo_members(provider: Option<String>, model: String, t0: u64, now: u64) -> Vec<SwarmMember> {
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
        access_note: None,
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

    vec![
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
    ]
}

fn demo_groups() -> Vec<TaskGroup> {
    vec![TaskGroup {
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
    }]
}

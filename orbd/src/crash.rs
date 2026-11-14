//! Deterministic crash injection. `ORBD_CRASH_AT=<point>` makes the supervisor
//! SIGKILL itself the first time it reaches that point, emulating power loss or
//! an OOM kill: no destructors, no flushes, no rollback handlers.
//! Every injected crash is announced on stderr so tests can confirm it fired.

pub const POINTS: &[&str] = &[
    "claim.before_commit",
    "claim.after_commit",
    "docker.before_create",
    "docker.after_create",
    "docker.after_start",
    "dispatch.after_fence",
    "dispatch.after_inbox",
    "dispatch.after_commit",
    "complete.before_commit",
    "complete.after_commit",
    "complete.mid_promotion",
    "setup.running",
    "resume.running",
    "activate.after_resume",
    "service.after_spawn",
    "host.after_container_create",
    "host.after_provision",
    "agent.model.before_upstream",
    "agent.model.after_upstream",
    "agent.tool.after_intent",
    "agent.tool.after_dispatch",
    "agent.verify.running",
    "agent.receipt.before_write",
    "agent.receipt.after_write",
    "effect.before_execute",
    "effect.after_execute",
    "engine.model.before_upstream",
    "engine.model.after_upstream",
    "workbench.after_command",
    "goal.after_admission",
    "goal.dependencies_after_apply",
    "goal.before_completion",
    "goal.after_completion",
];

pub fn point(name: &str) {
    debug_assert!(POINTS.contains(&name), "unknown crash point {name}");
    if let Ok(at) = std::env::var("ORBD_CRASH_AT") {
        if at == name {
            eprintln!("ORBD_CRASH_INJECTED {name}");
            unsafe {
                libc::kill(libc::getpid(), libc::SIGKILL);
            }
            // SIGKILL is not deliverable-later; we never get here.
            std::process::abort();
        }
    }
}

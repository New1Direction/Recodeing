//! A run whose work an agent program on this machine does (`claude`, `codex`, `opencode` or `recode`).
//!
//! The program goes through the run's `orbd` proxy, and what it prints is the run's transcript.

use super::check::{Checked, check_arm};
use super::egress_proxy::EgressProxyHandle;
use super::exec::refusal_reason;
use super::git::{WorktreeDiffSummary, read_worktree_diff};
use super::handle::{RunExecutionOutcome, WalkAwayRunHandle, now_ms};
use super::level::args_of_level;
use super::meter::{Meter, cap_args, keeps_cap};
use super::runtime::WalkAwayManager;
use crate::leash::{Leash, NotStarted};
use crate::program_lines::Lines;
use futures_util::future::{FusedFuture, FutureExt};
use recode_core::dollars::{Digits, dollars};
use recode_core::names::WALKAWAY_RUN_ENV;
use recode_core::walkaway::{ArmCheck, SpendFuseState};
use recode_kernel::budget::{Refusal, Reply, Report};
use recode_tools::HeldFolder;
use std::io;
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::oneshot;

/// Held from the cap while the program runs: a floor, as what it will cost is not known.
const LAUNCH_ESTIMATE_MICRO_USD: u64 = 10_000;
/// How often a run looks whether its program must be stopped.
const CHECK_EVERY: Duration = Duration::from_millis(100);
/// How long the end of the output of a program that was stopped may take to arrive.
const LAST_WORDS: Duration = Duration::from_millis(500);
/// How long a program may take to end once it has said what it cost and that was too much.
const TIME_TO_END: Duration = Duration::from_secs(5);
const LOST_COUNT: &str = "[walkaway] the agent does not know what this run costs, so the spend cap cannot \
    stop it";

/// Why an agent cannot be started. These checks also apply when a run resumes.
#[derive(Debug, thiserror::Error)]
pub(super) enum DriverError {
    #[error(
        "External CLIs lack Recodeing sandbox and budget guarantees. Choose recode or explicitly start the dashboard with RECODE_EXTERNAL_WALKAWAY=1."
    )]
    External,
    #[error(
        "Walk Away has no agent called `{0}`. It can start `claude`, `codex`, `opencode` and `recode`"
    )]
    Unknown(String),
    #[error("Missing Recodeing executable")]
    MissingExecutable,
    #[error("provider detection task failed: {0}")]
    Detection(#[from] tokio::task::JoinError),
}

impl recode_core::Coded for DriverError {
    fn code(&self) -> &'static str {
        match self {
            Self::External => "walkaway_external_disabled",
            Self::Unknown(_) => "walkaway_unknown_driver",
            Self::MissingExecutable => "walkaway_missing_executable",
            Self::Detection(_) => "walkaway_detection_failed",
        }
    }
}

// Permission to start an external program belongs to this dashboard process.
pub(super) fn check_driver(provider: &str) -> Result<(), DriverError> {
    driver_allowed(
        provider,
        std::env::var("RECODE_EXTERNAL_WALKAWAY").as_deref() == Ok("1"),
    )
}

fn driver_allowed(provider: &str, external: bool) -> Result<(), DriverError> {
    match provider {
        "recode" => Ok(()),
        "claude" | "codex" | "opencode" if external => Ok(()),
        "claude" | "codex" | "opencode" => Err(DriverError::External),
        _ => Err(DriverError::Unknown(provider.to_owned())),
    }
}

pub(super) async fn run(
    manager: Arc<WalkAwayManager>,
    handle: Arc<WalkAwayRunHandle>,
    proxy: EgressProxyHandle,
) -> RunExecutionOutcome {
    let provider = handle.provider.trim().to_ascii_lowercase();
    // Check again when resuming work saved by another dashboard.
    if let Err(why) = check_driver(&provider) {
        handle.close_cost();
        return RunExecutionOutcome::Failed(why.to_string());
    }
    let launcher = if provider == "recode" {
        let Some(exe) = manager.launcher.as_deref().filter(|exe| exe.is_absolute()) else {
            handle.close_cost();
            return RunExecutionOutcome::Failed(DriverError::MissingExecutable.to_string());
        };
        exe.as_os_str()
    } else {
        std::ffi::OsStr::new(&provider)
    };
    // Pre-flight admission for an initial estimated turn so zero-cap / already-blown runs halt
    // immediately before spawning any external CLI.
    let left = match admit(&handle) {
        Ok(left) => left,
        Err(refusal) => {
            handle.close_cost();
            return fuse_blown(&handle, refusal_reason(refusal));
        }
    };
    let level = args_of_level(&handle, &provider);
    let (bin, args) = match command_for(&provider, &handle.model, &handle.prompt, left, &level) {
        Ok(command) => command,
        // Saved by a version that started another agent then.
        Err(why) => {
            settle(&manager, &handle, false, Some(0));
            return RunExecutionOutcome::Failed(why.to_string());
        }
    };
    if !level.is_empty() {
        let note = format!("[walkaway] `{bin}` works with {}", level.join(" "));
        manager.emit_output(&handle, "system", note);
    }
    if !keeps_cap(&provider) {
        let note = format!(
            "[walkaway] `{bin}` says what it used only when it is done, so it cannot be stopped at the cap"
        );
        manager.emit_output(&handle, "system", note);
    }

    // A run that goes on starts with the work from before its limit.
    let found = work_of(&handle).await;
    // From here on its cost is open, and a dashboard that finds this run after a crash must see that.
    manager.persist_run(&handle, false);
    let mut cmd = Command::new(launcher);
    cmd.args(&args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("HTTP_PROXY", proxy.proxy_url())
        .env("HTTPS_PROXY", proxy.proxy_url())
        .env("http_proxy", proxy.proxy_url())
        .env("https_proxy", proxy.proxy_url())
        .env("ALL_PROXY", proxy.proxy_url())
        .env("NO_PROXY", "localhost,127.0.0.1,::1")
        .env("RECODE_ORBD_PROXY", proxy.proxy_url())
        .env("RECODE_EGRESS_PROFILE", handle.egress_profile.as_str())
        .env(WALKAWAY_RUN_ENV, &handle.id);
    let started = match (handle.share_lock(), HeldFolder::open(&handle.worktree_path)) {
        (Ok(lock), Ok(folder)) => Leash::start(cmd.current_dir(&folder), lock).await,
        (Err(error), _) => Err(NotStarted::at_no_cost("its run could not be kept", &error)),
        (_, Err(refused)) => Err(NotStarted::at_no_cost(
            "its folder cannot be used",
            &io::Error::other(refused),
        )),
    };
    let (leash, child) = match started {
        Ok(started) => started,
        Err(why) => {
            settle(&manager, &handle, false, why.cost_micro_usd);
            return RunExecutionOutcome::Failed(format!(
                "`{bin}`, the agent for `{provider}`, was not started: {}",
                why.error
            ));
        }
    };

    let mut meter = Meter::after(&handle.budget, &handle.model);
    let status = match follow(&manager, &handle, &proxy, leash, child, &mut meter).await {
        Ended::Exited(status) => status,
        Ended::Lost(error) => {
            settle(&manager, &handle, false, meter.rest(true));
            return RunExecutionOutcome::Failed(format!("failed waiting on `{bin}`: {error}"));
        }
        Ended::Stopped(stop, is_cut_short) => {
            let rest = match stop {
                Stop::Cap(_) => meter.rest_at_cap(is_cut_short),
                Stop::Cancelled | Stop::ProxyGone => meter.rest(is_cut_short),
            };
            return stopped(&manager, &handle, &meter, stop, rest);
        }
    };

    let rest = meter.rest(!status.success());
    let refused = meter.refused();
    // Whether what it made is enough, the person says, or the tests of a race.
    let is_done =
        status.success() || (refused.is_some() && has_made_more(found, work_of(&handle).await));
    let fuse = settle(&manager, &handle, is_done, rest);
    let is_over = fuse.trip_reason.as_deref() == Some("spend_limit");
    // Some call it a good end when they stop at their limit.
    if meter.is_at_cap() || (!is_done && is_over) {
        return fuse_blown(&handle, "spend_limit".to_string());
    }

    if is_done {
        if let Some(refused) = refused {
            let note = format!("Not all that it wanted to do was done: {refused}");
            manager.emit_output(&handle, "system", format!("[walkaway] {note}"));
            handle.lock_inner().error_message = Some(note);
        }
        handle.lock_inner().worked_ms = Some(now_ms().saturating_sub(handle.created_ms));
        // Only a race needs to know. A single run says that nothing tested it.
        let checked = if handle.race_id.is_some() {
            check_arm(&manager, &handle).await
        } else {
            Checked::default()
        };
        if handle.race_id.is_some() && handle.is_cancelled() {
            return RunExecutionOutcome::Cancelled;
        }
        // Untested, it could win by its cost and time over an arm that did everything.
        if let (Some(refused), true, ArmCheck::Unknown) =
            (refused, handle.race_id.is_some(), checked.check)
        {
            return RunExecutionOutcome::Failed(refused.to_string());
        }
        RunExecutionOutcome::Completed {
            tests_passed: 0,
            tests_failed: 0,
            tests_status: checked.check.as_str().to_string(),
            climb_score_override: None,
            checked,
        }
    } else {
        RunExecutionOutcome::Failed(why_failed(&bin, status, &meter))
    }
}

/// The work of the run that is in its folder now, or `None` when Git cannot tell.
async fn work_of(handle: &WalkAwayRunHandle) -> Option<WorktreeDiffSummary> {
    let (project, folder, base) = (
        handle.project_root.clone(),
        handle.worktree_path.clone(),
        handle.base_commit.clone(),
    );
    let diff =
        tokio::task::spawn_blocking(move || read_worktree_diff(&project, &folder, base.as_deref()));
    diff.await.ok()?.ok()
}

/// Whether a program that found one state of the folder left work of its own in it.
fn has_made_more(found: Option<WorktreeDiffSummary>, left: Option<WorktreeDiffSummary>) -> bool {
    let (Some(found), Some(left)) = (found, left) else {
        return false;
    };
    !left.changed_files.is_empty() && left != found
}

fn why_failed(bin: &str, status: ExitStatus, meter: &Meter) -> String {
    if let Some(refused) = meter.refused() {
        return refused.to_string();
    }
    let said = format!(
        "local CLI `{bin}` exited with status {}",
        status.code().unwrap_or(-1)
    );
    // One that knows its options says in its last line what it lacks, such as a key.
    let has_refused = status.code() == Some(recode_line::EXIT_USAGE) && !meter.has_given_account();
    if bin != "recode" || !has_refused {
        return said;
    }
    format!(
        "{said} before it began. The `recode` that is first on your PATH may be older than this dashboard. Update it, and \
         start the run again"
    )
}

/// Hold the estimate for a program that is about to start. Returns the most it may spend.
fn admit(handle: &WalkAwayRunHandle) -> Result<u64, Refusal> {
    let mut budget = handle
        .budget
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (held, _) = budget.admit_estimated(Some(LAUNCH_ESTIMATE_MICRO_USD))?;
    let cap = budget.limits().spend_ceiling().unwrap_or(0);
    let left = cap.saturating_sub(budget.usage().spent_micro_usd.unwrap_or(cap));
    *budget = held;
    Ok(left)
}

fn fuse_blown(handle: &WalkAwayRunHandle, reason: String) -> RunExecutionOutcome {
    RunExecutionOutcome::FuseBlown {
        fuse: Box::new(handle.snapshot_fuse(Some(&reason))),
        checkpoint: Box::new(handle.build_checkpoint()),
        reason,
    }
}

/// How the program of a run ended.
enum Ended {
    Exited(ExitStatus),
    /// It could not be waited for.
    Lost(std::io::Error),
    /// And whether it was still at work then.
    Stopped(Stop, bool),
}

/// Why it was stopped.
enum Stop {
    Cancelled,
    ProxyGone,
    Cap(Refusal),
}

/// The program has cost as much as its run may.
struct OverCap {
    refusal: Refusal,
    /// It said so with its last word on the cost, so it is ending, and may have done its work.
    has_given_account: bool,
}

/// Waits until the program must be stopped for its cost.
async fn over_cap(said: &mut oneshot::Receiver<OverCap>) -> Option<Refusal> {
    let over = said.await.ok()?;
    if over.has_given_account {
        tokio::time::sleep(TIME_TO_END).await;
    }
    Some(over.refusal)
}

/// What it is when the program has ended before it was stopped. One that passed its cap, and did not say that with its last
/// word on the cost, has stopped at the cap: it must not matter which of the two is noticed first.
fn by_itself(over: Option<OverCap>, ended: std::io::Result<ExitStatus>) -> Ended {
    match (over, ended) {
        (Some(over), ended) if !over.has_given_account => {
            let is_cut_short = !ended.is_ok_and(|status| status.success());
            Ended::Stopped(Stop::Cap(over.refusal), is_cut_short)
        }
        (_, Ok(status)) => Ended::Exited(status),
        (_, Err(error)) => Ended::Lost(error),
    }
}

/// Pass on what the program says until it has ended, by itself or because it had to stop.
async fn follow(
    manager: &Arc<WalkAwayManager>,
    handle: &Arc<WalkAwayRunHandle>,
    proxy: &EgressProxyHandle,
    leash: Leash,
    mut child: Child,
    meter: &mut Meter,
) -> Ended {
    let report = |why: String| {
        let text = format!("[walkaway] the agent is still being stopped: {why}");
        manager.emit_output(handle, "system", text);
    };
    let pipes = (child.stdout.take(), child.stderr.take());
    let (tell, mut said) = oneshot::channel();
    let output = pass_on(manager, handle, pipes, meter, tell).fuse();
    tokio::pin!(output);
    let ended = async {
        // Something it started may hold its output open. Then the run is not over.
        output.as_mut().await;
        child.wait().await
    };
    let (stop, is_cut_short) = tokio::select! {
        Some(refusal) = over_cap(&mut said) => (Stop::Cap(refusal), true),
        stop = told_to_stop(handle, proxy) => (stop, true),
        ended = ended => match by_itself(said.try_recv().ok(), ended) {
            Ended::Stopped(stop, is_cut_short) => (stop, is_cut_short),
            Ended::Exited(status) => {
                leash.release().await;
                return Ended::Exited(status);
            }
            Ended::Lost(error) => {
                leash.pull(&mut child, report).await;
                return Ended::Lost(error);
            }
        },
    };
    // What it says while it ends still counts, and an output that nobody reads could end it too soon.
    let pull = leash.pull(&mut child, report);
    tokio::pin!(pull);
    while !output.is_terminated() {
        tokio::select! {
            () = &mut output => {}
            () = &mut pull => {
                let _ = tokio::time::timeout(LAST_WORDS, &mut output).await;
                return Ended::Stopped(stop, is_cut_short);
            }
        }
    }
    pull.await;
    Ended::Stopped(stop, is_cut_short)
}

/// Pass on each line that the program prints, and count what it says that it has cost.
async fn pass_on(
    manager: &Arc<WalkAwayManager>,
    handle: &Arc<WalkAwayRunHandle>,
    (stdout, stderr): (Option<ChildStdout>, Option<ChildStderr>),
    meter: &mut Meter,
    tell: oneshot::Sender<OverCap>,
) {
    let mut tell = Some(tell);
    let errors = async {
        let Some(pipe) = stderr else { return };
        let mut lines = Lines::new(pipe);
        while let Some(line) = lines.next().await {
            manager.emit_output(handle, "stderr", line.shown());
        }
    };
    let work = async {
        let Some(pipe) = stdout else { return };
        let mut lines = Lines::new(pipe);
        while let Some(line) = lines.next().await {
            let said = if line.left_out == 0 {
                meter.read(&handle.budget, &line.text)
            } else {
                meter.miss();
                None
            };
            manager.emit_output(handle, "stdout", line.shown());
            let Some(verdict) = said else { continue };
            let fuse = handle.record_spend_tick();
            manager.emit_spend_tick(handle, fuse);
            if meter.has_just_lost_count() {
                manager.emit_output(handle, "system", LOST_COUNT.to_string());
            }
            if let Err(refusal) = verdict
                && let Some(tell) = tell.take()
            {
                let has_given_account = meter.has_given_account();
                let _ = tell.send(OverCap {
                    refusal,
                    has_given_account,
                });
            }
        }
    };
    tokio::join!(errors, work);
}

/// Waits for a reason to stop the program, also while it says nothing, which can take minutes.
async fn told_to_stop(handle: &WalkAwayRunHandle, proxy: &EgressProxyHandle) -> Stop {
    loop {
        if handle.is_cancelled() {
            return Stop::Cancelled;
        }
        if !proxy.is_alive() {
            return Stop::ProxyGone;
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

/// Settle a run whose program was stopped. `rest` is what it cost beyond what it has said.
fn stopped(
    manager: &WalkAwayManager,
    handle: &WalkAwayRunHandle,
    meter: &Meter,
    stop: Stop,
    rest: Option<u64>,
) -> RunExecutionOutcome {
    settle(manager, handle, false, rest);
    match stop {
        Stop::Cancelled => RunExecutionOutcome::Cancelled,
        Stop::ProxyGone => RunExecutionOutcome::Failed(
            "fail-closed halt: orbd egress proxy disconnected".to_string(),
        ),
        Stop::Cap(refusal) => {
            if let (None, Some(said)) = (rest, meter.known_micro_usd()) {
                let text = format!(
                    "[walkaway] stopped at its cap. By what was said it had cost {}, and what it cost \
                     after that is not known, so it cannot go on",
                    dollars(said, Digits::Cents)
                );
                manager.emit_output(handle, "system", text);
            }
            fuse_blown(handle, refusal_reason(refusal))
        }
    }
}

/// The program has ended. Release what was held for it, and count `rest`: what it cost beyond what was
/// counted as it said so, or `None` when that cannot be known. The page and the saved run hear of it.
fn settle(
    manager: &WalkAwayManager,
    handle: &WalkAwayRunHandle,
    succeeded: bool,
    rest: Option<u64>,
) -> SpendFuseState {
    let reply = if succeeded {
        Reply::Completed(Report {
            cost_micro_usd: rest,
            ..Report::default()
        })
    } else {
        Reply::Failed {
            cost_micro_usd: rest,
        }
    };
    {
        let mut budget = handle
            .budget
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // Refused only when nothing was held, and then there is nothing to settle.
        if let Ok(settled) = budget.finish_estimated(reply, Some(LAUNCH_ESTIMATE_MICRO_USD)) {
            *budget = settled;
        }
    }
    let fuse = handle.record_spend_tick();
    manager.emit_spend_tick(handle, fuse.clone());
    fuse
}

/// The program that does the work of `provider`, and its arguments for `prompt`, with at most `cap_micro_usd` to
/// spend. A name that is not known is refused, as another agent has another price and other rights.
pub fn agent_command(
    provider: &str,
    model: &str,
    prompt: &str,
    cap_micro_usd: u64,
) -> Result<(String, Vec<String>), String> {
    command_for(provider, model, prompt, cap_micro_usd, &[]).map_err(|error| error.to_string())
}

fn command_for(
    provider: &str,
    model: &str,
    prompt: &str,
    cap_micro_usd: u64,
    level: &[&str],
) -> Result<(String, Vec<String>), DriverError> {
    let provider = provider.trim().to_ascii_lowercase();
    let cap = cap_args(&provider, cap_micro_usd);
    Ok(match provider.as_str() {
        "claude" => {
            let mut args = vec![
                "-p".to_string(),
                prompt.to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
            ];
            args.extend(cap);
            if !model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            ("claude".to_string(), args)
        }
        "codex" => {
            let mut args = vec!["exec".to_string(), "--json".to_string()];
            if !model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
            ("codex".to_string(), args)
        }
        "opencode" => {
            let mut args = vec![
                "run".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ];
            if !model.trim().is_empty() && model != "opencode/default" {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
            ("opencode".to_string(), args)
        }
        "recode" => {
            // Each in one argument, as a prompt may begin with a dash.
            let mut args = vec![format!("--prompt={prompt}"), "--stream-json".to_string()];
            args.extend(cap);
            if !model.trim().is_empty() {
                args.push(format!("--model={model}"));
            }
            // Full auto conflicts with explicit --gate and --booth. A page
            // can impose stricter access, including asking before every edit.
            if level.is_empty() {
                args.extend(["--full-auto", "--booth-network=deny", "--no-push"].map(String::from));
            } else {
                args.extend(level.iter().map(|word| (*word).to_string()));
            }
            ("recode".to_string(), args)
        }
        _ => return Err(DriverError::Unknown(provider)),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn a_program_that_ends_by_itself_after_its_cap_has_stopped_at_it() {
        let over = |has_given_account| {
            Some(OverCap {
                refusal: Refusal::SpendReached { ceiling: 1 },
                has_given_account,
            })
        };
        let (well, badly) = (0, 256);
        for (over, status, expected) in [
            (None, well, "exited"),
            (None, badly, "exited"),
            (over(true), well, "exited"),
            (over(false), well, "at its cap"),
            (over(false), badly, "at its cap, cut short"),
        ] {
            let ended = match by_itself(over, Ok(ExitStatus::from_raw(status))) {
                Ended::Exited(_) => "exited",
                Ended::Stopped(Stop::Cap(_), false) => "at its cap",
                Ended::Stopped(Stop::Cap(_), true) => "at its cap, cut short",
                _ => "something else",
            };
            assert_eq!(ended, expected);
        }
    }
}

#[cfg(test)]
mod driver_tests {
    use super::*;

    #[test]
    fn an_external_driver_needs_explicit_permission() {
        use recode_core::Coded;
        assert!(driver_allowed("recode", false).is_ok());
        for name in ["claude", "codex", "opencode"] {
            assert_eq!(
                driver_allowed(name, false).unwrap_err().code(),
                "walkaway_external_disabled"
            );
            assert!(driver_allowed(name, true).is_ok());
        }
        assert_eq!(
            driver_allowed("unknown", true).unwrap_err().code(),
            "walkaway_unknown_driver"
        );
        assert_eq!(
            DriverError::MissingExecutable.code(),
            "walkaway_missing_executable"
        );
        assert_eq!(
            command_for("unknown", "", "", 0, &[]).unwrap_err().code(),
            "walkaway_unknown_driver"
        );
    }

    #[test]
    fn guarded_driver_keeps_prompt_data_and_enforces_budget() {
        let (_, args) = agent_command("recode", "", "--booth=off", 42).unwrap();
        assert_eq!(
            args,
            [
                "--prompt=--booth=off",
                "--stream-json",
                "--max-cost",
                "0.000042",
                "--full-auto",
                "--booth-network=deny",
                "--no-push",
            ]
        );
        let level = [
            "--gate",
            "ask",
            "--booth",
            "required",
            "--booth-network",
            "deny",
            "--no-push",
            "--no-secret-reads",
        ];
        let (_, args) = command_for("recode", "", "--version", 42, &level).unwrap();
        assert_eq!(&args[4..], level);
        assert_eq!(args[0], "--prompt=--version");
    }
}

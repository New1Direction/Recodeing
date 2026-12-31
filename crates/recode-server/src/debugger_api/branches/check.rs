//! The project's check on what a branch made, as the page shows it.
//!
//! # Limits
//!
//! - It runs in the folder as the agent left it, and what it changes there is not part of the branch. The agent can have
//!   changed what the check does.
//! - Only the end of what it printed is kept: what went wrong mostly stands there.

use super::said::end_of;
use crate::booth_check::{self, Ended};
use crate::stop_signal::StopSignal;
use crate::worktree_api::verify::launcher;
use recode_core::CancellationToken;
use recode_tape::redact::redact_string;
use recode_tools::{Booth, ExecutionOptions};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;

/// How much is kept of what it printed, in bytes.
const MOST_PRINTED: usize = 4 * 1024;

/// Runs `command` in `folder` and says how that went, and whether somebody stopped it.
pub(super) async fn check(command: String, folder: &Path, stop: &StopSignal) -> (Value, bool) {
    let is_too_late = stop.is_stopped();
    let cancel = CancellationToken::new();
    let options = ExecutionOptions {
        booth: Booth::Required,
        launcher: launcher(),
        skip_shell_change_report: true,
        cancel: Some(cancel.clone()),
        output_head_bytes: Some(1024),
        output_tail_bytes: Some(6 * 1024),
        ..ExecutionOptions::default()
    };
    let begun = Instant::now();
    let (run, folder) = (command.clone(), folder.to_path_buf());
    let checking = move || match is_too_late {
        true => Ended::unknown(String::new()),
        false => booth_check::run(&run, &folder, &options),
    };
    let mut checking = tokio::task::spawn_blocking(checking);
    let (ended, is_stopped) = tokio::select! {
        ended = &mut checking => (ended, false),
        () = stop.stopped() => {
            cancel.cancel();
            (checking.await, true)
        }
    };
    let ended = ended.unwrap_or_else(|error| Ended::unknown(error.to_string()));
    let (state, why) = match ended.passed {
        _ if is_stopped => ("unknown", Some("It was stopped.".to_owned())),
        Some(true) => ("passed", None),
        Some(false) => ("failed", None),
        None => ("unknown", ended.why),
    };
    let printed = redact_string(&printed(&ended.output)).0;
    let verdict = json!({
        "state": state,
        "command": command,
        "exit": ended.exit,
        "wall_ms": u64::try_from(begun.elapsed().as_millis()).ok(),
        "text": end_of(&printed, MOST_PRINTED),
        "why": why,
    });
    (verdict, is_stopped)
}

/// What the command itself printed. In `output` it stands as an agent is told it, below a few lines about how it ran.
fn printed(output: &str) -> String {
    let Some((_, printed)) = output.split_once("--- stdout ---\n") else {
        return output.to_owned();
    };
    let (words, errors) = printed
        .split_once("\n--- stderr ---\n")
        .unwrap_or((printed, ""));
    let both = [words, errors].map(|part| part.trim_end().trim_start_matches(['\r', '\n']));
    let both = both.into_iter().filter(|part| !part.is_empty());
    both.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_command_printed_is_shown() {
        let told = |words: &str, errors: &str| {
            format!(
                "sandbox requested\nexit code 1\n--- stdout ---\n{words}\n--- stderr ---\n{errors}"
            )
        };
        assert_eq!(printed(&told("one\ntwo\n", "three\n")), "one\ntwo\nthree");
        assert_eq!(printed(&told("", "three\n")), "three");
        assert_eq!(printed(&told("one\n", "")), "one");
        // npm begins with an empty line.
        assert_eq!(printed(&told("\n> test\n  one\n", "\n\n")), "> test\n  one");
        assert_eq!(printed(&told("\n\n", "\n  three\n")), "  three");
        assert_eq!(printed(&told("", "")), "");
        assert_eq!(printed("it did not run"), "it did not run");
    }
    #[tokio::test]
    async fn nothing_runs_when_it_was_stopped_before_that() {
        let folder = tempfile::tempdir().unwrap();
        let stop = StopSignal::default();
        stop.stop();
        let (verdict, is_stopped) =
            check("echo it ran > ran.txt".into(), folder.path(), &stop).await;
        assert!(is_stopped);
        assert_eq!(
            (&verdict["state"], &verdict["why"]),
            (&json!("unknown"), &json!("It was stopped."))
        );
        assert!(!folder.path().join("ran.txt").exists());
    }
}

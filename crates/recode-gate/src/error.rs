//! Errors and block codes.
//!
//! Two different things live here. [`GateError`] and [`RunError`] are ordinary library errors:
//! something was wrong with the settings, or a program could not be run. [`BlockCode`] is not an
//! error at all: it is the stable name of the reason a tool call was refused, and it travels to
//! the model, to front ends and to the tape.
//!
//! Limits: none of these reports itself as retryable. A hook or delegate that timed out might
//! succeed if run again, but the gate never tries twice on its own.

use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::fmt;

/// The gate could not be built from the settings it was given.
///
/// The gate refuses to start with a rule or hook it cannot read, because quietly skipping a rule
/// would leave the person with less protection than their settings say they have.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    /// A rule in `gate.rules` cannot be used. `index` counts from 0.
    #[error("gate rule {index} is invalid: {reason}")]
    BadRule {
        /// Position in `gate.rules`.
        index: usize,
        /// What is wrong with it, in plain words.
        reason: String,
    },
    /// A hook in `gate.hooks` cannot be used. `index` counts from 0.
    #[error("gate hook {index} is invalid: {reason}")]
    BadHook {
        /// Position in `gate.hooks`.
        index: usize,
        /// What is wrong with it, in plain words.
        reason: String,
    },
    /// A glob in `gate.guarded_files` or `gate.unguarded_files` does not parse.
    #[error("guarded-file pattern `{pattern}` is invalid: {reason}")]
    BadGlob {
        /// The glob as written in settings.
        pattern: String,
        /// What is wrong with it, in plain words.
        reason: String,
    },
}

impl Coded for GateError {
    fn code(&self) -> &'static str {
        match self {
            GateError::BadRule { .. } => "bad_gate_rule",
            GateError::BadHook { .. } => "bad_gate_hook",
            GateError::BadGlob { .. } => "bad_guarded_glob",
        }
    }
}

/// A program the gate was asked to run (a hook or a delegate) did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunError {
    /// The program could not be started: not found, not executable, bad working directory.
    #[error("could not start `{program}`: {reason}")]
    Spawn {
        /// The program or command line.
        program: String,
        /// What the operating system said.
        reason: String,
    },
    /// The program was still running at its deadline and was stopped.
    #[error("`{program}` did not finish within {timeout_ms} ms and was stopped")]
    Timeout {
        /// The program or command line.
        program: String,
        /// The deadline that passed, in milliseconds.
        timeout_ms: u64,
    },
    /// The program started but its output or exit status could not be collected.
    #[error("lost contact with `{program}`: {reason}")]
    Io {
        /// The program or command line.
        program: String,
        /// What went wrong.
        reason: String,
    },
}

impl Coded for RunError {
    fn code(&self) -> &'static str {
        match self {
            RunError::Spawn { .. } => "program_spawn_failed",
            RunError::Timeout { .. } => "program_timeout",
            RunError::Io { .. } => "program_io",
        }
    }
}

/// Why a tool call was refused. The string form is stable; scripts and the tape may match on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockCode {
    /// The call would write or read a guarded secret file (stage 2).
    GuardedFile,
    /// The command would do damage that cannot be undone (stage 3).
    CatastrophicCommand,
    /// The command performs an outward action blocked by configuration, such as `git push` under `--no-push` (stage 3).
    OutwardCommandBlocked,
    /// The command would dump unbounded output into agent context when `block_giant_dumps` is on (stage 3).
    GiantDumpBlocked,
    /// A rule in settings rejected the call (stage 5).
    RuleReject,
    /// A delegate program rejected the call by exiting with status 2 or more (stage 5).
    DelegateReject,
    /// A delegate program could not be run or did not finish. The gate fails closed (stage 5).
    DelegateFailed,
    /// A `PreToolUse` hook blocked the call (stage 6).
    HookBlock,
    /// The person was asked and said no, or closed the question.
    Denied,
    /// The call needed the person's approval and nobody could be asked.
    ApprovalUnavailable,
    /// The gate itself could not finish its checks. The call is refused rather than waved through.
    GateFailed,
}

impl BlockCode {
    /// The stable snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            BlockCode::GuardedFile => "guarded_file",
            BlockCode::CatastrophicCommand => "catastrophic_command",
            BlockCode::OutwardCommandBlocked => "outward_command_blocked",
            BlockCode::GiantDumpBlocked => "giant_dump_blocked",
            BlockCode::RuleReject => "rule_reject",
            BlockCode::DelegateReject => "delegate_reject",
            BlockCode::DelegateFailed => "delegate_failed",
            BlockCode::HookBlock => "hook_block",
            BlockCode::Denied => "denied",
            BlockCode::ApprovalUnavailable => "approval_unavailable",
            BlockCode::GateFailed => "gate_failed",
        }
    }
}

impl fmt::Display for BlockCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Coded for BlockCode {
    fn code(&self) -> &'static str {
        self.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_snake_case_and_match_serde() {
        let all = [
            BlockCode::GuardedFile,
            BlockCode::CatastrophicCommand,
            BlockCode::OutwardCommandBlocked,
            BlockCode::GiantDumpBlocked,
            BlockCode::RuleReject,
            BlockCode::DelegateReject,
            BlockCode::DelegateFailed,
            BlockCode::HookBlock,
            BlockCode::Denied,
            BlockCode::ApprovalUnavailable,
            BlockCode::GateFailed,
        ];
        for code in all {
            let text = code.as_str();
            assert!(
                text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{text}"
            );
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                serde_json::Value::String(text.to_string())
            );
            assert_eq!(code.code(), text);
        }
    }

    #[test]
    fn library_errors_carry_codes() {
        let bad = GateError::BadRule {
            index: 2,
            reason: "x".into(),
        };
        assert_eq!(bad.code(), "bad_gate_rule");
        assert!(bad.to_string().contains("rule 2"));
        let timeout = RunError::Timeout {
            program: "h".into(),
            timeout_ms: 5,
        };
        assert_eq!(timeout.code(), "program_timeout");
        assert!(!timeout.retryable());
    }
}

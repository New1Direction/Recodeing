//! The one check that a person may ask a swarm to run, in a copy of its own.

use super::roles::make_role;
use super::snapshot::{self, Snapshot};
use super::{
    CheckReport, SwarmCheck, SwarmError, SwarmOptions, SwarmUpdate, check_cancelled, in_background,
    progress,
};
use crate::AgentProfile;
use recode_core::{Provider, ToolCall, ToolOutput};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) async fn run_check(
    snapshot: &Snapshot,
    workspace: &Path,
    options: &SwarmOptions,
    check: &SwarmCheck,
    provider: Arc<dyn Provider>,
    after_repair: bool,
    update: &mut impl FnMut(SwarmUpdate<'_>),
) -> Result<CheckReport, SwarmError> {
    check_cancelled(options, workspace)?;
    let copied = snapshot.clone();
    let root = in_background(workspace, move || {
        if after_repair {
            snapshot::recheck_copy(&copied)
        } else {
            snapshot::check_copy(&copied)
        }
    })
    .await?;
    check_cancelled(options, workspace)?;
    // VM packaging can transform metadata; do not report a host-copy match as a guest match.
    let reference = if check.vm.is_none() {
        let (copied, source) = (snapshot.clone(), root.clone());
        let made = in_background(workspace, move || {
            snapshot::check_reference(&copied, &source, after_repair)
        });
        Some(made.await?)
    } else {
        None
    };
    check_cancelled(options, workspace)?;
    let role = if after_repair { "recheck" } else { "check" };
    let profile = AgentProfile::Normal;
    let (mut checker, take) =
        make_role(provider, profile, role, &root, workspace, options, update).await?;
    checker.set_execution_options(execution(snapshot, options, check, reference.as_ref()));
    let call = ToolCall {
        id: format!("user-{role}"),
        name: "execute_command".into(),
        input: serde_json::json!({"command":check.command,"timeout_ms":check.timeout_ms}),
    };
    let output = checker
        .run_explicit_tool(&call)
        .await
        .map_err(|source| SwarmError::Role {
            role,
            workspace: workspace.to_path_buf(),
            source,
        })?;
    let stage = if after_repair {
        progress::CheckedSnapshot::Recheck
    } else {
        progress::CheckedSnapshot::Initial
    };
    Ok(CheckReport {
        text: output.text(),
        is_error: output.is_error,
        take,
        stale: false,
        completed: is_completed(&output),
        snapshot_stage: reference.map(|_| stage),
    })
}

fn execution(
    snapshot: &Snapshot,
    options: &SwarmOptions,
    check: &SwarmCheck,
    reference: Option<&PathBuf>,
) -> recode_tools::ExecutionOptions {
    let copies = [&snapshot.project, &snapshot.base, &snapshot.work];
    recode_tools::ExecutionOptions {
        booth: if check.vm.is_some() {
            recode_tools::Booth::Vm
        } else {
            recode_tools::Booth::Required
        },
        launcher: check.launcher.clone(),
        protected_paths: copies.into_iter().chain(reference).cloned().collect(),
        read_allowed: None,
        vm: check.vm.clone(),
        cancel: options.cancel.clone(),
        fast_build_tools: false,
        skip_shell_change_report: false,
        // A swarm check always requires the sandbox; `--booth` does not change that.
        booth_unavailable_hint: None,
        ..Default::default()
    }
}

/// Exit 126/127 can describe a launcher failure, rather than a command that completed.
fn is_completed(output: &ToolOutput) -> bool {
    let code = output.data.get("exit_code").and_then(|code| code.as_i64());
    let is_unknown = output
        .data
        .get("outcome_unknown")
        .and_then(|it| it.as_bool())
        == Some(true);
    code.is_some_and(|code| (0..=125).contains(&code)) && !is_unknown
}

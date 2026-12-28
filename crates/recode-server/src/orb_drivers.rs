//! Starts a remote agent where it was asked for (`fly`, `ssh_docker`, `hosted_fleet`, `local_orb`) and
//! looks after it for as long as this program can.
//!
//! Each way says how it ended with [`Ended`], and [`Driver::run`] alone turns that into a state. So one
//! that never ran is `FAILED` or `NEEDS_CONFIG` whatever the way, and its trigger can start it again.

use super::orb_bundle::{
    WorkspaceBundle, commit_what_is_left, import_source_into_branch, pack_workspace_bundle,
    sendable,
};
use super::orb_settle::watch_file;
use super::orb_store::{
    READY_FOR_REVIEW, RUNNING, STOPPED, UNKNOWN, append_log, set_not_started, set_status,
    update_orb,
};
use super::{FleetConfig, FleetSecrets, OrbRecord, bin_exists, default_image};
use crate::project_fs::create_project_dir;
use crate::worktree_list;
use crate::{Shared, base64_text};
use recode_core::dollars::plain;
use recode_core::spend_ceiling::{self, MAX_COST_ENV};
use recode_ext::watch_lock::{Watch, finish};
use recode_tape::redact::redact_string;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

#[path = "orb_container.rs"]
mod orb_container;
#[path = "orb_hosted.rs"]
mod orb_hosted;
#[path = "orb_ssh.rs"]
mod orb_ssh;
#[path = "orb_ssh_command.rs"]
pub(super) mod orb_ssh_command;
pub(super) use orb_container::STOP_GRACE_SECONDS;
use orb_container::fly_script;
pub(super) use orb_ssh::fetch_from_host;
use orb_ssh_command::is_safe_ssh_host;

/// The most of a packed project that goes to Fly.io, in a variable.
const FLY_MOST: u64 = 48 * 1024;

/// How the start of an agent, or its work, ended.
pub(super) enum Ended {
    /// Nothing ran and nothing was spent. The text says why.
    NotStarted(String),
    /// The same, for want of a setting.
    NeedsConfig(String),
    /// The person stopped it before it began.
    StoppedFirst,
    /// That it begins could not be saved, so it was not started.
    NotSaved,
    /// It ran. This is its state now.
    In(&'static str),
}

/// One agent and what is needed to start it.
pub(super) struct Driver {
    pub(super) state: Arc<Shared>,
    pub(super) orb: OrbRecord,
    pub(super) config: FleetConfig,
    pub(super) secrets: FleetSecrets,
    pub(super) project: PathBuf,
    pub(super) log_file: PathBuf,
}

impl Driver {
    /// Starts the agent and stays with it. `watch` tells other dashboards that somebody does.
    pub(super) async fn run(self, watch: Watch) {
        match self.drive().await {
            Ended::NotStarted(why) => {
                self.log(&why);
                set_not_started(&self.state, &self.orb, "FAILED");
            }
            Ended::NeedsConfig(why) => {
                self.log(&why);
                set_not_started(&self.state, &self.orb, "NEEDS_CONFIG");
            }
            Ended::StoppedFirst => self.log("Nothing was started: it was stopped first."),
            Ended::NotSaved => {
                self.log("Nothing was started: that it runs could not be saved.");
                // The lock file stays, and the next look finds an agent that nobody began.
                return;
            }
            Ended::In(status) => {
                set_status(&self.state, &self.orb.id, status);
                if status != RUNNING && status != UNKNOWN {
                    self.log("The agent ended.");
                }
            }
        }
        if let Some(file) = watch_file(&self.state, &self.orb.id) {
            finish(&file, watch);
        }
    }

    async fn drive(&self) -> Ended {
        if let Err(why) = self.is_set_up() {
            return Ended::NeedsConfig(why);
        }
        let packed = match pack_workspace_bundle(&self.project, &self.orb.id).await {
            Ok(packed) => packed,
            Err(error) => {
                return Ended::NotStarted(format!(
                    "Nothing was started: the project could not be packed ({error})."
                ));
            }
        };
        self.log(&format!(
            "Packed Git teleport bundle ({} bytes, dirty_edits={}, snapshot={}).",
            packed.bundle_bytes,
            packed.included_dirty,
            &packed.snapshot_sha[..packed.snapshot_sha.len().min(8)]
        ));
        for left_out in &packed.left_out {
            self.log(&format!("The agent does not get this: {left_out}."));
        }
        match self.orb.driver.as_str() {
            "fly" => self.on_fly(&packed).await,
            "ssh_docker" => self.over_ssh(&packed).await,
            "hosted_fleet" => self.on_a_fleet(&packed).await,
            _ => self.here(&packed).await,
        }
    }

    /// What is missing under **Connect** for the way that was chosen.
    fn is_set_up(&self) -> Result<(), String> {
        let config = &self.config;
        match self.orb.driver.as_str() {
            "fly" if config.fly_app.trim().is_empty() => {
                return Err("Error: Fly.io app name is not configured yet (open Remote agents -> Zero-Setup Cloud Connect).".into());
            }
            "ssh_docker" if config.ssh_host.trim().is_empty() => {
                return Err("Error: SSH Docker host not configured.".into());
            }
            "ssh_docker" if !is_safe_ssh_host(&config.ssh_host) => {
                return Err("Error: the SSH Docker host starts with `-`, so ssh would read it as an option. Nothing was run.".into());
            }
            "fly" | "ssh_docker" if config.orb_image == default_image() => {
                return Err(format!(
                    "Error: `{}` has no `recode`, so an agent cannot run in it. Build an image from packaging/orb/Dockerfile and set it under Connect.",
                    config.orb_image
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn log(&self, line: &str) {
        append_log(&self.log_file, line);
    }

    fn log_output(&self, output: &[u8]) {
        let said = redact_string(&String::from_utf8_lossy(output)).0;
        if !said.trim().is_empty() {
            self.log(&said);
        }
    }

    /// From here on it is running, unless the person stopped it before it began.
    fn begins(&self) -> Result<(), Ended> {
        let begins = update_orb(&self.state, &self.orb.id, |orb| {
            let goes_on = orb.status != STOPPED;
            if goes_on {
                orb.status = RUNNING.to_owned();
            }
            goes_on
        });
        match begins {
            Some(true) => Ok(()),
            Some(false) => Err(Ended::StoppedFirst),
            None => Err(Ended::NotSaved),
        }
    }

    async fn on_fly(&self, packed: &WorkspaceBundle) -> Ended {
        let (orb, app) = (&self.orb, &self.config.fly_app);
        let project = match sendable(packed, Some(FLY_MOST)) {
            Ok(bytes) => base64_text::encode(&bytes),
            Err(why) => return Ended::NotStarted(why),
        };
        let bin = if bin_exists("flyctl").await {
            "flyctl"
        } else {
            "fly"
        };
        self.log(&format!(
            "Teleporting bundle to ephemeral Fly.io Debian machine `{app}` (region `{}`)...",
            orb.region
        ));
        if let Err(ended) = self.begins() {
            return ended;
        }
        let name = container_name(&orb.id);
        let mut command = Command::new(bin);
        command.args(["machine", "run", &self.config.orb_image, "--rm"]);
        command.args(["--name", &name, "--app", app, "--region", &orb.region]);
        for variable in [
            format!("RECODE_ORB_MAX_COST={}", plain(self.orb.cap_micro_usd())),
            format!("RECODE_ORB_BRANCH={}", orb.branch),
            format!("RECODE_ORB_PROMPT={}", orb.prompt),
            format!("RECODE_BUNDLE_B64={project}"),
        ] {
            command.arg("--env").arg(variable);
        }
        command.args(["--", "sh", "-lc", &fly_script()]);
        if !self.secrets.fly_api_token.is_empty() {
            command.env("FLY_API_TOKEN", &self.secrets.fly_api_token);
        }
        match command.stdin(Stdio::null()).output().await {
            Ok(out) if out.status.success() => {
                self.log_output(&out.stdout);
                self.log(&format!("The machine `{name}` has started. Fly.io does not tell Recodeing when the task ends, and nothing comes back by itself: follow it with `fly logs --app {app}`."));
                Ended::In(RUNNING)
            }
            Ok(out) => {
                self.log_output(&out.stderr);
                self.log(&format!("`{bin}` ended with an error, and the machine may have started all the same. Look for `{name}` with `fly machine list --app {app}`."));
                Ended::In(UNKNOWN)
            }
            Err(error) => Ended::NotStarted(format!(
                "Nothing was started: `{bin}` could not be ({error})."
            )),
        }
    }

    /// A worktree of the project at the commit `start`, among the temporary files.
    async fn worktree_at(&self, start: &str) -> Result<PathBuf, String> {
        // The person can keep those on another disk, behind a link. Any other link was made by a command.
        let temp = std::env::temp_dir().canonicalize();
        let temp = temp.map_err(|error| format!("the folder for temporary files: {error}"))?;
        let folder =
            create_project_dir(&temp, Path::new(worktree_list::OF_ORBS))?.join(&self.orb.id);
        worktree_list::add(&self.project, &self.orb.branch, &folder, start).await?;
        Ok(folder)
    }

    /// In a Git worktree on this computer.
    async fn here(&self, packed: &WorkspaceBundle) -> Ended {
        let folder = match self.worktree_at(&packed.snapshot_sha).await {
            Ok(folder) => folder,
            Err(why) => return Ended::NotStarted(format!("Nothing was started: {why}")),
        };
        self.log(&format!(
            "Isolated git worktree ready at `{}` on branch `{}` (dirty state preserved).",
            folder.display(),
            self.orb.branch
        ));
        update_orb(&self.state, &self.orb.id, |orb| {
            orb.worktree_dir = Some(folder.to_string_lossy().into_owned());
        });
        if let Err(ended) = self.begins() {
            return ended;
        }
        let micro_usd = self.orb.cap_micro_usd();
        match run_here(&self.state, &self.orb, &folder, &self.log_file, micro_usd).await {
            Ok(succeeded) => {
                keep_its_work(
                    &self.state,
                    &self.project,
                    &self.orb,
                    &folder,
                    &self.log_file,
                )
                .await;
                Ended::In(if succeeded {
                    "COMPLETED"
                } else {
                    READY_FOR_REVIEW
                })
            }
            Err(error) => Ended::NotStarted(format!("The agent could not be started: {error}")),
        }
    }
}

/// Puts what an agent on this computer did on its branch, once it has ended.
pub(super) async fn keep_its_work(
    state: &Shared,
    project: &Path,
    orb: &OrbRecord,
    folder: &Path,
    log: &Path,
) {
    let place = folder.display();
    match commit_what_is_left(project, folder).await {
        Ok(left_out) => {
            for left_out in left_out {
                append_log(
                    log,
                    &format!("Only in `{place}`, not on its branch: {left_out}."),
                );
            }
        }
        Err(error) => append_log(
            log,
            &format!("What it changed is not on its branch yet, only in `{place}`: {error}"),
        ),
    }
    // Anchor worktree import to `project`, never reading `<worktree>/.git`.
    let landed = import_source_into_branch(project, folder, &orb.branch).await;
    let commit = match landed {
        Ok(landed) => {
            append_log(log, &landed.said());
            Some(landed.commit)
        }
        Err(error) => {
            append_log(log, &format!("Its commits are only in `{place}`: {error}"));
            None
        }
    };
    update_orb(state, &orb.id, |orb| {
        orb.remote_ref = commit;
        orb.pid = None;
    });
}

/// How an agent on this computer is started, before its task. `orb_stop.rs` knows it by this.
pub(super) const AGENT_ARGS: [&str; 3] = ["--full-auto", "--no-push", "-p"];

/// What the container or machine of agent `id` is called.
pub(super) fn container_name(id: &str) -> String {
    format!("recode-{}", id.replace('_', "-"))
}

/// Runs the agent in `folder` until it ends. Says whether it ended well.
async fn run_here(
    state: &Shared,
    orb: &OrbRecord,
    folder: &Path,
    log_file: &Path,
    micro_usd: u64,
) -> std::io::Result<bool> {
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file)?;
    // This one inherits the dashboard's environment, whose ceiling holds too.
    let ceiling = spend_ceiling::for_child(micro_usd, std::env::var_os(MAX_COST_ENV).as_deref());
    let (mut agent, _held) = state.agent_in(folder)?;
    // Ctrl-C in the dashboard's terminal is for the dashboard: the agent goes on without it.
    #[cfg(unix)]
    agent.process_group(0);
    let mut child = agent
        .args(AGENT_ARGS)
        .arg(&orb.prompt)
        .env(MAX_COST_ENV, &ceiling)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?;
    let pid = child.id();
    let may_go_on = update_orb(state, &orb.id, |r| {
        r.pid = pid;
        r.status != STOPPED
    });
    if may_go_on != Some(true) {
        child.kill().await?;
    }
    Ok(child.wait().await?.success())
}

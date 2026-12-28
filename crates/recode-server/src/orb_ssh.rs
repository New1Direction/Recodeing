//! A remote agent in a container on a Docker host that is reached over SSH.
//!
//! # Limits
//!
//! - What comes back stays in `~/recode-orbs` on the host as well.
//! - When the connection ends first, the agent goes on there, and its work is fetched when the person
//!   asks for it.

use super::super::orb_bundle::{
    WorkspaceBundle, bundles, import_source_into_branch, returned_bundle, sendable,
};
use super::super::orb_store::{UNKNOWN, update_orb};
use super::orb_ssh_command::{
    SshOrbRun, check_line, create_line, download_line, is_safe_ssh_host, pull_line, start_line,
    state_after_ssh, stop_line, upload_line, work_of,
};
use super::{Driver, Ended, container_name};
use recode_tape::redact::redact_string;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const OPTIONS: [&str; 4] = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"];

impl Driver {
    pub(super) async fn over_ssh(&self, packed: &WorkspaceBundle) -> Ended {
        let (orb, host, image) = (&self.orb, &self.config.ssh_host, &self.config.orb_image);
        let project = match sendable(packed, None) {
            Ok(bytes) => bytes,
            Err(why) => return Ended::NotStarted(why),
        };
        self.log(&format!(
            "Streaming Git bundle over SSH to `{host}` and launching isolated container..."
        ));
        let name = container_name(&orb.id);
        let create = create_line(&SshOrbRun {
            id: &orb.id,
            name: &name,
            image,
            max_cost_micro_usd: self.orb.cap_micro_usd(),
            branch: &orb.branch,
            prompt: &orb.prompt,
        });
        for (line, input) in [
            (pull_line(image), Vec::new()),
            (check_line(image), Vec::new()),
            (upload_line(&orb.id), project),
            (create, Vec::new()),
        ] {
            if let Err(why) = ask(host, &line, &input).await {
                return Ended::NotStarted(format!("Nothing was started: {why}"));
            }
        }
        if let Err(ended) = self.begins() {
            if let Err(why) = ask(host, &stop_line(&name), &[]).await {
                self.log(&format!("The container `{name}` on the host was made and not started. It could not be removed: {why}"));
            }
            return ended;
        }
        let ran = Command::new("ssh")
            .args(OPTIONS)
            .args([host, &start_line(&orb.id, &name)])
            .stdin(Stdio::null())
            .output()
            .await;
        let ran = match ran {
            Ok(ran) => ran,
            Err(error) => {
                return Ended::NotStarted(format!(
                    "Nothing was started: `ssh` could not be ({error})."
                ));
            }
        };
        self.log_output(&ran.stdout);
        self.log_output(&ran.stderr);
        match state_after_ssh(ran.status.code()) {
            None => Ended::NotStarted(
                "Nothing was started: the agent did not begin in its container.".into(),
            ),
            Some(UNKNOWN) => {
                self.log(&format!("The connection ended, and the container may go on. What it changes will be in `{}` on the host: Pull & Tour Branch fetches it once it is there.", work_of(&orb.id)));
                Ended::In(UNKNOWN)
            }
            // One that ended with an error, or that was stopped, has changed something too.
            Some(status) => {
                self.bring_back(host).await;
                Ended::In(status)
            }
        }
    }

    async fn bring_back(&self, host: &str) {
        let landed = match fetch_from_host(host, &self.orb.id).await {
            Ok(bundle) => import_source_into_branch(&self.project, &bundle, &self.orb.branch).await,
            Err(why) => Err(why),
        };
        match landed {
            Ok(landed) => {
                self.log(&landed.said());
                update_orb(&self.state, &self.orb.id, |orb| {
                    orb.remote_ref = Some(landed.commit);
                });
            }
            Err(why) => self.log(&format!(
                "What it changed did not come back: {why}. If there is any, it is in `{}` on the host.",
                work_of(&self.orb.id)
            )),
        }
    }
}

/// Brings the work of the agent `id` from `host` to this machine.
pub(in super::super) async fn fetch_from_host(host: &str, id: &str) -> Result<PathBuf, String> {
    if !is_safe_ssh_host(host) {
        return Err("the SSH Docker host is not set".into());
    }
    let bytes = ask(host, &download_line(id), &[]).await?;
    if bytes.is_empty() {
        return Err("the host has no work of it".into());
    }
    let bundle = returned_bundle(id);
    bundles()
        .map_err(|error| error.to_string())
        .and_then(|bundles| recode_tools::write_bytes(&bundles, &bundle, &bytes))
        .map_err(|error| format!("it could not be saved here ({error})"))?;
    Ok(bundle)
}

/// Runs `line` on `host`, gives it `input` and takes what it prints. The error is the last thing it said.
async fn ask(host: &str, line: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("ssh")
        .args(OPTIONS)
        .args([host, line])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("`ssh` could not be started ({error})"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // When this fails, the program has ended, and its last words say why.
        let _ = stdin.write_all(input).await;
    }
    let done = child
        .wait_with_output()
        .await
        .map_err(|error| error.to_string())?;
    if done.status.success() {
        return Ok(done.stdout);
    }
    let said = redact_string(&String::from_utf8_lossy(&done.stderr)).0;
    Err(said.lines().last().unwrap_or("the host refused").to_owned())
}

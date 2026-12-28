//! Stopping a remote agent, and saying so only when it has stopped.
//!
//! # Limits
//!
//! - A Fly.io machine and an agent on a hosted fleet cannot be stopped from here. The person is told
//!   where to do it and what the agent can still spend.
//! - An agent that version 1.31.0 or earlier started on an SSH Docker host cannot be found there: neither
//!   the host nor a name for its container was noted.
//! - An agent on this computer is found by its process number and by how it was started. The programs
//!   it started itself are its own to end.

use super::orb_drivers::{AGENT_ARGS, STOP_GRACE_SECONDS, container_name, orb_ssh_command};
use super::orb_store::{READY_FOR_REVIEW, RUNNING, STOPPED, UNKNOWN};
use super::{FleetConfig, OrbRecord};
use recode_core::dollars::{Digits, dollars};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const LOOKS: u32 = 50;
const BETWEEN_LOOKS: Duration = Duration::from_millis(100);
/// Longer than `docker stop` waits for the agent's work to be saved.
const SSH_LIMIT: Duration = Duration::from_secs(STOP_GRACE_SECONDS + 35);

/// Stops `orb`. The error says why it may still run and what to do.
pub(super) async fn stop(orb: &OrbRecord, config: &FleetConfig) -> Result<(), String> {
    let may_spend = format!(
        "It can go on until its task ends or it has spent {}.",
        dollars(orb.cap_micro_usd(), Digits::Exact)
    );
    match orb.driver.as_str() {
        "fly" => Err(format!(
            "Recodeing cannot stop a Fly.io machine. {may_spend} To end it now, find `{}` with `fly machine list --app {app}` and run `fly machine stop ID --app {app}`.",
            container_name(&orb.id),
            app = orb.place.as_deref().unwrap_or(&config.fly_app),
        )),
        "hosted_fleet" => Err(format!(
            "Recodeing cannot stop an agent on a hosted fleet. {may_spend} Stop `{}` there.",
            orb.id
        )),
        "ssh_docker" => stop_container(orb)
            .await
            .map_err(|why| format!("The container may still run: {why}. {may_spend}")),
        _ => match orb.pid {
            Some(pid) => stop_process(pid)
                .await
                .map_err(|why| format!("{why} {may_spend}")),
            None => Ok(()),
        },
    }
}

/// What becomes of an agent that is `status` once it was asked to stop, when that is something else. `has_ended` is whether
/// it does not run any more.
pub(super) fn state_after(status: &str, has_ended: bool) -> Option<&'static str> {
    match (status, has_ended) {
        (RUNNING | UNKNOWN, false) => Some(UNKNOWN),
        // Its driver can have seen the end first, and takes it for one that the agent came to by itself.
        (RUNNING | UNKNOWN | READY_FOR_REVIEW, true) => Some(STOPPED),
        // It has done its task in the meantime, and then that is what happened.
        _ => None,
    }
}

/// The host that `orb` was started on. The one under **Connect** may be another by now, and
/// `docker stop` there finds nothing, which looks like an agent that has ended.
fn its_host(orb: &OrbRecord) -> Result<&str, String> {
    let host = orb.place.as_deref();
    host.filter(|host| orb_ssh_command::is_safe_ssh_host(host)).ok_or_else(|| {
        "an earlier version started it and did not note where. `docker ps` on that host shows it, and `docker stop` ends it".into()
    })
}

async fn stop_container(orb: &OrbRecord) -> Result<(), String> {
    let host = its_host(orb)?;
    let asked = Command::new("ssh")
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(host)
        .arg(orb_ssh_command::stop_line(&container_name(&orb.id)))
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(SSH_LIMIT, asked).await {
        Err(_) => Err("the host did not answer in time".into()),
        Ok(Err(error)) => Err(format!("`ssh` could not be started ({error})")),
        Ok(Ok(done)) if done.status.success() => Ok(()),
        Ok(Ok(done)) => {
            let said = recode_tape::redact::redact_string(&String::from_utf8_lossy(&done.stderr)).0;
            Err(said.lines().last().unwrap_or("`docker stop` failed").into())
        }
    }
}

/// Whether process `pid` is an agent of ours. After a restart the number may be another program's.
pub(super) async fn is_an_agent(pid: u32) -> Result<bool, String> {
    let shown = Command::new("ps")
        .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| {
            format!(
                "Whether process {pid} still runs is unknown: `ps` could not be started ({error})."
            )
        })?;
    // It says nothing when there is no such process, and why when it cannot look.
    let problem = String::from_utf8_lossy(&shown.stderr);
    if let Some(problem) = problem.lines().find(|line| !line.trim().is_empty()) {
        return Err(format!(
            "Whether process {pid} still runs is unknown: {problem}."
        ));
    }
    let started_as = format!(" {} ", AGENT_ARGS.join(" "));
    Ok(String::from_utf8_lossy(&shown.stdout).contains(&started_as))
}

async fn stop_process(pid: u32) -> Result<(), String> {
    if !is_an_agent(pid).await? {
        return Ok(());
    }
    let asked = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    if let Err(error) = asked {
        return Err(format!("`kill` could not be started ({error})."));
    }
    for _ in 0..LOOKS {
        if !is_an_agent(pid).await? {
            return Ok(());
        }
        tokio::time::sleep(BETWEEN_LOOKS).await;
    }
    Err(format!(
        "Process {pid} was asked to end and still runs. `kill -9 {pid}` ends it."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_that_was_stopped_is_not_said_to_have_ended_by_itself() {
        for (status, has_ended, then) in [
            (RUNNING, true, Some(STOPPED)),
            (UNKNOWN, true, Some(STOPPED)),
            (READY_FOR_REVIEW, true, Some(STOPPED)),
            ("COMPLETED", true, None),
            (RUNNING, false, Some(UNKNOWN)),
            (READY_FOR_REVIEW, false, None),
            ("COMPLETED", false, None),
        ] {
            assert_eq!(state_after(status, has_ended), then, "{status} {has_ended}");
        }
    }

    #[test]
    fn an_agent_is_stopped_on_the_host_it_was_started_on() {
        let orb = |place: Option<&str>| -> OrbRecord {
            let orb = serde_json::json!({
                "id": "orb_1", "title": "t", "prompt": "p", "driver": "ssh_docker", "status": "RUNNING",
                "repo": "r", "branch": "orb/1", "region": "", "spend_cap_usd": 5.0,
                "close_laptop_safe": true, "source": "manual", "created_unix": 1, "place": place,
            });
            serde_json::from_value(orb).unwrap()
        };
        // 2.01 dollars are a little less in binary, and cut off that was one micro-dollar too few.
        let odd = OrbRecord {
            spend_cap_usd: 2.01,
            ..orb(None)
        };
        assert_eq!(odd.cap_micro_usd(), 2_010_000);
        assert_eq!(its_host(&orb(Some("me@first"))), Ok("me@first"));
        assert!(its_host(&orb(None)).unwrap_err().contains("docker ps"));
        assert!(its_host(&orb(Some("-oProxyCommand=x"))).is_err());
    }
}

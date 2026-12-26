//! Execution drivers for remote agents (`fly`, `ssh_docker`, `hosted_fleet`, `local_orb`),
//! wired with zero-mutation Git-Bundle State Teleportation (`orb_bundle`).

use super::orb_bundle::{import_source_into_branch, pack_workspace_bundle};
use super::{FleetConfig, FleetSecrets, OrbRecord, bin_exists, update_orb};
use crate::Shared;
use recode_tape::redact::redact_string;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[path = "orb_ssh_command.rs"]
mod orb_ssh_command;
use orb_ssh_command::{SshOrbRun, docker_run_line, download_line, is_safe_ssh_host, upload_line};

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() {
            input[i + 1] as u32
        } else {
            0
        };
        let b2 = if i + 2 < input.len() {
            input[i + 2] as u32
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((triple >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3f) as usize]));
        out.push(if i + 1 < input.len() {
            char::from(TABLE[((triple >> 6) & 0x3f) as usize])
        } else {
            '='
        });
        out.push(if i + 2 < input.len() {
            char::from(TABLE[(triple & 0x3f) as usize])
        } else {
            '='
        });
        i += 3;
    }
    out
}

pub(super) async fn run_orb_driver(
    state: &Arc<Shared>,
    orb: OrbRecord,
    cfg: FleetConfig,
    secrets: FleetSecrets,
    project: PathBuf,
    log_file: PathBuf,
) {
    let micro_usd = (orb.spend_cap_usd * 1_000_000.0) as u64;
    // Given as an option: a Recodeing that is too old to keep the limit then refuses to start.
    let max_cost = crate::walkaway::cost::dollars(micro_usd);
    let append_log = |line: &str| {
        if let Ok(mut existing) =
            fs::read_to_string(&log_file).or_else(|_| Ok::<_, ()>(String::new()))
        {
            existing.push_str(line);
            if !line.ends_with('\n') {
                existing.push('\n');
            }
            let _ = fs::write(&log_file, existing);
        }
    };

    update_orb(state, &orb.id, |o| o.status = "RUNNING".into());

    let packed = pack_workspace_bundle(&project, &orb.id).await.ok();
    if let Some(ref b) = packed {
        append_log(&format!(
            "Packed Git teleport bundle ({} bytes, dirty_edits={}, snapshot={}).",
            b.bundle_bytes,
            b.included_dirty,
            &b.snapshot_sha[..b.snapshot_sha.len().min(8)]
        ));
    }

    match orb.driver.as_str() {
        "fly" => {
            if cfg.fly_app.trim().is_empty() {
                append_log(
                    "Error: Fly.io app name is not configured yet (open Remote agents -> Zero-Setup Cloud Connect).",
                );
                update_orb(state, &orb.id, |o| o.status = "NEEDS_CONFIG".into());
                return;
            }
            append_log(&format!(
                "Teleporting bundle to ephemeral Fly.io Debian machine `{}` (region `{}`)...",
                cfg.fly_app, orb.region
            ));
            let bin = if bin_exists("flyctl").await {
                "flyctl"
            } else {
                "fly"
            };
            let inline_b64 = packed
                .as_ref()
                .filter(|b| b.bundle_bytes <= 48 * 1024)
                .and_then(|b| fs::read(&b.bundle_path).ok())
                .map(|bytes| encode_base64(&bytes))
                .unwrap_or_default();

            let remote_script = "set -e; mkdir -p /tmp/orb-work && cd /tmp/orb-work; \
                if [ -n \"$RECODE_BUNDLE_B64\" ]; then echo \"$RECODE_BUNDLE_B64\" | base64 -d > /tmp/in.bundle && git clone /tmp/in.bundle repo && cd repo && git checkout -B \"$RECODE_ORB_BRANCH\"; fi; \
                if command -v recode >/dev/null 2>&1; then recode --full-auto --no-push --max-cost \"$RECODE_ORB_MAX_COST\" -p \"$RECODE_ORB_PROMPT\"; else echo 'Remote agent VM booted; install the recode-orb image (packaging/orb/Dockerfile) for full agent execution.'; fi";

            let mut cmd = Command::new(bin);
            cmd.args([
                "machine",
                "run",
                &cfg.orb_image,
                "--rm",
                "--app",
                &cfg.fly_app,
                "--region",
                &orb.region,
                "--env",
                &format!("RECODE_ORB_MAX_COST={max_cost}"),
                "--env",
                &format!("RECODE_ORB_BRANCH={}", orb.branch),
                "--env",
                &format!("RECODE_ORB_PROMPT={}", orb.prompt),
                "--env",
                &format!("RECODE_BUNDLE_B64={inline_b64}"),
                "--",
                "sh",
                "-lc",
                remote_script,
            ])
            .stdin(Stdio::null());
            if !secrets.fly_api_token.is_empty() {
                cmd.env("FLY_API_TOKEN", &secrets.fly_api_token);
            }
            match cmd.output().await {
                Ok(out) if out.status.success() => {
                    append_log(&redact_string(&String::from_utf8_lossy(&out.stdout)).0);
                    update_orb(state, &orb.id, |o| o.status = "COMPLETED".into());
                }
                Ok(out) => {
                    append_log(&redact_string(&String::from_utf8_lossy(&out.stderr)).0);
                    update_orb(state, &orb.id, |o| o.status = "FAILED".into());
                }
                Err(e) => {
                    append_log(&format!("flyctl execution failed: {e}"));
                    update_orb(state, &orb.id, |o| o.status = "FAILED".into());
                }
            }
        }
        "ssh_docker" => {
            if cfg.ssh_host.trim().is_empty() {
                append_log("Error: SSH Docker host not configured.");
                update_orb(state, &orb.id, |o| o.status = "NEEDS_CONFIG".into());
                return;
            }
            if !is_safe_ssh_host(&cfg.ssh_host) {
                append_log(
                    "Error: the SSH Docker host starts with `-`, so ssh would read it as an option. Nothing was run.",
                );
                update_orb(state, &orb.id, |o| o.status = "NEEDS_CONFIG".into());
                return;
            }
            append_log(&format!(
                "Streaming Git bundle over SSH to `{}` and launching isolated container...",
                cfg.ssh_host
            ));
            let in_bytes = packed
                .as_ref()
                .and_then(|b| fs::read(&b.bundle_path).ok())
                .unwrap_or_default();
            let remote_in = format!("/tmp/{}-in.bundle", orb.id);
            let remote_out = format!("/tmp/{}-out.bundle", orb.id);

            if !in_bytes.is_empty()
                && let Ok(mut upload) = Command::new("ssh")
                    .args([
                        "-o",
                        "BatchMode=yes",
                        "-o",
                        "ConnectTimeout=10",
                        &cfg.ssh_host,
                        &upload_line(&remote_in),
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            {
                if let Some(mut sin) = upload.stdin.take() {
                    let _ = sin.write_all(&in_bytes).await;
                }
                let _ = upload.wait().await;
            }

            let remote_line = docker_run_line(&SshOrbRun {
                image: &cfg.orb_image,
                max_cost: &max_cost,
                bundle_in: &remote_in,
                bundle_out: &remote_out,
                branch: &orb.branch,
                prompt: &orb.prompt,
            });
            let out = Command::new("ssh")
                .args([
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "ConnectTimeout=10",
                    &cfg.ssh_host,
                    &remote_line,
                ])
                .stdin(Stdio::null())
                .output()
                .await;

            match out {
                Ok(o) if o.status.success() => {
                    append_log(&redact_string(&String::from_utf8_lossy(&o.stdout)).0);
                    if let Ok(dl) = Command::new("ssh")
                        .args([
                            "-o",
                            "BatchMode=yes",
                            &cfg.ssh_host,
                            &download_line(&remote_out),
                        ])
                        .stdin(Stdio::null())
                        .output()
                        .await
                        && dl.status.success()
                        && !dl.stdout.is_empty()
                    {
                        let local_out = std::env::temp_dir()
                            .join("recode-orb-bundles")
                            .join(format!("{}-out.bundle", orb.id));
                        if fs::write(&local_out, &dl.stdout).is_ok()
                            && let Ok(sha) =
                                import_source_into_branch(&project, &local_out, &orb.branch).await
                        {
                            append_log(&format!(
                                "Teleported remote commits back to local branch `{}` ({sha}).",
                                orb.branch
                            ));
                            update_orb(state, &orb.id, |r| r.remote_ref = Some(sha.clone()));
                        }
                    }
                    update_orb(state, &orb.id, |r| r.status = "COMPLETED".into());
                }
                Ok(o) => {
                    append_log(&redact_string(&String::from_utf8_lossy(&o.stderr)).0);
                    update_orb(state, &orb.id, |r| r.status = "FAILED".into());
                }
                Err(e) => {
                    append_log(&format!("SSH dispatch failed: {e}"));
                    update_orb(state, &orb.id, |r| r.status = "FAILED".into());
                }
            }
        }
        "hosted_fleet" => {
            let endpoint = if !cfg.hosted_endpoint.is_empty() {
                cfg.hosted_endpoint.clone()
            } else {
                std::env::var("RECODE_FLEET_URL").unwrap_or_default()
            };
            let url = format!("{}/v1/orbs", endpoint.trim_end_matches('/'));
            let bundle_b64 = packed
                .as_ref()
                .filter(|b| b.bundle_bytes <= 512 * 1024)
                .and_then(|b| fs::read(&b.bundle_path).ok())
                .map(|bytes| encode_base64(&bytes));
            append_log(&format!(
                "Submitting thread + Git bundle to Hosted Fleet `{url}`..."
            ));
            let payload = json!({
                "orb_id": orb.id,
                "repo": orb.repo,
                "branch": orb.branch,
                "prompt": orb.prompt,
                "spend_cap_micro_usd": micro_usd,
                "git_bundle_base64": bundle_b64,
            });
            let mut curl = Command::new("curl");
            curl.args([
                "-fsSL",
                "-m",
                "20",
                "-X",
                "POST",
                "-H",
                "Content-Type: application/json",
            ]);
            if !secrets.hosted_api_token.is_empty() {
                curl.arg("-H").arg(format!(
                    "Authorization: Bearer {}",
                    secrets.hosted_api_token
                ));
            }
            curl.arg("-d")
                .arg(payload.to_string())
                .arg(&url)
                .stdin(Stdio::null());
            match curl.output().await {
                Ok(o) if o.status.success() => {
                    append_log(&redact_string(&String::from_utf8_lossy(&o.stdout)).0);
                    update_orb(state, &orb.id, |r| r.status = "RUNNING".into());
                }
                Ok(o) => {
                    append_log(&redact_string(&String::from_utf8_lossy(&o.stderr)).0);
                    update_orb(state, &orb.id, |r| r.status = "FAILED".into());
                }
                Err(e) => {
                    append_log(&format!("Hosted fleet request failed: {e}"));
                    update_orb(state, &orb.id, |r| r.status = "FAILED".into());
                }
            }
        }
        _ => {
            let wt_base = std::env::temp_dir().join("recode-orbs");
            let _ = fs::create_dir_all(&wt_base);
            let wt_dir = wt_base.join(&orb.id);
            let base_rev = packed
                .as_ref()
                .map(|b| b.snapshot_sha.as_str())
                .unwrap_or("HEAD");
            let added = Command::new("git")
                .arg("-C")
                .arg(&project)
                .args(["worktree", "add", "-B", &orb.branch])
                .arg(&wt_dir)
                .arg(base_rev)
                .stdin(Stdio::null())
                .output()
                .await;
            match added {
                Ok(o) if o.status.success() => {
                    append_log(&format!(
                        "Isolated git worktree ready at `{}` on branch `{}` (dirty state preserved).",
                        wt_dir.display(),
                        orb.branch
                    ));
                    update_orb(state, &orb.id, |r| {
                        r.worktree_dir = Some(wt_dir.to_string_lossy().into_owned());
                    });
                    let exe = state.config.executable.clone();
                    if exe.is_file() {
                        let log_append = fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&log_file);
                        if let Ok(file_out) = log_append
                            && let Ok(file_err) = file_out.try_clone()
                        {
                            let child = Command::new(exe)
                                .arg("--full-auto")
                                .arg("--no-push")
                                .args(["--max-cost", &max_cost])
                                .arg("-p")
                                .arg(&orb.prompt)
                                .current_dir(&wt_dir)
                                .stdin(Stdio::null())
                                .stdout(Stdio::from(file_out))
                                .stderr(Stdio::from(file_err))
                                .spawn();
                            if let Ok(mut c) = child {
                                let pid = c.id();
                                update_orb(state, &orb.id, |r| r.pid = pid);
                                let ok = c.wait().await.is_ok_and(|s| s.success());
                                let sha = import_source_into_branch(&project, &wt_dir, &orb.branch)
                                    .await
                                    .ok();
                                update_orb(state, &orb.id, |r| {
                                    r.status = if ok {
                                        "COMPLETED".into()
                                    } else {
                                        "READY_FOR_REVIEW".into()
                                    };
                                    r.remote_ref = sha.clone();
                                    r.pid = None;
                                });
                                return;
                            }
                        }
                    }
                    update_orb(state, &orb.id, |r| r.status = "READY_FOR_REVIEW".into());
                }
                Ok(o) => {
                    append_log(&redact_string(&String::from_utf8_lossy(&o.stderr)).0);
                    update_orb(state, &orb.id, |r| r.status = "FAILED".into());
                }
                Err(e) => {
                    append_log(&format!("git worktree failed: {e}"));
                    update_orb(state, &orb.id, |r| r.status = "FAILED".into());
                }
            }
        }
    }
}

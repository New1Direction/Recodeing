//! orbd-runner: connect a machine you own to an ImOrb control host.
//!
//!   orbd-runner enroll --control http://HOST:PORT --token orbdrt1.… --name m4 [--state-dir DIR]
//!   orbd-runner run [--state-dir DIR] [--max-concurrent N]
//!   orbd-runner probe
//!   orbd-runner identity [--state-dir DIR]
use anyhow::{bail, Context, Result};
use orbd_runner::{daemon, proto};
use std::path::PathBuf;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state = arg(&args, "--state-dir").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".orbd-runner")
    });
    let max: usize = arg(&args, "--max-concurrent").map(|v| v.parse()).transpose()?.unwrap_or(1).clamp(1, 16);
    match args.first().map(String::as_str) {
        Some("enroll") => {
            let control = arg(&args, "--control").context("--control http://HOST:PORT is required")?;
            let token = match arg(&args, "--token") {
                Some(t) => t,
                None => {
                    let mut t = String::new();
                    std::io::stdin().read_line(&mut t)?;
                    t.trim().to_string()
                }
            };
            let name = arg(&args, "--name").unwrap_or_else(|| "runner".into());
            let id = daemon::enroll(&control, &token, &name, &state, max)?;
            println!("enrolled as {} ({}); host key fingerprint {}", id.runner_id, id.name, proto::fingerprint(&id.host_public_key));
        }
        Some("run") => {
            let d = daemon::Daemon::new(state, max)?;
            d.run()?;
        }
        Some("probe") => println!("{}", serde_json::to_string_pretty(&daemon::probe(max))?),
        Some("identity") => {
            let id = daemon::Identity::load(&state)?;
            println!("{} {} control={} host_fingerprint={}", id.runner_id, id.name, id.control, proto::fingerprint(&id.host_public_key));
        }
        _ => bail!("usage: orbd-runner enroll|run|probe|identity [--state-dir DIR]"),
    }
    Ok(())
}

//! Headless cloud daemon mode (`recode cloud serve|status|init-systemd`).
//!
//! Runs the Bots controller and authenticated dashboard continuously on a Linux cloud host behind
//! Tailscale (`tailscale serve`) with a persistent `0600` bearer token and explicit HTTPS origin
//! allowlist, so you can send work from your phone, close your laptop, and receive push alerts.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::paths::Dirs;
use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

const DEFAULT_CLOUD_PORT: u16 = 7842;

#[derive(clap::Args)]
pub struct CloudArgs {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
pub enum Action {
    /// Run Recodeing + Bots controller continuously for phone/remote Tailscale HTTPS access.
    Serve {
        /// Default project directory for new bots and sessions (defaults to current directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Port to listen on (defaults to 7842; pair with `tailscale serve --bg 7842`).
        #[arg(long, default_value_t = DEFAULT_CLOUD_PORT)]
        port: u16,
        /// Optional bind IP (defaults to 127.0.0.1 for Tailscale reverse-proxy termination).
        #[arg(long)]
        bind: Option<IpAddr>,
        /// Explicitly permitted HTTPS origin(s), e.g. `https://cloudbox.tail123.ts.net`.
        #[arg(long = "allow-origin", value_name = "URL")]
        allow_origin: Vec<String>,
        /// Persistent 0600 token file so phone bookmarks survive restarts (default: <data>/cloud.token).
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Default provider for live sessions and newly created bots.
        #[arg(long)]
        provider: Option<String>,
        /// Default model ID for live sessions and newly created bots.
        #[arg(long)]
        model: Option<String>,
    },
    /// Inspect cloud readiness: bots DB, active releases, push outbox, orbd home, and Vercel CLI.
    Status {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Generate systemd unit files for `recode-cloud`, `orbd-egress`, and `orbd-agentd`.
    InitSystemd {
        /// Directory where `.service` unit files are written (default: `~/.config/systemd/user`).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Project directory passed to `recode cloud serve`.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Port for `recode cloud serve`.
        #[arg(long, default_value_t = DEFAULT_CLOUD_PORT)]
        port: u16,
        /// Tailscale HTTPS origin to allow (e.g. `https://cloudbox.tail123.ts.net`).
        #[arg(long)]
        allow_origin: Option<String>,
        /// ImOrb host home directory (default: `~/.orbd`).
        #[arg(long)]
        orbd_home: Option<PathBuf>,
        /// Optional private bind address for `orbd-runnerd.service` (e.g. `100.89.94.117:7700`
        /// for Mac Mini / remote Tailscale satellites). Auto-detected from `tailscale ip -4` when omitted.
        #[arg(long)]
        runnerd_bind: Option<String>,
    },
    /// Manage remote Mac/Linux build satellites (`orbd-runner` over Tailscale).
    Satellite {
        #[command(subcommand)]
        op: SatelliteAction,
    },
}

#[derive(Subcommand)]
pub enum SatelliteAction {
    /// Mint a one-time enrollment token and print the copy-paste Mac Mini setup command.
    Token {
        /// Friendly name for the satellite (e.g. `mac-mini`).
        #[arg(long, default_value = "mac-mini")]
        name: String,
        /// Token lifetime in seconds (default: 1800).
        #[arg(long, default_value_t = 1800)]
        ttl_secs: i64,
        /// ImOrb host home directory (default: `~/.orbd`).
        #[arg(long)]
        orbd_home: Option<PathBuf>,
    },
    /// List enrolled satellites and their live online status / toolchains.
    List {
        /// ImOrb host home directory (default: `~/.orbd`).
        #[arg(long)]
        orbd_home: Option<PathBuf>,
    },
}

pub async fn run(args: CloudArgs) -> Result<()> {
    match args.action {
        Action::Serve {
            project,
            port,
            bind,
            allow_origin,
            token_file,
            provider,
            model,
        } => {
            serve(
                project,
                port,
                bind,
                allow_origin,
                token_file,
                provider,
                model,
            )
            .await
        }
        Action::Status { json } => status(json),
        Action::InitSystemd {
            out,
            project,
            port,
            allow_origin,
            orbd_home,
            runnerd_bind,
        } => init_systemd(out, project, port, allow_origin, orbd_home, runnerd_bind),
        Action::Satellite { op } => satellite(op),
    }
}

async fn serve(
    project: Option<PathBuf>,
    port: u16,
    bind: Option<IpAddr>,
    allow_origin: Vec<String>,
    token_file: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<()> {
    crate::optional::check_labs()?;
    let project_dir = match project {
        Some(p) => p
            .canonicalize()
            .context("cannot open --project directory")?,
        None => std::env::current_dir().context("cannot determine current directory")?,
    };
    if !project_dir.is_dir() {
        bail!(
            "project path `{}` is not a directory",
            project_dir.display()
        );
    }
    let dirs = Dirs::from_env().context("cannot resolve Recodeing data directories")?;
    let mut cloud_opts = CloudBindOptions::from_env();
    if let Some(ip) = bind {
        cloud_opts.bind_addr = Some(ip);
    }
    for origin in allow_origin {
        if !cloud_opts.allowed_origins.contains(&origin) {
            cloud_opts.allowed_origins.push(origin);
        }
    }
    cloud_opts.token_file = token_file
        .or(cloud_opts.token_file)
        .or_else(|| Some(dirs.data.join("cloud.token")));
    cloud_opts.force_bots = true;

    let executable = std::env::current_exe().context("cannot locate recode executable")?;
    let db_path = Some(dirs.data.join("recode.db"));
    let ui_dir = recode_server::live_ui::ui_dir_from_env()
        .map_err(|e| anyhow::anyhow!("live UI config error: {e}"))?;
    let intro = SessionIntro {
        mode: "live".into(),
        provider,
        model,
        gate: "dev".into(),
        booth: "required".into(),
        editor: None,
    };
    let dashboard = Dashboard::bind_with_cloud(
        DashboardConfig {
            executable,
            project: project_dir,
            child_args: Vec::new(),
            intro,
            db_path,
            available_models: Vec::new(),
            port,
            exit_after_session: false,
            initial_theme: None,
            initial_font: None,
            initial_subagent_provider: None,
            initial_subagent_model: None,
            ui_dir,
            pressings_origin: None,
        },
        cloud_opts.clone(),
    )
    .await?;

    let local = dashboard.local_addr()?;
    println!("Recodeing Cloud running on http://{local}");
    if !cloud_opts.allowed_origins.is_empty() {
        println!(
            "Allowed HTTPS origins: {}",
            cloud_opts.allowed_origins.join(", ")
        );
    }
    if let Some(tf) = &cloud_opts.token_file {
        println!("Persistent token file: {}", tf.display());
    }
    println!(
        "\nPrivate phone/desktop link (bookmark or Add to Home Screen):\n{}\n",
        dashboard.url()
    );
    if cloud_opts.allowed_origins.is_empty() {
        println!(
            "Tip: run `tailscale serve --bg {}` and restart with `--allow-origin https://<machine>.<tailnet>.ts.net` for private HTTPS phone access.",
            local.port()
        );
    }
    crate::interrupts::end_within(recode_server::LONGEST_END)?;
    dashboard.serve().await?;
    crate::interrupts::end_without_the_rest();
    Ok(())
}

fn detect_orbd_home() -> Option<PathBuf> {
    if let Some(env_home) = std::env::var_os("ORBD_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(env_home);
        if p.join("host.db").is_file() {
            return Some(p);
        }
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".orbd"))
        .filter(|p| p.join("host.db").is_file())
}

fn status(json_out: bool) -> Result<()> {
    let dirs = Dirs::from_env().context("cannot resolve Recodeing directories")?;
    let bots_db = dirs.data.join("bots").join("bots.db");
    let token_file = dirs.data.join("cloud.token");
    let snap = recode_bots::db::monitor_snapshot(&bots_db, 20)?;
    let (active_releases, pending_notifications) = if bots_db.is_file() {
        let conn = recode_bots::db::open(&bots_db)?;
        (
            recode_bots::store::releases::count_active(&conn)?,
            recode_bots::store::notifications::count_pending(&conn)?,
        )
    } else {
        (0, 0)
    };
    let orbd_home = detect_orbd_home();
    let orbd_bin = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("orbd")))
        .filter(|p| p.is_file());
    let vercel = command_exists("vercel");
    let tailscale = command_exists("tailscale");

    let payload = serde_json::json!({
        "bots_db": bots_db.display().to_string(),
        "bots_db_exists": bots_db.is_file(),
        "token_file_exists": token_file.is_file(),
        "total_bots": snap.as_ref().map_or(0, |s| s.total_bots),
        "active_runs": snap.as_ref().map_or(0, |s| s.active_runs.len()),
        "failed_tasks": snap.as_ref().map_or(0, |s| s.failed_tasks),
        "active_releases": active_releases,
        "pending_notifications": pending_notifications,
        "orbd_bin": orbd_bin.as_ref().map(|p| p.display().to_string()),
        "orbd_home": orbd_home.as_ref().map(|p| p.display().to_string()),
        "vercel_cli": vercel,
        "tailscale_cli": tailscale,
    });
    if json_out {
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }
    println!("Recodeing Cloud Status");
    println!(
        "  Bots DB:        {} ({} bots, {} live runs, {} failed tasks)",
        bots_db.display(),
        payload["total_bots"],
        payload["active_runs"],
        payload["failed_tasks"]
    );
    println!("  Active releases: {active_releases}");
    println!("  Pending alerts:  {pending_notifications}");
    println!(
        "  orbd ready:     {} (home: {})",
        orbd_bin.is_some() && orbd_home.is_some(),
        orbd_home
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "not initialized".into())
    );
    println!(
        "  CLIs:           vercel={}, tailscale={}",
        if vercel { "found" } else { "missing" },
        if tailscale { "found" } else { "missing" }
    );
    Ok(())
}

fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

/// Render systemd unit files for a Linux cloud host.
pub fn render_systemd_units(
    recode_bin: &Path,
    orbd_bin: &Path,
    project: &Path,
    orbd_home: &Path,
    port: u16,
    allow_origin: Option<&str>,
    runnerd_bind: Option<&str>,
) -> Vec<(&'static str, String)> {
    let origin_flag = allow_origin
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|o| format!(" --allow-origin {o}"))
        .unwrap_or_default();
    let recode_unit = format!(
        "[Unit]\n\
         Description=Recodeing Cloud Dashboard and Bots Controller\n\
         After=network-online.target orbd-agentd.service\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         Type=simple\n\
         Environment=RECODE_BOTS=1\n\
         Environment=ORBD_HOME={}\n\
         EnvironmentFile=-%h/.config/recode/cloud.env\n\
         ExecStart={} cloud serve --project {} --port {port}{origin_flag}\n\
         Restart=always\n\
         RestartSec=3\n\n\
         [Install]\n\
         WantedBy=default.target\n",
        orbd_home.display(),
        recode_bin.display(),
        project.display()
    );
    let egress_unit = format!(
        "[Unit]\n\
         Description=ImOrb Auditing Egress Proxy\n\
         After=network-online.target docker.service\n\n\
         [Service]\n\
         Type=simple\n\
         Environment=ORBD_HOME={}\n\
         ExecStart={} host --home {} egress serve\n\
         Restart=always\n\
         RestartSec=3\n\n\
         [Install]\n\
         WantedBy=default.target\n",
        orbd_home.display(),
        orbd_bin.display(),
        orbd_home.display()
    );
    let agentd_unit = format!(
        "[Unit]\n\
         Description=ImOrb Durable Agent Supervisor (agentd)\n\
         After=network-online.target orbd-egress.service\n\
         Wants=orbd-egress.service\n\n\
         [Service]\n\
         Type=simple\n\
         Environment=ORBD_HOME={}\n\
         EnvironmentFile=-%h/.config/recode/cloud.env\n\
         ExecStart={} host --home {} agentd\n\
         Restart=always\n\
         RestartSec=3\n\n\
         [Install]\n\
         WantedBy=default.target\n",
        orbd_home.display(),
        orbd_bin.display(),
        orbd_home.display()
    );
    let mut units = vec![
        ("recode-cloud.service", recode_unit),
        ("orbd-egress.service", egress_unit),
        ("orbd-agentd.service", agentd_unit),
    ];
    if let Some(bind) = runnerd_bind.map(str::trim).filter(|s| !s.is_empty()) {
        let runnerd_unit = format!(
            "[Unit]\n\
             Description=ImOrb Remote Satellite Control Service (orbd-runnerd)\n\
             After=network-online.target tailscaled.service\n\n\
             [Service]\n\
             Type=simple\n\
             Environment=ORBD_HOME={}\n\
             ExecStart={} host --home {} runnerd --bind {bind}\n\
             Restart=always\n\
             RestartSec=3\n\n\
             [Install]\n\
             WantedBy=default.target\n",
            orbd_home.display(),
            orbd_bin.display(),
            orbd_home.display()
        );
        units.push(("orbd-runnerd.service", runnerd_unit));
    }
    units
}

fn detect_tailscale_runnerd_bind() -> Option<String> {
    let out = std::process::Command::new("tailscale")
        .args(["ip", "-4"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ip = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    (!ip.is_empty()).then(|| format!("{ip}:7700"))
}

fn init_systemd(
    out: Option<PathBuf>,
    project: Option<PathBuf>,
    port: u16,
    allow_origin: Option<String>,
    orbd_home: Option<PathBuf>,
    runnerd_bind: Option<String>,
) -> Result<()> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME environment variable is not set")?;
    let out_dir = out.unwrap_or_else(|| home.join(".config/systemd/user"));
    let project_dir =
        project.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| home.clone()));
    let orbd_dir = orbd_home.unwrap_or_else(|| home.join(".orbd"));
    let recode_bin = std::env::current_exe().context("cannot locate recode binary")?;
    let orbd_bin = recode_bin
        .parent()
        .map(|d| d.join("orbd"))
        .unwrap_or_else(|| PathBuf::from("orbd"));
    let bind = runnerd_bind.or_else(detect_tailscale_runnerd_bind);

    std::fs::create_dir_all(&out_dir)
        .with_context(|| format!("cannot create {}", out_dir.display()))?;
    let units = render_systemd_units(
        &recode_bin,
        &orbd_bin,
        &project_dir,
        &orbd_dir,
        port,
        allow_origin.as_deref(),
        bind.as_deref(),
    );
    let has_runnerd = units.iter().any(|(n, _)| *n == "orbd-runnerd.service");
    for (name, body) in units {
        let dest = out_dir.join(name);
        std::fs::write(&dest, body).with_context(|| format!("cannot write {}", dest.display()))?;
        println!("Wrote {}", dest.display());
    }
    println!("\nNext steps on your Linux cloud host:");
    println!("  1. Put provider/deploy/push tokens in ~/.config/recode/cloud.env (chmod 600)");
    println!("  2. systemctl --user daemon-reload");
    if has_runnerd {
        println!(
            "  3. systemctl --user enable --now orbd-egress orbd-agentd orbd-runnerd recode-cloud"
        );
    } else {
        println!("  3. systemctl --user enable --now orbd-egress orbd-agentd recode-cloud");
    }
    println!("  4. sudo loginctl enable-linger $USER");
    println!("  5. tailscale serve --bg {port}");
    Ok(())
}

fn satellite(op: SatelliteAction) -> Result<()> {
    let recode_bin = std::env::current_exe().context("cannot locate recode binary")?;
    let orbd_bin = recode_bin
        .parent()
        .map(|d| d.join("orbd"))
        .filter(|p| p.is_file())
        .or_else(|| command_exists("orbd").then(|| PathBuf::from("orbd")))
        .context("orbd binary not found")?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME environment variable is not set")?;
    match op {
        SatelliteAction::Token {
            name,
            ttl_secs,
            orbd_home,
        } => {
            let dir = orbd_home.unwrap_or_else(|| home.join(".orbd"));
            let out = std::process::Command::new(&orbd_bin)
                .args([
                    "host",
                    "--home",
                    &dir.display().to_string(),
                    "runner",
                    "token",
                    "--name",
                    &name,
                    "--ttl-secs",
                    &ttl_secs.to_string(),
                ])
                .output()
                .context("failed to run orbd runner token")?;
            if !out.status.success() {
                bail!(
                    "orbd runner token failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let token = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let bind = detect_tailscale_runnerd_bind().unwrap_or_else(|| "127.0.0.1:7700".into());
            println!("One-time satellite token ({ttl_secs}s): {token}");
            println!("\nRun on your Mac Mini (connected to Tailscale):");
            println!(
                "  bash scripts/mac-satellite.sh --control http://{bind} --name {name} --token {token}"
            );
            Ok(())
        }
        SatelliteAction::List { orbd_home } => {
            let dir = orbd_home.unwrap_or_else(|| home.join(".orbd"));
            let status = std::process::Command::new(&orbd_bin)
                .args([
                    "host",
                    "--home",
                    &dir.display().to_string(),
                    "runner",
                    "list",
                ])
                .status()
                .context("failed to run orbd runner list")?;
            if !status.success() {
                bail!("orbd runner list exited with {status}");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_units_render_cleanly_with_origin() {
        let units = render_systemd_units(
            Path::new("/usr/local/bin/recode"),
            Path::new("/usr/local/bin/orbd"),
            Path::new("/srv/app"),
            Path::new("/home/dev/.orbd"),
            7842,
            Some("https://box.tail123.ts.net"),
            Some("100.89.94.117:7700"),
        );
        assert_eq!(units.len(), 4);
        assert!(
            units[0]
                .1
                .contains("--allow-origin https://box.tail123.ts.net")
        );
        assert!(units[0].1.contains("Environment=RECODE_BOTS=1"));
        assert!(units[1].1.contains("egress serve"));
        assert!(units[2].1.contains("agentd"));
        assert!(units[3].1.contains("runnerd --bind 100.89.94.117:7700"));
    }
}

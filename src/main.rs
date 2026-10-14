use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use orbd::config::Config;
use orbd::paths::OrbPaths;
use orbd::supervisor::{self, Supervisor, UpOpts};
use orbd::host::Host;
use orbd::{db, docker, orb, services, snapshot, tasks, worker};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "orbd", about = "Immortal Orb supervisor (Spike 001)")]
struct Cli {
    /// Orb state directory.
    #[arg(long, global = true, env = "ORBD_ORB", default_value = ".orb")]
    orb: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create an orb for a project and run initial provisioning (.agents/setup).
    Create {
        #[arg(long)]
        project: PathBuf,
        #[arg(long)]
        id: Option<String>,
    },
    /// Retry provisioning after a failed setup. No-op once provisioned.
    Provision,
    /// Activate (or reconnect to) the orb and supervise until deactivated.
    Up {
        #[arg(long, default_value_t = 30_000)]
        drain_ms: i64,
    },
    /// Deactivate the orb: drain, stop services and the worker container.
    Deactivate {
        #[arg(long, default_value_t = 120_000)]
        wait_ms: i64,
    },
    /// Submit a task. Payload is JSON (see worker/job.ts for steps).
    Submit {
        payload: String,
        #[arg(long, default_value_t = 60_000)]
        timeout_ms: i64,
    },
    /// Show orb, worker, hooks, services and tasks.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Operator decisions on Paused tasks (never automatic).
    Task {
        #[command(subcommand)]
        op: TaskOp,
    },
    /// Content-addressed environment cache key for the project.
    SnapshotKey,
    /// List crash injection points (ORBD_CRASH_AT=<point>).
    CrashPoints,
    /// Sandbox entrypoint: provision, then keep the supervisor running.
    Agent,
    /// Ask the running supervisor for a warm wake (new activation epoch).
    RequestWake,
    /// Host control plane: many sandboxed orbs, snapshots, portals.
    Host {
        #[arg(long, env = "ORBD_HOME")]
        home: Option<PathBuf>,
        #[command(subcommand)]
        op: HostOp,
    },
}

#[derive(Subcommand)]
enum HostOp {
    /// Build the base template image and the orb network.
    Init,
    /// Create an orb from a git repository (committed HEAD).
    Create {
        name: String,
        #[arg(long)]
        repo: PathBuf,
        #[arg(long, default_value = "small")]
        size: String,
        /// Always run setup; never restore or publish snapshots.
        #[arg(long)]
        no_snapshot: bool,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    /// Host record plus the orb's own state (hooks, services, tasks).
    Status {
        name: String,
    },
    Start { name: String },
    Stop { name: String },
    Suspend { name: String },
    Wake { name: String },
    Destroy { name: String },
    /// Run a command inside the orb (default: interactive bash).
    Exec {
        name: String,
        #[arg(trailing_var_arg = true)]
        cmd: Vec<String>,
    },
    Submit {
        name: String,
        payload: String,
        #[arg(long, default_value_t = 60_000)]
        timeout_ms: i64,
    },
    /// Print authenticated portal URLs for a service.
    PortalUrl {
        name: String,
        service: String,
        #[arg(long, default_value = "http://localhost:7600")]
        base: String,
    },
    /// Run the portal proxy.
    Serve {
        #[arg(long, default_value = "127.0.0.1:7600")]
        bind: String,
    },
    Snapshots {
        #[command(subcommand)]
        op: SnapOp,
    },
    /// Host secret store; values reach only resume hooks, at start and wake.
    Secret {
        #[command(subcommand)]
        op: SecretOp,
    },
}

#[derive(Subcommand)]
enum SecretOp {
    /// Value is read from stdin so it stays out of shell history and argv.
    Set { name: String },
    Unset { name: String },
    List,
}

#[derive(Subcommand)]
enum SnapOp {
    List,
    Delete { key: String },
    Gc,
}

#[derive(Subcommand)]
enum TaskOp {
    Requeue { id: i64 },
    Abandon { id: i64 },
    Events { id: i64 },
}

fn status_json(p: &OrbPaths) -> Result<serde_json::Value> {
    let conn = orb::open(p)?;
    let o = orb::row(&conn)?;
    let w = worker::row(&conn)?;
    let q = |sql: &str| -> Result<Vec<serde_json::Value>> {
        let mut st = conn.prepare(sql)?;
        let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let rows = st.query_map([], |r| {
            let mut m = serde_json::Map::new();
            for (i, c) in cols.iter().enumerate() {
                let v: rusqlite::types::Value = r.get(i)?;
                m.insert(c.clone(), match v {
                    rusqlite::types::Value::Null => serde_json::Value::Null,
                    rusqlite::types::Value::Integer(i) => i.into(),
                    rusqlite::types::Value::Real(f) => f.into(),
                    rusqlite::types::Value::Text(t) => t.into(),
                    rusqlite::types::Value::Blob(_) => "<blob>".into(),
                });
            }
            Ok(serde_json::Value::Object(m))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    };
    Ok(serde_json::json!({
        "schema_version": db::schema_version(&conn)?,
        "orb": {
            "orb_id": o.orb_id, "project_dir": o.project_dir, "provision_state": o.provision_state,
            "activation_state": o.activation_state, "activation_epoch": o.activation_epoch,
            "desired_state": o.desired_state,
        },
        "supervisor_running": orb::supervisor_running(p),
        "supervisor_lease": q("SELECT epoch, owner_pid, heartbeat_at FROM supervisor_lease")?,
        "worker": {
            "generation": w.generation, "state": w.state, "container_name": w.container_name,
            "container_id": w.container_id, "image": w.image, "docker_started_at": w.docker_started_at,
        },
        "activations": q("SELECT * FROM activations ORDER BY epoch")?,
        "hook_runs": q("SELECT id, kind, activation_epoch, attempt, status, exit_code, signal, script_sha256, log_path, log_tail, started_at, finished_at FROM hook_runs ORDER BY id")?,
        "services": q("SELECT * FROM services ORDER BY name")?,
        "service_events": q("SELECT * FROM service_events ORDER BY id")?,
        "tasks": q("SELECT id, state, fence_token, attempts, deadline_at, worker_boot_id, paused_reason, result, artifacts, artifacts_promoted FROM tasks ORDER BY id")?,
        "env_snapshots": q("SELECT env_key, state, created_at, expires_at FROM env_snapshots")?,
    }))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let p = OrbPaths::new(std::path::absolute(&cli.orb)?);
    match cli.cmd {
        Cmd::Create { project, id } => {
            let conn = orb::create(&p, &project, id)?;
            println!("created orb {} at {}", orb::row(&conn)?.orb_id, p.root.display());
            println!("{}", orb::provision(&conn, &p)?);
        }
        Cmd::Provision => {
            let conn = orb::open(&p)?;
            if orb::row(&conn)?.provision_state == "ProvisionFailed" {
                conn.execute("UPDATE orb SET provision_state = 'Created'", [])?;
            }
            println!("{}", orb::provision(&conn, &p)?);
        }
        Cmd::Up { drain_ms } => {
            Supervisor::start(p, UpOpts { drain_ms })?.run()?;
        }
        Cmd::Deactivate { wait_ms } => println!("{}", supervisor::deactivate(&p, wait_ms)?),
        Cmd::Submit { payload, timeout_ms } => {
            let conn = orb::open(&p)?;
            println!("{}", tasks::submit(&conn, &payload, timeout_ms)?);
        }
        Cmd::Status { json } => {
            let v = status_json(&p)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                let o = &v["orb"];
                println!("orb {} provision={} activation={} epoch={} supervisor_running={}",
                    o["orb_id"], o["provision_state"], o["activation_state"], o["activation_epoch"], v["supervisor_running"]);
                println!("worker gen={} state={} container={}", v["worker"]["generation"], v["worker"]["state"], v["worker"]["container_id"]);
                for h in v["hook_runs"].as_array().unwrap() {
                    println!("hook #{} {} epoch={} attempt={} status={} exit={} log={}",
                        h["id"], h["kind"], h["activation_epoch"], h["attempt"], h["status"], h["exit_code"], h["log_path"]);
                }
                for s in v["services"].as_array().unwrap() {
                    println!("service {} state={} pid={} port={} starts={} restarts={}",
                        s["name"], s["state"], s["pid"], s["port"], s["starts"], s["restarts"]);
                }
                for t in v["tasks"].as_array().unwrap() {
                    println!("task {} state={} token={} attempts={} paused_reason={}",
                        t["id"], t["state"], t["fence_token"], t["attempts"], t["paused_reason"]);
                }
            }
        }
        Cmd::Task { op } => {
            let mut conn = orb::open(&p)?;
            match op {
                TaskOp::Requeue { id } => {
                    if !tasks::operator_requeue(&mut conn, id)? {
                        bail!("task {id} is not Paused");
                    }
                    println!("task {id} requeued by operator");
                }
                TaskOp::Abandon { id } => {
                    if !tasks::operator_abandon(&mut conn, id)? {
                        bail!("task {id} is not Paused/Pending");
                    }
                    println!("task {id} abandoned");
                }
                TaskOp::Events { id } => {
                    for (f, t, k, d) in tasks::events(&conn, id)? {
                        println!("{f:>10} -> {t:<10} token={k:?} {d}");
                    }
                }
            }
        }
        Cmd::SnapshotKey => {
            let conn = orb::open(&p)?;
            let o = orb::row(&conn)?;
            let cfg = Config::load(&o.project_dir)?;
            let image = worker::row(&conn)?.image.unwrap_or_else(|| worker::DEFAULT_IMAGE.into());
            let (_, image_id) = docker::resolve_image(&image)?;
            let k = snapshot::compute(&o.project_dir, &image_id, &format!("{:?}", cfg.hooks))?;
            println!("{}", serde_json::to_string_pretty(&k)?);
        }
        Cmd::Agent => std::process::exit(orbd::agent::run(p)?),
        Cmd::RequestWake => {
            let conn = orb::open(&p)?;
            println!("wake request {}", orb::request_wake(&conn)?);
        }
        Cmd::Host { home, op } => host_cmd(home.unwrap_or_else(Host::default_home), op)?,
        Cmd::CrashPoints => {
            for c in orbd::crash::POINTS {
                println!("{c}");
            }
        }
    }
    let _ = services::probe; // keep public API referenced
    Ok(())
}

fn host_cmd(home: PathBuf, op: HostOp) -> Result<()> {
    let h = Host::open(&home)?;
    match op {
        HostOp::Init => {
            h.ensure_network()?;
            let (tag, id) = h.ensure_base_image()?;
            println!("base template {tag} ({id}); network {}", orbd::host::NETWORK);
        }
        HostOp::Create { name, repo, size, no_snapshot } => {
            let r = h.create(&name, &repo, &size, !no_snapshot)?;
            println!("orb {} {} (container {}, {})", r.name, r.state, &r.container_id.unwrap_or_default()[..12],
                match &r.restored_from { Some(k) => format!("restored from snapshot {k}"), None => "provisioned by setup".into() });
        }
        HostOp::List { json } => {
            let all = h.list()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&all)?);
            } else {
                println!("{:<20} {:<10} {:<7} {:<12} {}", "NAME", "STATE", "SIZE", "SOURCE", "REPO");
                for r in all {
                    let src = if r.restored_from.is_some() { "snapshot" } else { "setup" };
                    println!("{:<20} {:<10} {:<7} {:<12} {}", r.name, r.state, r.size, src, r.repo);
                }
            }
        }
        HostOp::Status { name } => {
            let r = h.must(&name)?;
            let inner = status_json(&h.orb_paths(&r)).unwrap_or(serde_json::Value::Null);
            println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "host": r, "orb": inner }))?);
        }
        HostOp::Start { name } => { h.start(&name)?; println!("{name} running"); }
        HostOp::Stop { name } => { h.stop(&name)?; println!("{name} stopped"); }
        HostOp::Suspend { name } => { h.suspend(&name)?; println!("{name} suspended"); }
        HostOp::Wake { name } => { h.wake(&name)?; println!("{name} running"); }
        HostOp::Destroy { name } => { h.destroy(&name)?; println!("{name} destroyed"); }
        HostOp::Exec { name, cmd } => {
            let r = h.must(&name)?;
            let cid = r.container_id.unwrap_or_default();
            let tty = unsafe { libc::isatty(0) } == 1;
            let mut args = vec!["exec".to_string(), "-i".into()];
            if tty { args.push("-t".into()); }
            args.extend(["-w".into(), "/workspace/project".into(), cid]);
            if cmd.is_empty() { args.push("bash".into()); } else { args.extend(cmd); }
            let st = std::process::Command::new("docker").args(&args).status()?;
            std::process::exit(st.code().unwrap_or(1));
        }
        HostOp::Submit { name, payload, timeout_ms } => println!("{}", h.submit(&name, &payload, timeout_ms)?),
        HostOp::PortalUrl { name, service, base } => {
            let (a, b) = orbd::portal::portal_urls(&h.must(&name)?, &service, &base)?;
            println!("{a}\n{b}");
        }
        HostOp::Serve { bind } => orbd::portal::Portal::new(home).serve(&bind)?,
        HostOp::Secret { op } => match op {
            SecretOp::Set { name } => {
                let mut v = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut v)?;
                println!("set {}", h.set_secret(&name, v.trim_end_matches('\n'))?);
            }
            SecretOp::Unset { name } => println!("{}", if h.unset_secret(&name)? { "removed" } else { "not set" }),
            SecretOp::List => {
                for (k, _) in h.secrets() {
                    println!("{k}");
                }
            }
        },
        HostOp::Snapshots { op } => match op {
            SnapOp::List => {
                let mut st = h.conn.prepare("SELECT env_key, image, source_orb, uses, created_at, expires_at FROM snapshots ORDER BY created_at")?;
                let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)))?;
                for row in rows {
                    let (k, img, src, uses) = row?;
                    println!("{k}  {img}  from={src} uses={uses}");
                }
            }
            SnapOp::Delete { key } => println!("deleted {}", h.delete_snapshot(&key)?),
            SnapOp::Gc => println!("removed {} expired snapshots", h.gc_snapshots()?),
        },
    }
    Ok(())
}

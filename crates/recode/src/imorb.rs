//! Operator-facing bridge to ImOrb's existing goal CLI.
//!
//! No command starts a daemon, retries an uncertain action, or invokes a
//! model unless the operator separately starts a goal with explicit consent.
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use recode_core::paths::Dirs;
use recode_ffi::{ProcessOptions, ProcessResult};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct Connection {
    /// Override the orbd executable bundled alongside recode.
    #[arg(long, value_name = "FILE")]
    orbd: Option<PathBuf>,
    /// Existing ImOrb host home containing host.db.
    #[arg(long, value_name = "DIR")]
    home: PathBuf,
}

#[derive(Subcommand)]
pub enum Action {
    /// Print an ImOrb goal plan without writing state or contacting a model.
    Plan { config: PathBuf },
    /// Store a validated draft goal in ImOrb; this does not start work.
    Create {
        config: PathBuf,
        #[arg(long)]
        goal: String,
        #[command(flatten)]
        connection: Connection,
    },
    /// Start a stored goal; it may spend the approved budget.
    Start {
        goal: String,
        #[arg(long)]
        confirm_spend: bool,
        #[command(flatten)]
        connection: Connection,
    },
    /// Inspect a goal and its recorded evidence.
    Show {
        goal: String,
        #[command(flatten)]
        connection: Connection,
    },
    /// Stop admitting new steps; active work may continue.
    Pause {
        goal: String,
        #[command(flatten)]
        connection: Connection,
    },
    /// Request cancellation; already completed effects are not undone.
    Cancel {
        goal: String,
        #[command(flatten)]
        connection: Connection,
    },
}

fn valid_goal(goal: &str) -> bool {
    !goal.is_empty()
        && goal.len() <= 80
        && goal
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn safe_error(text: &str) -> String {
    let (redacted, _) = recode_tape::redact::redact_string(text);
    super::terminal_safe(&redacted)
}

fn execute(
    connection: &Connection,
    args: &[OsString],
    may_change_state: bool,
) -> Result<ProcessResult> {
    let binary_path = match &connection.orbd {
        Some(path) => path.clone(),
        None => std::env::current_exe()?
            .parent()
            .context("cannot locate the bundled orbd executable")?
            .join("orbd"),
    };
    let binary = binary_path
        .canonicalize()
        .context("cannot open orbd; build the project or specify --orbd explicitly")?;
    if !binary.is_file() {
        bail!("the chosen orbd executable is not a regular file");
    }
    let home = connection
        .home
        .canonicalize()
        .context("cannot open the chosen ImOrb home")?;
    if !home.is_dir() || !home.join("host.db").is_file() {
        bail!("the chosen ImOrb home must already contain host.db; no host was initialized");
    }
    let mut argv: Vec<OsString> = vec![
        binary.into_os_string(),
        "host".into(),
        "--home".into(),
        home.into_os_string(),
        "goal".into(),
    ];
    argv.extend_from_slice(args);
    let allowed = [
        "PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "TZ", "TMPDIR",
    ];
    let mut env: Vec<(OsString, OsString)> = allowed
        .into_iter()
        .filter_map(|key| std::env::var_os(key).map(|value| (key.into(), value)))
        .collect();
    env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
    env.push(("NO_COLOR".into(), "1".into()));
    let options = ProcessOptions {
        argv,
        env,
        cwd: std::env::current_dir()?,
        timeout_ms: 30_000,
    };
    let outcome = recode_ffi::run(&options).map_err(|error| {
        if may_change_state {
            anyhow::anyhow!("ImOrb command outcome is unknown ({error}); inspect the same goal before trying anything else")
        } else { anyhow::anyhow!("cannot inspect the ImOrb goal: {error}") }
    })?;
    if outcome.stdout_dropped != 0 || outcome.stderr_dropped != 0 {
        bail!(
            "ImOrb output was incomplete and was omitted before redaction; {}",
            if may_change_state {
                "the outcome may be unknown: inspect the same goal before continuing"
            } else {
                "inspect it directly with orbd"
            }
        );
    }
    if outcome.timed_out
        || outcome.signal.is_some()
        || outcome.cancelled
        || outcome.exit_code.is_none()
    {
        bail!(
            "ImOrb command did not complete normally; {}",
            if may_change_state {
                "its outcome is unknown: inspect the same goal before continuing"
            } else {
                "no result was obtained"
            }
        );
    }
    if outcome.spawn_errno.is_some() {
        bail!("the ImOrb executable could not be started");
    }
    if outcome.exit_code != Some(0) {
        let detail = safe_error(outcome.stderr.trim());
        if may_change_state {
            bail!(
                "ImOrb returned an error ({detail}); the action may have been recorded, so inspect the same goal before continuing"
            );
        }
        bail!("ImOrb could not inspect the goal: {detail}");
    }
    Ok(outcome)
}

fn check_goal(goal: &str) -> Result<()> {
    if !valid_goal(goal) {
        bail!("goal ID must contain 1 to 80 ASCII letters, numbers, hyphens or underscores");
    }
    Ok(())
}

fn op(action: &str, goal: &str) -> Vec<OsString> {
    vec![action.into(), goal.into()]
}

fn plan(config: &Path) -> Result<serde_json::Value> {
    recode_agent::imorb::plan_from_file(config).context("cannot prepare the ImOrb swarm plan")
}

pub fn run(action: Action) -> Result<()> {
    match action {
        Action::Plan { config } => {
            let plan = plan(&config)?;
            println!("{}", serde_json::to_string_pretty(&plan)?);
            eprintln!("Plan only: no goal was stored and no model was contacted.");
        }
        Action::Create {
            config,
            goal,
            connection,
        } => {
            check_goal(&goal)?;
            let plan = plan(&config)?;
            // Where no command of an agent can change it before ImOrb reads it.
            let dirs = Dirs::from_env().context("cannot find Recodeing's folder")?;
            let folder = recode_gate::work_folder(&dirs.work_dir(), "recode-plan-");
            let folder = folder.context("cannot create a private temporary plan")?;
            let mut file = tempfile::NamedTempFile::new_in(folder.path())
                .context("cannot create a private temporary plan")?;
            file.write_all(&serde_json::to_vec(&plan)?)?;
            file.flush()?;
            let args = vec![
                "create".into(),
                "--id".into(),
                goal.clone().into(),
                "--file".into(),
                file.path().as_os_str().to_owned(),
            ];
            let outcome = execute(&connection, &args, true)?;
            if outcome.stdout.trim() != goal {
                bail!(
                    "ImOrb returned an unexpected response; inspect the same goal before continuing"
                );
            }
            println!("Stored or matched ImOrb goal {goal}. This command did not start an agent.");
        }
        Action::Start {
            goal,
            confirm_spend,
            connection,
        } => {
            check_goal(&goal)?;
            if !confirm_spend {
                bail!(
                    "starting a goal can spend its fixed budget; pass --confirm-spend after reviewing the plan"
                );
            }
            let mut args = op("start", &goal);
            args.push("--confirm-spend".into());
            execute(&connection, &args, true)?;
            println!(
                "Started goal {goal}; ImOrb's existing agent supervisor handles execution and budget enforcement."
            );
        }
        Action::Show { goal, connection } => {
            check_goal(&goal)?;
            let outcome = execute(&connection, &op("show", &goal), false)?;
            let value: serde_json::Value = serde_json::from_str(&outcome.stdout)
                .context("ImOrb returned invalid goal JSON")?;
            let (redacted, findings) = recode_tape::redact::redact(&value);
            println!("{}", serde_json::to_string_pretty(&redacted)?);
            if !findings.is_empty() {
                eprintln!("Credential-like text was redacted from the displayed goal.");
            }
        }
        Action::Pause { goal, connection } => {
            check_goal(&goal)?;
            execute(&connection, &op("pause", &goal), true)?;
            println!(
                "Scheduling pause requested for goal {goal}. Already admitted work may continue."
            );
        }
        Action::Cancel { goal, connection } => {
            check_goal(&goal)?;
            execute(&connection, &op("cancel", &goal), true)?;
            println!("Cancellation requested for goal {goal}. Completed effects are not undone.");
        }
    }
    Ok(())
}

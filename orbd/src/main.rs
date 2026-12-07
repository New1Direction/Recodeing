use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use orbd::config::Config;
use orbd::host::Host;
use orbd::paths::OrbPaths;
use orbd::supervisor::{self, Supervisor, UpOpts};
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
    /// Open the local beginner workbench and connect the browser automatically.
    App {
        #[arg(long, env = "ORBD_HOME")]
        home: Option<PathBuf>,
        #[arg(long, default_value = "127.0.0.1:7800")]
        bind: String,
        #[arg(long)]
        no_open: bool,
    },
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
    /// Searchable threads: the durable history of agent work.
    Thread {
        #[arg(long, env = "ORBD_HOME")]
        home: Option<PathBuf>,
        #[command(subcommand)]
        op: ThreadOp,
    },
    /// Pilot: ask in natural language; it acts through the control plane, investigation first.
    Pilot {
        #[arg(long, env = "ORBD_HOME")]
        home: Option<PathBuf>,
        #[command(subcommand)]
        op: PilotOp,
    },
}

#[derive(Subcommand)]
enum PilotOp {
    /// Start a session (agentd drives it). Prints the session id, or the report with --wait.
    Ask {
        request: String,
        /// OpenRouter model id (through the host's gateway).
        #[arg(long, env = "ORBD_PILOT_MODEL")]
        model: String,
        #[arg(long, default_value_t = 30)]
        max_turns: i64,
        #[arg(long, default_value_t = 1.0)]
        max_usd: f64,
        /// Wait for the session to finish its turn and print the report.
        #[arg(long)]
        wait: bool,
    },
    Show {
        session: String,
        #[arg(long)]
        json: bool,
    },
    List,
    /// Confirm a proposed action (e.g. a fix run). A human decision, recorded with your user.
    Confirm {
        action: String,
    },
    Decline {
        action: String,
    },
}

#[derive(Subcommand)]
enum ThreadOp {
    List {
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    Show {
        id: String,
    },
    /// Engine-neutral context export for a thread.
    Context {
        id: String,
    },
    Search {
        query: String,
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// "Why does this exist?": commits, threads and decisions for a path or commit.
    Why {
        target: String,
    },
    /// Index commits from an orb's git history into a thread.
    IngestGit {
        #[arg(long = "orb-name")]
        orb_name: String,
        #[arg(long)]
        thread: String,
        #[arg(long, default_value_t = 50)]
        max: usize,
    },
    /// Record a decision with evidence (never auto-promoted to shared rules).
    Decision {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        summary: String,
        #[arg(long)]
        rationale: String,
        #[arg(long, default_value = "[]")]
        evidence: String,
    },
    /// Link external context (github_commit|github_pr|github_issue|doc).
    Link {
        #[arg(long)]
        kind: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        body: Option<String>,
    },
    /// Rebuild the search index for a thread.
    Reindex {
        id: String,
    },
    /// Structured investigation of a failed run (what failed, which change,
    /// goal, available context, assumption, proposals), linked to its thread.
    Investigate {
        run: String,
        /// The assumption that proved wrong, if known (otherwise left open).
        #[arg(long)]
        assumption: Option<String>,
    },
    Investigation {
        id: String,
    },
    /// Record the incorrect assumption for an investigation (human judgement).
    Assume {
        id: String,
        text: String,
    },
    /// Propose a regression test / AGENTS.md rule / skill / script / doc (never auto-applied).
    Propose {
        #[arg(long)]
        investigation: Option<String>,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        path: String,
        /// create | append | replace
        #[arg(long, default_value = "create")]
        mode: String,
        /// File holding the new content / text to append.
        #[arg(long)]
        file: PathBuf,
        /// Orb whose committed source is the base for append/replace.
        #[arg(long = "orb-name")]
        orb_name: Option<String>,
        #[arg(long)]
        rationale: String,
    },
    Proposals {
        #[arg(long)]
        investigation: Option<String>,
    },
    /// Trusted verification: the check must fail on the broken run's change and pass on the fixed run's.
    ProposalVerify {
        id: String,
        #[arg(long)]
        broken_run: String,
        #[arg(long)]
        fixed_run: String,
        #[arg(long)]
        command: String,
    },
    /// Human review: approval exports a patch for a reviewed merge (nothing is applied or pushed).
    ProposalApprove {
        id: String,
        #[arg(long)]
        note: Option<String>,
    },
    ProposalReject {
        id: String,
        #[arg(long)]
        note: String,
    },
}

#[derive(Subcommand)]
enum HostOp {
    /// Build the base template image and the orb network.
    Init,
    /// Create an orb from a git repository (committed HEAD).
    Create {
        name: String,
        /// Local git repository path, or a git URL (e.g. https://github.com/owner/repo).
        #[arg(long, required_unless_present = "project")]
        repo: Option<String>,
        /// A registered project: its URL, default branch and setup are used.
        #[arg(long)]
        project: Option<String>,
        /// Branch or tag to check out when --repo is a URL.
        #[arg(long = "ref")]
        git_ref: Option<String>,
        #[arg(long, default_value = "small")]
        size: String,
        /// Always run setup; never restore or publish snapshots.
        #[arg(long)]
        no_snapshot: bool,
        /// Permit these HTTPS host suffixes during setup only (proxy must be running).
        #[arg(long, value_delimiter = ',')]
        allow_egress: Vec<String>,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    /// Host record plus the orb's own state (hooks, services, tasks).
    Status {
        name: String,
    },
    Start {
        name: String,
    },
    Stop {
        name: String,
    },
    Suspend {
        name: String,
    },
    Wake {
        name: String,
    },
    Destroy {
        name: String,
    },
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
    /// Dynamic (agent-created) services inside an orb.
    Service {
        #[command(subcommand)]
        op: ServiceOp,
    },
    /// Project registry: reviewed specs (projects/*.toml) of repositories agents work on.
    Project {
        #[command(subcommand)]
        op: ProjectOp,
    },
    /// Inspect the shared project contract in an orb (AGENTS.md, CLAUDE.md, .agents/, scripts/, docs/).
    Contract {
        #[arg(long = "orb-name")]
        orb_name: String,
    },
    /// Ensure a service is running+healthy and print its authenticated portal URL.
    PortalOpen {
        #[arg(long = "orb-name")]
        orb_name: String,
        service: String,
        #[arg(long, default_value = "http://localhost:7600")]
        base: String,
    },
    /// Scoped, auditable egress for orbs.
    Egress {
        #[command(subcommand)]
        op: EgressOp,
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
    /// Local workbench: chat, run controls, diffs and proof. Read-only by default.
    Workbench {
        #[arg(long, default_value = "127.0.0.1:7800")]
        bind: String,
        /// Allow authenticated operator commands, including explicitly budgeted paid runs.
        #[arg(long)]
        control: bool,
    },
    Snapshots {
        #[command(subcommand)]
        op: SnapOp,
    },
    /// The agent supervisor: model gateway, tool journal, approvals, verification.
    Agentd,
    /// Runner service for machines you own (private address only).
    Runnerd {
        #[arg(long, default_value = "127.0.0.1:7700")]
        bind: String,
    },
    /// Remote runners: enrollment, identities, delegated jobs.
    Runner {
        #[command(subcommand)]
        op: RunnerOp,
    },
    /// Autonomous coding agent runs.
    Agent {
        #[command(subcommand)]
        op: AgentOp,
    },
    /// Durable goals: bounded plans executed by the existing agent supervisor.
    Goal {
        #[command(subcommand)]
        op: GoalOp,
    },
    /// Host-only model-provider credentials (used by the gateway, never sent to orbs).
    Credential {
        #[command(subcommand)]
        op: SecretOp,
    },
    /// Host secret store; values reach only resume hooks, at start and wake.
    Secret {
        #[command(subcommand)]
        op: SecretOp,
    },
}

#[derive(Subcommand)]
enum RunnerOp {
    /// Create a one-time enrollment token for a new runner.
    Token {
        #[arg(long)]
        name: String,
        #[arg(long, default_value_t = 900)]
        ttl_secs: i64,
    },
    List,
    /// Revoke a runner's identity; its unfinished jobs are requeued or ended.
    Revoke {
        runner: String,
    },
    /// Export an orb's working tree and run an allowlisted operation on a runner.
    Submit {
        #[arg(long = "orb-name")]
        orb_name: String,
        /// swift_build | swift_test | xcodebuild_build | xcodebuild_test | bun_test
        #[arg(long)]
        op: String,
        #[arg(long, default_value = "{}")]
        args: String,
        /// Runner id or name; otherwise any runner that supports the operation.
        #[arg(long)]
        runner: Option<String>,
        #[arg(long)]
        os: Option<String>,
        #[arg(long, default_value_t = 900)]
        timeout_secs: i64,
        #[arg(long, default_value_t = 2)]
        max_attempts: i64,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        root_goal: Option<String>,
    },
    Jobs,
    /// A job with its full event history.
    Job {
        id: String,
        #[arg(long)]
        log: bool,
    },
    Cancel {
        id: String,
    },
    /// Expose runnerd on a private address (e.g. a Tailscale IP); pausable for partition tests.
    Relay {
        #[arg(long)]
        listen: String,
        #[arg(long, default_value = "127.0.0.1:7700")]
        to: String,
        /// While this file exists the relay drops connections (simulated disconnect).
        #[arg(long)]
        pause_file: Option<PathBuf>,
    },
    /// Fetch a verified artifact (sha256 checked) to a file.
    Artifact {
        sha256: String,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum GoalOp {
    /// Store an immutable plan without starting work. Identical IDs replay.
    Create {
        #[arg(long)]
        id: String,
        #[arg(long)]
        file: PathBuf,
    },
    /// Authorize the plan's fixed allocations (also resumes scheduling).
    Start {
        id: String,
        #[arg(long)]
        confirm_spend: bool,
    },
    /// Stop admitting new steps; the currently admitted run keeps its budget.
    Pause {
        id: String,
    },
    /// Stop scheduling and request cancellation of the admitted run.
    Cancel {
        id: String,
    },
    /// JSON progress, usage, dependency mail and hash-checked evidence.
    Show {
        id: String,
    },
    List,
}

#[derive(Subcommand)]
enum AgentOp {
    /// Start a coding task in an orb (natural-language goal).
    Start {
        #[arg(value_name = "ORB")]
        orb_name: String,
        #[arg(long)]
        goal: String,
        /// OpenRouter model id, e.g. anthropic/claude-... or openai/...
        #[arg(long)]
        model: String,
        /// Command that must pass for the task to count as done (default: the project's verification test).
        #[arg(long, default_value = "")]
        verify: String,
        /// Paths whose existing files the agent must not change (restored before independent verification).
        #[arg(long, value_delimiter = ',')]
        protect: Vec<String>,
        /// Paths the change must touch, e.g. src/,test/
        #[arg(long, value_delimiter = ',')]
        require: Vec<String>,
        #[arg(long, default_value = "standard")]
        permissions: String,
        /// Remote the push broker may push to (pushes are disabled without it).
        #[arg(long)]
        push_remote: Option<String>,
        #[arg(long, default_value = "agent/")]
        push_prefix: String,
        #[arg(long, default_value_t = 40)]
        max_turns: i64,
        #[arg(long, default_value_t = 120)]
        max_tool_calls: i64,
        #[arg(long, default_value_t = 1_000_000)]
        max_tokens: i64,
        #[arg(long, default_value_t = 5.0)]
        max_usd: f64,
        #[arg(long, default_value_t = 3)]
        max_verifications: i64,
        #[arg(long, default_value_t = 3600)]
        deadline_secs: i64,
        #[arg(long, default_value_t = 300)]
        tool_timeout_secs: i64,
        #[arg(long)]
        root_goal: Option<String>,
        /// restricted: no outbound network for the orb while the run is active.
        #[arg(long, default_value = "restricted")]
        network: String,
        #[arg(long, default_value_t = 5)]
        max_runner_jobs: i64,
        /// Require a passing runner job before completion, e.g. '{"operation":"swift_test","runner":"m4"}'.
        #[arg(long)]
        verify_runner: Option<String>,
        /// Host suffixes the orb may reach through the auditing egress proxy (e.g. registry.npmjs.org).
        #[arg(long, value_delimiter = ',')]
        allow_egress: Vec<String>,
        /// orbd (first-party loop) or claude-code (unmodified Claude Code CLI; API-key auth only).
        #[arg(long, default_value = "orbd")]
        engine: String,
        /// Start from another run/thread's engine-neutral context.
        #[arg(long)]
        handoff_from: Option<String>,
        /// change | check (read-only, host checks) | investigate | fix (needs --parent).
        #[arg(long, default_value = "change")]
        kind: String,
        /// Registered project whose rules apply (orbd host project add).
        #[arg(long)]
        project: Option<String>,
        /// For a fix run: the completed investigation it must resolve.
        #[arg(long)]
        parent: Option<String>,
        /// Proof contract JSON file: {"criteria": [{id, description, command, expect, negative_control}]}.
        #[arg(long)]
        proof: Option<PathBuf>,
    },
    /// Show a run's proof bundle (and re-check its digests).
    Proof {
        run: String,
        #[arg(long)]
        json: bool,
    },
    List,
    Status {
        run: String,
    },
    /// Print the event stream (model messages, tool calls, diffs, test results, approvals).
    Watch {
        run: String,
        #[arg(long)]
        follow: bool,
        #[arg(long)]
        json: bool,
    },
    Approvals,
    Approve {
        id: String,
    },
    Deny {
        id: String,
        #[arg(long, default_value = "denied")]
        reason: String,
    },
    Pause {
        run: String,
    },
    Cancel {
        run: String,
    },
    /// Resume a paused run; ambiguous calls need --resolve <call_id>=retry|fail|applied.
    Resume {
        run: String,
        #[arg(long)]
        resolve: Option<String>,
    },
    /// Authorize one new paid attempt after an uncertain model request; preserves all costs.
    RetryModel {
        run: String,
        #[arg(long)]
        turn: i64,
        #[arg(long)]
        attempt: i64,
        #[arg(long)]
        reason: String,
    },
    /// Continue a finished session with a new instruction.
    Continue {
        run: String,
        message: String,
        #[arg(long, default_value_t = 3600)]
        extra_secs: i64,
    },
    /// Print the evidence receipt path and contents.
    Receipt {
        run: String,
    },
    /// Queue an instruction for the next complete turn (first-party engine only).
    Steer {
        run: String,
        message: String,
    },
    /// Print the complete verified diff, checking its recorded hash.
    Diff {
        run: String,
    },
    /// Record human acceptance/rejection; never applies, pushes or deploys.
    Review {
        run: String,
        #[arg(value_parser = ["accept", "reject"])]
        decision: String,
        #[arg(long)]
        reason: String,
    },
}

#[derive(Subcommand)]
enum ProjectOp {
    /// Load (or update) a project from a reviewed TOML spec.
    Add {
        #[arg(long)]
        file: PathBuf,
    },
    List,
    Show {
        id: String,
    },
    /// Resolve free text (name, owner/repo, URL) to a registered project.
    Resolve {
        text: String,
    },
}

#[derive(Subcommand)]
enum SecretOp {
    /// Value is read from stdin so it stays out of shell history and argv.
    Set {
        name: String,
    },
    Unset {
        name: String,
    },
    List,
}

#[derive(Subcommand)]
enum ServiceOp {
    Register {
        #[arg(long = "orb-name")]
        orb_name: String,
        name: String,
        #[arg(long)]
        command: String,
        #[arg(long, default_value = ".")]
        cwd: String,
        #[arg(long)]
        port: u16,
        #[arg(long)]
        health: Option<String>,
        #[arg(long, value_parser = parse_kv)]
        env: Vec<(String, String)>,
        #[arg(long, default_value = "on-failure")]
        restart: String,
        /// Start and wait for health after registering.
        #[arg(long)]
        start: bool,
    },
    Start {
        #[arg(long = "orb-name")]
        orb_name: String,
        name: String,
    },
    Stop {
        #[arg(long = "orb-name")]
        orb_name: String,
        name: String,
    },
    Restart {
        #[arg(long = "orb-name")]
        orb_name: String,
        name: String,
    },
    List {
        #[arg(long = "orb-name")]
        orb_name: String,
    },
    Logs {
        #[arg(long = "orb-name")]
        orb_name: String,
        name: String,
        #[arg(long, default_value_t = 8192)]
        max: usize,
    },
}

#[derive(Subcommand)]
enum EgressOp {
    /// Run the allowlisting proxy (default bind: the internal network gateway).
    Serve {
        #[arg(long)]
        bind: Option<String>,
    },
    /// Grant an orb egress to host suffixes for a time (e.g. registry.npmjs.org).
    Grant {
        #[arg(long = "orb-name")]
        orb_name: String,
        #[arg(long, value_delimiter = ',')]
        allow: Vec<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long, default_value_t = 3600)]
        ttl_secs: i64,
    },
    Revoke {
        id: String,
    },
    /// Show the audit log of proxied connections.
    Log {
        #[arg(long = "orb-name")]
        orb_name: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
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
        let cols: Vec<String> = st.column_names().map(str::to_string).collect();
        let rows = st.query_map([], |r| {
            let mut m = serde_json::Map::new();
            for (i, c) in cols.iter().enumerate() {
                let v: rusqlite::types::Value = r.get(i)?;
                m.insert(
                    c.clone(),
                    match v {
                        rusqlite::types::Value::Null => serde_json::Value::Null,
                        rusqlite::types::Value::Integer(i) => i.into(),
                        rusqlite::types::Value::Real(f) => f.into(),
                        rusqlite::types::Value::Text(t) => t.into(),
                        rusqlite::types::Value::Blob(_) => "<blob>".into(),
                    },
                );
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
        Cmd::App {
            home,
            bind,
            no_open,
        } => orbd::workbench::app(&home.unwrap_or_else(Host::default_home), &bind, !no_open)?,
        Cmd::Create { project, id } => {
            let conn = orb::create(&p, &project, id)?;
            println!(
                "created orb {} at {}",
                orb::row(&conn)?.orb_id,
                p.root.display()
            );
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
        Cmd::Submit {
            payload,
            timeout_ms,
        } => {
            let conn = orb::open(&p)?;
            println!("{}", tasks::submit(&conn, &payload, timeout_ms)?);
        }
        Cmd::Status { json } => {
            let v = status_json(&p)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                let o = &v["orb"];
                println!(
                    "orb {} provision={} activation={} epoch={} supervisor_running={}",
                    o["orb_id"],
                    o["provision_state"],
                    o["activation_state"],
                    o["activation_epoch"],
                    v["supervisor_running"]
                );
                println!(
                    "worker gen={} state={} container={}",
                    v["worker"]["generation"], v["worker"]["state"], v["worker"]["container_id"]
                );
                for h in v["hook_runs"].as_array().unwrap() {
                    println!(
                        "hook #{} {} epoch={} attempt={} status={} exit={} log={}",
                        h["id"],
                        h["kind"],
                        h["activation_epoch"],
                        h["attempt"],
                        h["status"],
                        h["exit_code"],
                        h["log_path"]
                    );
                }
                for s in v["services"].as_array().unwrap() {
                    println!(
                        "service {} state={} pid={} port={} starts={} restarts={}",
                        s["name"], s["state"], s["pid"], s["port"], s["starts"], s["restarts"]
                    );
                }
                for t in v["tasks"].as_array().unwrap() {
                    println!(
                        "task {} state={} token={} attempts={} paused_reason={}",
                        t["id"], t["state"], t["fence_token"], t["attempts"], t["paused_reason"]
                    );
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
            let image = worker::row(&conn)?
                .image
                .unwrap_or_else(|| worker::DEFAULT_IMAGE.into());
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
        Cmd::Thread { home, op } => thread_cmd(home.unwrap_or_else(Host::default_home), op)?,
        Cmd::Pilot { home, op } => pilot_cmd(home.unwrap_or_else(Host::default_home), op)?,
        Cmd::CrashPoints => {
            for c in orbd::crash::POINTS {
                println!("{c}");
            }
        }
    }
    let _ = services::probe; // keep public API referenced
    Ok(())
}

fn parse_kv(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .ok_or_else(|| "expected KEY=VALUE".into())
}

fn host_cmd(home: PathBuf, op: HostOp) -> Result<()> {
    // Inspection must not create a home or migrate/repair the host database.
    if let HostOp::Workbench { ref bind, control } = op {
        return orbd::workbench::serve(&home, bind, control);
    }
    if let HostOp::Goal {
        op: GoalOp::Show { ref id },
    } = op
    {
        let inspector = orbd::inspection::Inspector::open(&home)?;
        println!("{}", serde_json::to_string_pretty(&inspector.goal(id)?)?);
        return Ok(());
    }
    let h = Host::open(&home)?;
    match op {
        HostOp::Init => {
            h.ensure_network()?;
            let (tag, id) = h.ensure_base_image()?;
            println!(
                "base template {tag} ({id}); network {}",
                orbd::host::NETWORK
            );
        }
        HostOp::Create {
            name,
            repo,
            project,
            git_ref,
            size,
            no_snapshot,
            allow_egress,
        } => {
            let r = match project.as_deref() {
                Some(p) => {
                    let (spec, _) = orbd::projects::must(&h.conn, p)?;
                    if !allow_egress.is_empty() {
                        bail!(
                            "--project uses the registered restrictions.allow_egress; do not also pass --allow-egress"
                        );
                    }
                    h.create_for_project(&name, &spec, git_ref.as_deref(), &size, !no_snapshot)?
                }
                None => h.create_from(
                    &name,
                    &repo.ok_or_else(|| anyhow::anyhow!("--repo or --project is required"))?,
                    git_ref.as_deref(),
                    &size,
                    !no_snapshot,
                    &allow_egress,
                )?,
            };
            println!(
                "orb {} {} (container {}, {})",
                r.name,
                r.state,
                &r.container_id.unwrap_or_default()[..12],
                match &r.restored_from {
                    Some(k) => format!("restored from snapshot {k}"),
                    None => "provisioned by setup".into(),
                }
            );
        }
        HostOp::List { json } => {
            let all = h.list()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&all)?);
            } else {
                println!(
                    "{:<20} {:<10} {:<7} {:<12} REPO",
                    "NAME", "STATE", "SIZE", "SOURCE"
                );
                for r in all {
                    let src = if r.restored_from.is_some() {
                        "snapshot"
                    } else {
                        "setup"
                    };
                    println!(
                        "{:<20} {:<10} {:<7} {:<12} {}",
                        r.name, r.state, r.size, src, r.repo
                    );
                }
            }
        }
        HostOp::Status { name } => {
            let r = h.must(&name)?;
            let inner = status_json(&h.orb_paths(&r)).unwrap_or(serde_json::Value::Null);
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({ "host": r, "orb": inner }))?
            );
        }
        HostOp::Start { name } => {
            h.start(&name)?;
            println!("{name} running");
        }
        HostOp::Stop { name } => {
            h.stop(&name)?;
            println!("{name} stopped");
        }
        HostOp::Suspend { name } => {
            h.suspend(&name)?;
            println!("{name} suspended");
        }
        HostOp::Wake { name } => {
            h.wake(&name)?;
            println!("{name} running");
        }
        HostOp::Destroy { name } => {
            h.destroy(&name)?;
            println!("{name} destroyed");
        }
        HostOp::Workbench { .. } => unreachable!(),
        HostOp::Exec { name, cmd } => {
            let r = h.must(&name)?;
            orbd::host::ensure_orb_isolation(&r)?;
            let env = orbd::egress::proxy_env(&h, &name)?.unwrap_or_default();
            let cid = r.container_id.unwrap_or_default();
            let tty = unsafe { libc::isatty(0) } == 1;
            let mut args = vec!["exec".to_string(), "-i".into()];
            if tty {
                args.push("-t".into());
            }
            for (k, v) in env {
                args.extend(["-e".into(), format!("{k}={v}")]);
            }
            args.extend(["-w".into(), "/workspace/project".into(), cid]);
            if cmd.is_empty() {
                args.push("bash".into());
            } else {
                args.extend(cmd);
            }
            let st = std::process::Command::new("docker").args(&args).status()?;
            std::process::exit(st.code().unwrap_or(1));
        }
        HostOp::Submit {
            name,
            payload,
            timeout_ms,
        } => println!("{}", h.submit(&name, &payload, timeout_ms)?),
        HostOp::Service { op } => service_cmd(&h, op)?,
        HostOp::Project { op } => match op {
            ProjectOp::Add { file } => {
                let spec = orbd::projects::add(&h.conn, &std::fs::read_to_string(&file)?)?;
                println!("project {} ({}) registered", spec.id, spec.identity);
            }
            ProjectOp::List => println!(
                "{}",
                serde_json::to_string_pretty(&orbd::projects::list(&h.conn)?)?
            ),
            ProjectOp::Show { id } => {
                let (spec, sha) = orbd::projects::must(&h.conn, &id)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "spec": spec, "spec_sha256": sha })
                    )?
                );
            }
            ProjectOp::Resolve { text } => match orbd::projects::resolve(&h.conn, &text)? {
                Some(id) => println!("{id}"),
                None => bail!(
                    "no registered project matches {text:?}; register it with `orbd host project add --file projects/<id>.toml`"
                ),
            },
        },
        HostOp::Contract { orb_name } => println!(
            "{}",
            serde_json::to_string_pretty(&orbd::contract::inspect(&h, &orb_name)?)?
        ),
        HostOp::PortalOpen {
            orb_name,
            service,
            base,
        } => {
            use orbd::orbservices;
            orbservices::start(&h, &orb_name, &service)?;
            if !orbservices::wait_healthy(&h, &orb_name, &service, 60)? {
                bail!(
                    "service {service} did not become healthy; see `orbd host service logs --orb-name {orb_name} {service}`"
                );
            }
            let (a, b) = orbd::portal::portal_urls(&h.must(&orb_name)?, &service, &base)?;
            println!("{a}\n{b}");
        }
        HostOp::Egress { op } => match op {
            EgressOp::Serve { bind } => orbd::egress::serve(&home, bind.as_deref())?,
            EgressOp::Grant {
                orb_name,
                allow,
                reason,
                ttl_secs,
            } => println!(
                "{}",
                orbd::egress::grant(
                    &h,
                    &orb_name,
                    None,
                    &allow,
                    reason.as_deref(),
                    "operator",
                    ttl_secs
                )?
            ),
            EgressOp::Revoke { id } => println!(
                "{}",
                if orbd::egress::revoke(&h, &id)? {
                    "revoked"
                } else {
                    "not active"
                }
            ),
            EgressOp::Log { orb_name, limit } => println!(
                "{}",
                serde_json::to_string_pretty(&orbd::egress::recent_log(
                    &h,
                    orb_name.as_deref(),
                    limit
                )?)?
            ),
        },
        HostOp::PortalUrl {
            name,
            service,
            base,
        } => {
            let (a, b) = orbd::portal::portal_urls(&h.must(&name)?, &service, &base)?;
            println!("{a}\n{b}");
        }
        HostOp::Serve { bind } => orbd::portal::Portal::new(home).serve(&bind)?,
        HostOp::Agentd => orbd::coder::agentd(&home)?,
        HostOp::Runnerd { bind } => orbd::runners::runnerd(&home, &bind)?,
        HostOp::Runner { op } => runner_cmd(&h, op)?,
        HostOp::Agent { op } => agent_cmd(&h, op)?,
        HostOp::Goal { op } => match op {
            GoalOp::Create { id, file } => {
                orbd::goals::create(&h, &id, &std::fs::read_to_string(file)?)?;
                println!("{id}");
            }
            GoalOp::Start { id, confirm_spend } => {
                if !confirm_spend {
                    bail!("starting a goal can spend its declared budget; pass --confirm-spend");
                }
                orbd::goals::control(&h.conn, &id, "start")?;
            }
            GoalOp::Pause { id } => orbd::goals::control(&h.conn, &id, "pause")?,
            GoalOp::Cancel { id } => orbd::goals::control(&h.conn, &id, "cancel")?,
            GoalOp::Show { id } => println!(
                "{}",
                serde_json::to_string_pretty(&orbd::goals::show(&h, &id)?)?
            ),
            GoalOp::List => println!(
                "{}",
                serde_json::to_string_pretty(&orbd::goals::list(&h.conn)?)?
            ),
        },
        HostOp::Credential { op } => match op {
            SecretOp::Set { name } => {
                let mut v = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut v)?;
                h.set_credential(&name, Some(v.trim_end_matches('\n')))?;
                println!("set host credential {name}");
            }
            SecretOp::Unset { name } => {
                h.set_credential(&name, None)?;
                println!("removed {name}");
            }
            SecretOp::List => {
                for n in h.credential_names() {
                    println!("{n}");
                }
            }
        },
        HostOp::Secret { op } => match op {
            SecretOp::Set { name } => {
                let mut v = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut v)?;
                println!("set {}", h.set_secret(&name, v.trim_end_matches('\n'))?);
            }
            SecretOp::Unset { name } => println!(
                "{}",
                if h.unset_secret(&name)? {
                    "removed"
                } else {
                    "not set"
                }
            ),
            SecretOp::List => {
                for (k, _) in h.secrets() {
                    println!("{k}");
                }
            }
        },
        HostOp::Snapshots { op } => match op {
            SnapOp::List => {
                let mut st = h.conn.prepare("SELECT env_key, image, source_orb, uses, created_at, expires_at FROM snapshots ORDER BY created_at")?;
                let rows = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })?;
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

fn agent_cmd(h: &Host, op: AgentOp) -> Result<()> {
    use orbd::coder;
    let conn = &h.conn;
    match op {
        AgentOp::Start {
            orb_name: orb,
            goal,
            model,
            verify,
            protect,
            require,
            permissions,
            push_remote,
            push_prefix,
            max_turns,
            max_tool_calls,
            max_tokens,
            max_usd,
            max_verifications,
            deadline_secs,
            tool_timeout_secs,
            root_goal,
            network,
            max_runner_jobs,
            verify_runner,
            allow_egress,
            engine,
            handoff_from,
            kind,
            project,
            parent,
            proof,
        } => {
            let proof_contract = proof
                .map(|p| -> Result<serde_json::Value> {
                    Ok(serde_json::from_str(&std::fs::read_to_string(&p)?)?)
                })
                .transpose()?;
            let id = coder::create_run(
                h,
                &coder::RunSpec {
                    orb,
                    goal,
                    model,
                    verify_command: verify,
                    protect,
                    require,
                    permissions,
                    push_remote,
                    push_prefix,
                    max_turns,
                    max_tool_calls,
                    max_tokens,
                    max_usd,
                    max_verifications,
                    deadline_secs,
                    tool_timeout_secs,
                    root_goal_id: root_goal,
                    network,
                    max_runner_jobs,
                    verify_runner: verify_runner
                        .map(|v| serde_json::from_str(&v))
                        .transpose()?,
                    allow_egress,
                    engine,
                    handoff_from,
                    kind,
                    project,
                    parent_run: parent,
                    proof_contract,
                },
            )?;
            println!("{id}");
        }
        AgentOp::Proof { run, json } => {
            let row: Option<(i64, String, String, bool)> = conn.query_row(
                "SELECT seq, path, manifest_sha256, passed FROM proof_bundles WHERE run_id = ?1 ORDER BY seq DESC LIMIT 1", [&run],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok();
            let Some((seq, path, sha, passed)) = row else {
                bail!("run {run} has no proof bundle yet")
            };
            let dir = PathBuf::from(&path);
            let tampered = orbd::proof::verify_bundle(&dir)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "run": run, "attempt": seq, "path": path, "manifest_sha256": sha,
                    "passed": passed, "digests_ok": tampered.is_empty(), "tampered": tampered,
                    "manifest": serde_json::from_slice::<serde_json::Value>(&std::fs::read(dir.join("manifest.json"))?)? })
                    )?
                );
            } else {
                print!("{}", std::fs::read_to_string(dir.join("README.md"))?);
                println!(
                    "\nBundle: {path}\nManifest sha256: {sha}\nDigests: {}",
                    if tampered.is_empty() {
                        "all files match".to_string()
                    } else {
                        format!("MISMATCH {tampered:?}")
                    }
                );
            }
        }
        AgentOp::List => {
            let mut st = conn.prepare("SELECT id, orb, state, turns, tool_calls, cost_usd, substr(goal, 1, 60) FROM agent_runs ORDER BY created_at")?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, f64>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?;
            for row in rows {
                let (id, orb, state, t, tc, cost, goal) = row?;
                println!(
                    "{id}  {orb:<16} {state:<16} turns={t:<3} tools={tc:<4} ${cost:.4}  {goal}"
                );
            }
        }
        AgentOp::Status { run } => {
            let r = coder::load(conn, &run)?;
            let approvals: Vec<(String, String, String)> = conn
                .prepare("SELECT id, state, summary FROM agent_approvals WHERE run_id = ?1")?
                .query_map([&run], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "run": r.id, "root_goal_id": r.root_goal_id, "orb": r.orb, "state": r.state, "reason": r.state_reason,
                    "model": r.model, "goal": r.goal,
                    "usage": { "turns": r.turns, "tool_calls": r.tool_calls, "prompt_tokens": r.prompt_tokens,
                               "completion_tokens": r.completion_tokens, "cost_usd": r.cost_usd, "lost_model_calls": r.lost_model_calls,
                               "lost_cost_upper_usd": r.lost_cost_upper_usd,
                               "verifications": r.verifications },
                    "limits": { "max_turns": r.max_turns, "max_tool_calls": r.max_tool_calls, "max_tokens": r.max_tokens, "max_usd": r.max_usd,
                                "deadline_at": r.deadline_at },
                    "approvals": approvals, "receipt": r.receipt_path,
                }))?
            );
        }
        AgentOp::Watch { run, follow, json } => {
            let mut last = 0i64;
            loop {
                let mut st = conn.prepare("SELECT seq, at, type, data FROM agent_events WHERE run_id = ?1 AND seq > ?2 ORDER BY seq")?;
                let rows: Vec<(i64, i64, String, String)> = st
                    .query_map(rusqlite::params![run, last], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                for (seq, at, ty, data) in rows {
                    last = seq;
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({ "seq": seq, "at": at, "type": ty, "data": serde_json::from_str::<serde_json::Value>(&data)? })
                        );
                    } else {
                        let d: serde_json::Value = serde_json::from_str(&data)?;
                        println!(
                            "{seq:>4} {:>13} {ty:<20} {}",
                            at,
                            coder::format_event(&ty, &d)
                        );
                    }
                }
                let state: String =
                    conn.query_row("SELECT state FROM agent_runs WHERE id = ?1", [&run], |r| {
                        r.get(0)
                    })?;
                if !follow || matches!(state.as_str(), "Completed" | "Failed" | "Cancelled") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
        AgentOp::Approvals => {
            let mut st = conn.prepare("SELECT id, run_id, kind, summary, payload_sha256 FROM agent_approvals WHERE state = 'Pending' ORDER BY created_at")?;
            for row in st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })? {
                let (id, run, kind, summary, sha) = row?;
                println!(
                    "{id}  {run}  {kind}  {summary}  (payload sha256 {})",
                    &sha[..12]
                );
            }
        }
        AgentOp::Approve { id } => {
            coder::decide_approval(conn, &id, true, None)?;
            println!("{id} approved");
        }
        AgentOp::Deny { id, reason } => {
            coder::decide_approval(conn, &id, false, Some(&reason))?;
            println!("{id} denied");
        }
        AgentOp::Pause { run } => {
            coder::request_flag(conn, &run, "pause")?;
            println!("pause requested");
        }
        AgentOp::Cancel { run } => {
            coder::request_flag(conn, &run, "cancel")?;
            println!("cancel requested");
        }
        AgentOp::Resume { run, resolve } => {
            let res = resolve
                .as_deref()
                .map(|r| {
                    r.split_once('=').ok_or_else(|| {
                        anyhow::anyhow!("use --resolve <call_id>=retry|fail|applied")
                    })
                })
                .transpose()?;
            coder::resume(conn, &run, res)?;
            println!("{run} resumed");
        }
        AgentOp::RetryModel {
            run,
            turn,
            attempt,
            reason,
        } => {
            coder::retry_model(conn, &run, turn, attempt, &reason)?;
            println!(
                "{run}: one replacement for model turn {turn} attempt {attempt} authorized; prior reservations retained"
            );
        }
        AgentOp::Continue {
            run,
            message,
            extra_secs,
        } => {
            coder::continue_run(conn, &run, &message, extra_secs)?;
            println!("{run} continuing");
        }
        AgentOp::Steer { run, message } => {
            println!("queued instruction {}", coder::steer(conn, &run, &message)?);
        }
        AgentOp::Review {
            run,
            decision,
            reason,
        } => {
            coder::review_result(conn, &run, decision == "accept", &reason)?;
            println!("{run}: {decision} recorded (no apply, push or deploy)");
        }
        AgentOp::Diff { run } => {
            let (path, sha): (Option<String>, Option<String>) = conn.query_row(
                "SELECT diff_path, diff_sha256 FROM agent_runs WHERE id = ?1",
                [&run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let path = path.ok_or_else(|| {
                anyhow::anyhow!("no verification diff yet; use watch for live edits")
            })?;
            let bytes = std::fs::read(&path)?;
            if Some(orbd::util::sha256_hex(&bytes)) != sha {
                bail!("diff hash mismatch");
            }
            use std::io::Write;
            std::io::stdout().write_all(&bytes)?;
        }
        AgentOp::Receipt { run } => {
            let r = coder::load(conn, &run)?;
            let p = r
                .receipt_path
                .ok_or_else(|| anyhow::anyhow!("run {run} has no receipt (state {})", r.state))?;
            println!("{p}");
            println!("{}", std::fs::read_to_string(&p)?);
        }
    }
    Ok(())
}

fn runner_cmd(h: &Host, op: RunnerOp) -> Result<()> {
    use orbd::runners;
    match op {
        RunnerOp::Token { name, ttl_secs } => {
            println!("{}", runners::create_enrollment(h, &name, ttl_secs)?)
        }
        RunnerOp::List => println!(
            "{}",
            serde_json::to_string_pretty(&runners::runners_json(&h.conn)?)?
        ),
        RunnerOp::Revoke { runner } => println!(
            "revoked; {} unfinished job(s) requeued or ended",
            runners::revoke(h, &runner)?
        ),
        RunnerOp::Submit {
            orb_name,
            op,
            args,
            runner,
            os,
            timeout_secs,
            max_attempts,
            key,
            root_goal,
        } => {
            let key = key.unwrap_or_else(|| {
                format!(
                    "cli:{}",
                    hex::encode(orbd_runner::proto::random_bytes::<6>())
                )
            });
            let limits = orbd_runner::proto::Limits::default();
            let source = runners::export_orb_source(
                h,
                &orb_name,
                &format!("{key}:source"),
                limits.max_source_bytes,
            )?;
            let id = runners::submit(
                &h.conn,
                &runners::JobRequest {
                    client_key: Some(key.clone()),
                    root_goal_id: root_goal.unwrap_or_else(|| format!("goal-{key}")),
                    run_id: None,
                    orb: Some(orb_name),
                    operation: op,
                    args: serde_json::from_str(&args)?,
                    note: None,
                    requirements: serde_json::json!({ "runner": runner, "os": os }),
                    source,
                    timeout_secs,
                    deadline_at: None,
                    max_attempts,
                    limits,
                },
            )?;
            println!("{id}");
        }
        RunnerOp::Jobs => {
            let mut st = h.conn.prepare("SELECT id, state, operation, runner_id, attempt, fence_token FROM runner_jobs ORDER BY created_at")?;
            for row in st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            })? {
                let (id, st, op, rn, at, f) = row?;
                println!(
                    "{id}  {st:<11} {op:<16} runner={} attempt={at} fence={f:?}",
                    rn.unwrap_or_default()
                );
            }
        }
        RunnerOp::Job { id, log } => {
            let mut j = runners::job_json(&h.conn, &id)?;
            j["events"] = serde_json::Value::Array(runners::events_since(&h.conn, &id, 0, log)?);
            println!("{}", serde_json::to_string_pretty(&j)?);
        }
        RunnerOp::Cancel { id } => println!(
            "{}",
            if runners::cancel(&h.conn, &id, "operator")? {
                "cancelled"
            } else {
                "not active"
            }
        ),
        RunnerOp::Relay {
            listen,
            to,
            pause_file,
        } => runners::relay(&listen, &to, pause_file.as_deref())?,
        RunnerOp::Artifact { sha256, out } => {
            std::fs::write(&out, runners::read_blob(&h.home, &sha256)?)?;
            println!("{} verified ({sha256})", out.display());
        }
    }
    Ok(())
}

fn pilot_cmd(home: PathBuf, op: PilotOp) -> Result<()> {
    use orbd::coder::pilot;
    let h = Host::open(&home)?;
    match op {
        PilotOp::Ask {
            request,
            model,
            max_turns,
            max_usd,
            wait,
        } => {
            let id = pilot::ask(
                &h.conn,
                &pilot::Ask {
                    request,
                    model,
                    max_turns,
                    max_usd,
                    by: operator(),
                },
            )?;
            if !wait {
                println!("{id}");
                return Ok(());
            }
            loop {
                let v = pilot::show(&h.conn, &id)?;
                if v["state"] != "Running" {
                    print!("{}", pilot::render(&v));
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
        PilotOp::Show { session, json } => {
            let v = pilot::show(&h.conn, &session)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?)
            } else {
                print!("{}", pilot::render(&v))
            }
        }
        PilotOp::List => {
            let mut st = h.conn.prepare(
                "SELECT id, state, substr(request, 1, 70) FROM pilot_sessions ORDER BY created_at",
            )?;
            for r in st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (id, st, req) = r?;
                println!("{id}  {st:<8} {req}");
            }
        }
        PilotOp::Confirm { action } => println!(
            "{}",
            serde_json::to_string_pretty(&pilot::decide(&h, &action, true, &operator())?)?
        ),
        PilotOp::Decline { action } => println!(
            "{}",
            serde_json::to_string_pretty(&pilot::decide(&h, &action, false, &operator())?)?
        ),
    }
    Ok(())
}

fn operator() -> String {
    format!(
        "human:{}",
        std::env::var("USER").unwrap_or_else(|_| "operator".into())
    )
}

fn thread_cmd(home: PathBuf, op: ThreadOp) -> Result<()> {
    use orbd::threads;
    let h = Host::open(&home)?;
    let c = &h.conn;
    let pp = |v: &serde_json::Value| println!("{}", serde_json::to_string_pretty(v).unwrap());
    match op {
        ThreadOp::List { limit } => pp(&serde_json::json!(threads::list_threads(c, limit)?)),
        ThreadOp::Show { id } => pp(&threads::show(c, &id)?),
        ThreadOp::Context { id } => pp(&threads::context(c, &id)?),
        ThreadOp::Search { query, limit } => {
            pp(&serde_json::json!(threads::search(c, &query, limit)?))
        }
        ThreadOp::Why { target } => pp(&threads::find_related_changes(c, &target, 20)?),
        ThreadOp::IngestGit {
            orb_name,
            thread,
            max,
        } => println!(
            "indexed {} commit(s)",
            threads::ingest_git(&h, &orb_name, &thread, max)?
        ),
        ThreadOp::Decision {
            thread,
            summary,
            rationale,
            evidence,
        } => println!(
            "{}",
            threads::record_decision(
                c,
                &thread,
                &summary,
                &rationale,
                serde_json::from_str(&evidence)?,
                "operator"
            )?
        ),
        ThreadOp::Link {
            kind,
            id,
            thread,
            url,
            title,
            body,
        } => println!(
            "{}",
            threads::record_link(
                c,
                thread.as_deref(),
                &kind,
                &id,
                url.as_deref(),
                title.as_deref(),
                body.as_deref(),
                "operator-cli"
            )?
        ),
        ThreadOp::Reindex { id } => println!("indexed {} doc(s)", threads::reindex(c, &id)?),
        ThreadOp::Investigate { run, assumption } => {
            let iid = orbd::learning::investigate(c, &run, assumption.as_deref(), &operator())?;
            pp(&orbd::learning::show_investigation(c, &iid)?);
        }
        ThreadOp::Investigation { id } => pp(&orbd::learning::show_investigation(c, &id)?),
        ThreadOp::Assume { id, text } => {
            orbd::learning::set_assumption(c, &id, &text)?;
            println!("recorded");
        }
        ThreadOp::Propose {
            investigation,
            thread,
            kind,
            path,
            mode,
            file,
            orb_name,
            rationale,
        } => {
            let text = anyhow::Context::with_context(std::fs::read_to_string(&file), || {
                format!("read {}", file.display())
            })?;
            let base = match &orb_name {
                Some(o) => orbd::learning::committed_file(&h, o, &path)?,
                None => None,
            };
            println!(
                "{}",
                orbd::learning::propose(
                    c,
                    investigation.as_deref(),
                    thread.as_deref(),
                    &kind,
                    &path,
                    base,
                    &mode,
                    &text,
                    &rationale,
                    &operator()
                )?
            );
        }
        ThreadOp::Proposals { investigation } => pp(&serde_json::json!(
            orbd::learning::list_proposals(c, investigation.as_deref())?
        )),
        ThreadOp::ProposalVerify {
            id,
            broken_run,
            fixed_run,
            command,
        } => pp(&orbd::learning::verify(
            &h,
            &id,
            &broken_run,
            &fixed_run,
            &command,
        )?),
        ThreadOp::ProposalApprove { id, note } => pp(&orbd::learning::review(
            &h,
            &id,
            true,
            &operator(),
            note.as_deref(),
        )?),
        ThreadOp::ProposalReject { id, note } => pp(&orbd::learning::review(
            &h,
            &id,
            false,
            &operator(),
            Some(&note),
        )?),
    }
    Ok(())
}

fn service_cmd(h: &Host, op: ServiceOp) -> Result<()> {
    use orbd::orbservices::{self, Spec};
    match op {
        ServiceOp::Register {
            orb_name,
            name,
            command,
            cwd,
            port,
            health,
            env,
            restart,
            start,
        } => {
            let spec = Spec {
                command,
                cwd,
                port,
                health,
                env: env.into_iter().collect(),
                restart,
            };
            orbservices::register(h, &orb_name, &name, &spec, "operator", None)?;
            println!("registered {name} (port {port})");
            if start {
                orbservices::start(h, &orb_name, &name)?;
                let ok = orbservices::wait_healthy(h, &orb_name, &name, 60)?;
                println!(
                    "{}",
                    if ok {
                        "healthy"
                    } else {
                        "not healthy (see logs)"
                    }
                );
            }
        }
        ServiceOp::Start { orb_name, name } => {
            orbservices::start(h, &orb_name, &name)?;
            println!(
                "{}",
                if orbservices::wait_healthy(h, &orb_name, &name, 60)? {
                    "healthy"
                } else {
                    "started (not healthy yet)"
                }
            );
        }
        ServiceOp::Stop { orb_name, name } => {
            orbservices::stop(h, &orb_name, &name)?;
            println!("stopped");
        }
        ServiceOp::Restart { orb_name, name } => {
            orbservices::stop(h, &orb_name, &name)?;
            orbservices::start(h, &orb_name, &name)?;
            println!(
                "{}",
                if orbservices::wait_healthy(h, &orb_name, &name, 60)? {
                    "healthy"
                } else {
                    "restarted"
                }
            );
        }
        ServiceOp::List { orb_name } => println!(
            "{}",
            serde_json::to_string_pretty(&orbservices::all(h, &orb_name)?)?
        ),
        ServiceOp::Logs {
            orb_name,
            name,
            max,
        } => print!("{}", orbservices::logs(h, &orb_name, &name, max)?),
    }
    Ok(())
}

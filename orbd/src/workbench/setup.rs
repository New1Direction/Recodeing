//! Operator-only setup. Provider secrets never enter the command journal.
use crate::{
    host::{Host, validate_name},
    procs,
    util::{nonce, now_ms},
};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

pub fn view(conn: &Connection) -> Result<Value> {
    // Read-only clients may inspect a host predating this migration.
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='workbench_provider')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(json!({"provider":null,"jobs":[]}));
    }
    let provider = conn.query_row("SELECT provider,model,input_per_mtok,output_per_mtok FROM workbench_provider WHERE id=1", [], |r| Ok(json!({
        "provider":r.get::<_,String>(0)?,"model":r.get::<_,String>(1)?,
        "input_per_mtok":r.get::<_,f64>(2)?,"output_per_mtok":r.get::<_,f64>(3)?
    }))).optional()?;
    let mut st = conn.prepare("SELECT id,name,state,error,orb FROM workbench_setup_jobs ORDER BY created_at DESC LIMIT 50")?;
    let jobs = st.query_map([], |r| Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,
        "state":r.get::<_,String>(2)?,"error":r.get::<_,Option<String>>(3)?,"orb":r.get::<_,Option<String>>(4)?})))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"provider":provider,"jobs":jobs}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderRequest {
    provider: String,
    key: String,
    model: Option<String>,
    input_per_mtok: Option<f64>,
    output_per_mtok: Option<f64>,
}

fn credential(provider: &str) -> Result<(&'static str, &'static str)> {
    match provider {
        "anthropic" => Ok(("ANTHROPIC_API_KEY", "https://api.anthropic.com/v1")),
        "openrouter" => Ok(("OPENROUTER_API_KEY", "https://openrouter.ai/api/v1")),
        _ => bail!("Choose Anthropic or OpenRouter"),
    }
}

fn models(provider: &str, key: &str) -> Result<Vec<Value>> {
    let (_, trusted) = credential(provider)?;
    if key.is_empty() || key.len() > 8192 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        bail!("Enter a nonempty API key without whitespace");
    }
    // Only a host administrator can opt into a custom metadata endpoint. The
    // browser cannot choose a destination or authorize key forwarding/redirects.
    let base = if std::env::var("ORBD_ALLOW_KEY_TO_CUSTOM_BASE").as_deref() == Ok("1") {
        std::env::var("ORBD_MODEL_BASE_URL").unwrap_or_else(|_| trusted.into())
    } else {
        trusted.into()
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into();
    let get = |suffix: &str| -> Result<Value> {
        let mut req = agent.get(format!("{}{suffix}", base.trim_end_matches('/')));
        if provider == "anthropic" {
            req = req
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
        } else {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        let mut response = req.call().map_err(|_| {
            anyhow::anyhow!(
                "Provider could not be reached; check your connection and retry explicitly"
            )
        })?;
        if response.status().as_u16() != 200 {
            bail!(
                "Provider refused access (HTTP {}). Check your API key and account permissions",
                response.status().as_u16()
            );
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_to_string()
            .map_err(|_| anyhow::anyhow!("Provider metadata could not be read"))?;
        serde_json::from_str(&body)
            .map_err(|_| anyhow::anyhow!("Provider returned invalid metadata"))
    };
    // OpenRouter's public models endpoint alone does not validate a key.
    if provider == "openrouter" {
        get("/key")?;
    }
    let response = get(if provider == "anthropic" {
        "/models?limit=100"
    } else {
        "/models"
    })?;
    let entries = response["data"]
        .as_array()
        .context("Provider returned no model list")?;
    let price = |v: &Value| {
        v.as_f64()
            .or_else(|| v.as_str()?.parse().ok())
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| n * 1e6)
    };
    let mut result = Vec::new();
    for entry in entries.iter().take(1000) {
        let Some(id) = entry["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 200)
        else {
            continue;
        };
        let (input, output) = if provider == "openrouter" {
            (
                price(&entry["pricing"]["prompt"]),
                price(&entry["pricing"]["completion"]),
            )
        } else if id == "claude-haiku-4-5" || id.starts_with("claude-haiku-4-5-20") {
            // Standard uncached pricing, checked 2026-10-27 against Anthropic's
            // pricing documentation. Other models require explicit rates.
            (Some(1.0), Some(5.0))
        } else {
            (None, None)
        };
        result.push(json!({"id":id,"name":entry["display_name"].as_str().or(entry["name"].as_str()).unwrap_or(id),
            "input_per_mtok":input,"output_per_mtok":output}));
    }
    if result.is_empty() {
        bail!("No usable models were returned for this account");
    }
    Ok(result)
}

pub fn provider_request(home: &Path, action: &str, bytes: &[u8]) -> Result<Value> {
    let r: ProviderRequest = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Invalid provider setup fields"))?;
    if action == "models" {
        return Ok(json!({"models":models(&r.provider, &r.key)?}));
    }
    if action != "provider" {
        bail!("Unknown setup action");
    }
    let Some(_lock) = procs::try_flock(&home.join("workbench-control.lock"))? else {
        bail!("Another command is in progress; retry after it finishes");
    };
    let h = Host::open(home)?;
    let active: bool = h.conn.query_row("SELECT EXISTS(SELECT 1 FROM agent_runs WHERE state NOT IN ('Completed','Failed','Cancelled')) OR EXISTS(SELECT 1 FROM pilot_sessions WHERE state='Running') OR EXISTS(SELECT 1 FROM goals WHERE state IN ('Running','Paused'))", [], |r| r.get(0))?;
    if active {
        bail!("Finish or cancel active and paused work before changing provider settings");
    }
    let available = models(&r.provider, &r.key)?;
    let selected = available
        .iter()
        .find(|m| m["id"].as_str() == r.model.as_deref())
        .context("Choose a model available to this API key")?;
    let input = selected["input_per_mtok"]
        .as_f64()
        .or(r.input_per_mtok)
        .context("Enter the model's current input price per million tokens")?;
    let output = selected["output_per_mtok"]
        .as_f64()
        .or(r.output_per_mtok)
        .context("Enter the model's current output price per million tokens")?;
    if ![input, output].iter().all(|p| p.is_finite() && *p >= 0.0)
        || r.provider == "anthropic" && (input == 0.0 || output == 0.0)
    {
        bail!("Model prices must be finite and nonnegative; Anthropic prices must be positive");
    }
    // CLI writers also admit work. Recheck under the same write lock they need,
    // after the network lookup, before replacing any running daemon or key.
    let tx =
        rusqlite::Transaction::new_unchecked(&h.conn, rusqlite::TransactionBehavior::Immediate)?;
    let active: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_runs WHERE state NOT IN ('Completed','Failed','Cancelled')) OR EXISTS(SELECT 1 FROM pilot_sessions WHERE state='Running') OR EXISTS(SELECT 1 FROM goals WHERE state IN ('Running','Paused'))", [], |r| r.get(0))?;
    if active {
        bail!("Finish or cancel active and paused work before changing provider settings");
    }
    stop_owned_supervisor(&h)?;
    h.set_credential(credential(&r.provider)?.0, Some(&r.key))?;
    tx.execute("INSERT INTO workbench_provider VALUES (1,?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET provider=excluded.provider,model=excluded.model,input_per_mtok=excluded.input_per_mtok,output_per_mtok=excluded.output_per_mtok",
        params![r.provider, r.model, input, output])?;
    tx.commit()?;
    Ok(json!({"saved":true}))
}

fn stop_owned_supervisor(h: &Host) -> Result<()> {
    let home = &h.home;
    if !procs::flock_held(&home.join("agentd.lock"))? {
        return Ok(());
    }
    let owner: Value = std::fs::read(home.join("workbench-agentd.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let pid = owner["pid"]
        .as_i64()
        .and_then(|p| i32::try_from(p).ok())
        .context(
            "An independently managed supervisor is running; provider settings cannot replace it",
        )?;
    let start = owner["start"]
        .as_u64()
        .context("Supervisor identity unavailable")?;
    if !procs::is_same_process(pid, start) {
        bail!("Supervisor identity changed; no process was stopped");
    }
    let lease_pid: Option<i32> =
        h.conn
            .query_row("SELECT owner_pid FROM agent_lease WHERE id=1", [], |r| {
                r.get(0)
            })?;
    if lease_pid != Some(pid) {
        bail!("Another supervisor owns this host; no process was stopped");
    }
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    for _ in 0..100 {
        if !procs::flock_held(&home.join("agentd.lock"))? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!("Supervisor is still stopping; settings were not changed")
}

pub fn ensure_supervisor(h: &Host) -> Result<()> {
    super::install::ready(&h.conn)?;
    if procs::flock_held(&h.home.join("agentd.lock"))? {
        return Ok(());
    }
    let profile = view(&h.conn)?["provider"].clone();
    // Existing CLI-managed hosts retain their queue-only/manual-daemon behavior.
    if profile.is_null() {
        return Ok(());
    }
    let log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(h.home.join("workbench-agentd.log"))?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["host", "agentd"])
        .env("ORBD_HOME", &h.home)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env(
            "ORBD_MODEL_PROVIDER",
            profile["provider"].as_str().context("provider")?,
        )
        .env(
            "ORBD_MODEL_ONLY",
            profile["model"].as_str().context("model")?,
        )
        .env(
            "ORBD_PRICE_IN_PER_MTOK",
            profile["input_per_mtok"].to_string(),
        )
        .env(
            "ORBD_PRICE_OUT_PER_MTOK",
            profile["output_per_mtok"].to_string(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()?;
    let pid = child.id() as i32;
    let start = procs::start_time(pid).context("Supervisor exited before startup")?;
    crate::util::atomic_write(
        &h.home.join("workbench-agentd.json"),
        json!({"pid":pid,"start":start}).to_string().as_bytes(),
    )?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    for _ in 0..100 {
        if procs::flock_held(&h.home.join("agentd.lock"))?
            && std::os::unix::net::UnixStream::connect(h.home.join("agentd.sock")).is_ok()
        {
            return Ok(());
        }
        if !procs::is_same_process(pid, start) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!(
        "Supervisor did not become ready. No new task was started; check host prerequisites and retry"
    )
}

pub fn recover_jobs(home: &Path) -> Result<()> {
    Host::open(home)?.conn.execute("UPDATE workbench_setup_jobs SET state='Interrupted',error='Setup was interrupted. Review the project and retry explicitly.',updated_at=?1 WHERE state IN ('Queued','Running')", [now_ms()])?;
    Ok(())
}

pub fn create_workspace(h: &Host, name: &str, source: &str, confirmed: bool) -> Result<Value> {
    super::install::ready(&h.conn)?;
    if !confirmed {
        bail!("Confirm repository setup hooks and image downloads before creating a workspace");
    }
    validate_name(name)?;
    let source = source.trim();
    if !Path::new(source).is_absolute() {
        let parts: Vec<_> = source
            .strip_prefix("https://github.com/")
            .unwrap_or("")
            .trim_end_matches('/')
            .split('/')
            .collect();
        if parts.len() != 2
            || !parts.iter().all(|s| {
                !s.is_empty()
                    && !s.starts_with('.')
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        {
            bail!(
                "Choose an absolute folder path on this host or a public https://github.com/owner/repo URL"
            );
        }
    } else if !Path::new(source).is_dir() {
        bail!("Project folder was not found on this host");
    }
    if h.get(name)?.is_some() {
        bail!("A workspace with this name already exists; choose another name");
    }
    let id = format!("setup-{}", nonce());
    h.conn.execute("INSERT INTO workbench_setup_jobs(id,name,source,state,created_at,updated_at) VALUES (?1,?2,?3,'Queued',?4,?4)", params![id,name,source,now_ms()])?;
    dispatch_workspace(&h.home, &id);
    Ok(json!({"job":id,"accepted":true}))
}

pub fn retry_workspace(h: &Host, id: &str, confirmed: bool) -> Result<Value> {
    super::install::ready(&h.conn)?;
    if !confirmed {
        bail!("Confirm repository setup hooks before retrying");
    }
    let name: String = h
        .conn
        .query_row(
            "SELECT name FROM workbench_setup_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .context("Setup job not found")?;
    if h.get(&name)?.is_some_and(|r| r.state == "Failed") {
        bail!(
            "This workspace has failed provisioning. Its files were preserved; create a workspace with a new name after correcting the setup problem"
        );
    }
    if h.conn.execute("UPDATE workbench_setup_jobs SET state='Queued',error=NULL,updated_at=?1 WHERE id=?2 AND state IN ('Interrupted','Failed')", params![now_ms(),id])? != 1 {
        bail!("Workspace setup is not awaiting a retry");
    }
    dispatch_workspace(&h.home, id);
    Ok(json!({"job":id,"accepted":true}))
}

fn dispatch_workspace(home: &Path, id: &str) {
    let (home, id) = (home.to_path_buf(), id.to_string());
    std::thread::spawn(move || {
        let result = (|| -> Result<()> {
            let h = Host::open(&home)?;
            if h.conn.execute("UPDATE workbench_setup_jobs SET state='Running',updated_at=?1 WHERE id=?2 AND state='Queued'", params![now_ms(),id])? != 1 { return Ok(()); }
            let (name, source): (String, String) = h.conn.query_row(
                "SELECT name,source FROM workbench_setup_jobs WHERE id=?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let created = if h.get(&name)?.is_some_and(|r| r.step == "Started") {
                h.must(&name)
            } else {
                h.create_from(&name, &source, None, "small", true, &[])
            };
            let (state, error, orb) = match created {
                Ok(_) => ("Completed", None, Some(name)),
                Err(_) => (
                    "Failed",
                    Some(
                        "Workspace setup failed. Check Docker access, isolation prerequisites, committed repository contents and project hooks. Files were preserved; if provisioning marked the workspace Failed, use a new workspace name.",
                    ),
                    None,
                ),
            };
            h.conn.execute("UPDATE workbench_setup_jobs SET state=?1,error=?2,orb=?3,updated_at=?4 WHERE id=?5", params![state,error,orb,now_ms(),id])?;
            Ok(())
        })();
        if result.is_err() {
            eprintln!(
                "workbench: workspace setup journal unavailable; inspect setup state before retrying"
            );
        }
    });
}

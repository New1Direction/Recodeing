//! Installed-package setup uses the normal operator journal and OS authorization.
use crate::host::Host;
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
};

fn packaged() -> bool {
    std::env::var("ORBD_PACKAGED").as_deref() == Ok("1")
}

pub fn view(conn: &Connection) -> Result<Value> {
    if !packaged() {
        return Ok(Value::Null);
    }
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='workbench_installation')",
        [],
        |r| r.get(0),
    )?;
    let state = if exists {
        conn.query_row(
            "SELECT state,error FROM workbench_installation WHERE id=1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?
    } else {
        None
    };
    let (state, error) = state.unwrap_or(("Needed".into(), None));
    Ok(json!({"state":state,"error":error,"bun_version":"1.3.10"}))
}

pub fn ready(conn: &Connection) -> Result<()> {
    if packaged() && view(conn)?["state"] != "Ready" {
        bail!("Finish installation in Setup before creating workspaces or starting work");
    }
    Ok(())
}

pub fn recover(home: &Path) -> Result<()> {
    Host::open(home)?.conn.execute("UPDATE workbench_installation SET state='Interrupted',error='Installation was interrupted. Review any partial system changes, then retry explicitly.' WHERE state='Running'", [])?;
    Ok(())
}

pub fn prepare(h: &Host, confirmed: bool) -> Result<Value> {
    if !confirmed {
        bail!("Confirm the host permissions and downloads before finishing installation");
    }
    if !packaged() {
        bail!("Host installation is available only through the installed Linux package");
    }
    let tx =
        rusqlite::Transaction::new_unchecked(&h.conn, rusqlite::TransactionBehavior::Immediate)?;
    let active: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_runs WHERE state NOT IN ('Completed','Failed','Cancelled')) OR EXISTS(SELECT 1 FROM pilot_sessions WHERE state='Running') OR EXISTS(SELECT 1 FROM goals WHERE state IN ('Running','Paused'))", [], |r| r.get(0))?;
    if active {
        bail!("Finish or cancel active and paused work before configuring the host");
    }
    if view(&tx)?["state"] == "Running" {
        bail!("Installation is already running; inspect its status before retrying");
    }
    tx.execute("INSERT INTO workbench_installation VALUES(1,'Running',NULL) ON CONFLICT(id) DO UPDATE SET state='Running',error=NULL", [])?;
    tx.commit()?;
    let home = h.home.clone();
    std::thread::spawn(move || {
        // Never forward provider credentials or arbitrary command paths into setup.
        let mut command = Command::new("/usr/lib/imorb/prepare");
        command
            .env_clear()
            .env("PATH", "/usr/lib/imorb/bin:/usr/bin:/bin:/usr/sbin:/sbin");
        for name in [
            "HOME",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "XAUTHORITY",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let success = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if let Ok(h) = Host::open(&home) {
            let error = (!success).then_some("Host setup did not finish. Check your connection and approve the system authorization prompt, then retry explicitly. Partial runtime/system changes are preserved; nothing was rolled back or automatically retried.");
            let _ = h.conn.execute(
                "UPDATE workbench_installation SET state=?1,error=?2 WHERE id=1",
                rusqlite::params![if success { "Ready" } else { "Failed" }, error],
            );
        }
    });
    Ok(json!({"accepted":true,"installation":true}))
}

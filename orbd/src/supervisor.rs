//! The authoritative supervisor: activation, reconnection, task dispatch and
//! receipt commit, service supervision, deactivation.
use crate::config::Config;
use crate::crash;
use crate::hooks::{self, HookCall};
use crate::orb::{self, Lease, OrbRow};
use crate::paths::OrbPaths;
use crate::services::Manager;
use crate::spool::{self, Job, ReceiptError, Spool};
use crate::tasks::{self, Decision};
use crate::util::{boot_id, now_ms};
use crate::worker;
use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Same orb activation, supervisor restarted: attach, no resume.
    Reconnect,
    /// Genuine activation or wake: new epoch, resume runs.
    NewEpoch(String),
    /// A previous attempt at this epoch's activation did not finish.
    ContinueEpoch(String),
    /// Crashed mid-deactivation: finish it first.
    FinishDeactivation,
}

pub fn plan(state: &str, recorded_boot: Option<&str>, current_boot: &str, epoch: i64) -> Plan {
    let same_boot = recorded_boot == Some(current_boot);
    match state {
        "Active" if same_boot => Plan::Reconnect,
        "Active" => Plan::NewEpoch(format!(
            "wake: host boot id changed ({} -> {current_boot})",
            recorded_boot.unwrap_or("?")
        )),
        "Inactive" if epoch == 0 => Plan::NewEpoch("initial activation".into()),
        "Inactive" => Plan::NewEpoch("reactivation".into()),
        "Activating" | "ActivationFailed" if same_boot || recorded_boot.is_none() => {
            Plan::ContinueEpoch(format!("retry incomplete activation ({state})"))
        }
        "Activating" | "ActivationFailed" => {
            Plan::NewEpoch("wake during incomplete activation".into())
        }
        "Deactivating" => Plan::FinishDeactivation,
        _ => Plan::NewEpoch(format!("unknown state {state}")),
    }
}

pub struct UpOpts {
    pub drain_ms: i64,
}

pub struct Supervisor {
    pub conn: Connection,
    pub p: OrbPaths,
    spool: Spool,
    lease: Lease,
    orb: OrbRow,
    services: Manager,
    worker_boot: Option<String>,
    last_docker_check: i64,
    last_renew: i64,
    container_id: String,
    opts: UpOpts,
    cfg: Config,
    last_tick: i64,
    grace_until: i64,
}

macro_rules! log {
    ($s:expr, $($a:tt)*) => { eprintln!("orbd[e{}] {}", $s.lease.epoch, format!($($a)*)) };
}

impl Supervisor {
    pub fn start(p: OrbPaths, opts: UpOpts) -> Result<Self> {
        let conn = orb::open(&p)?;
        let lease = orb::acquire_lease(&conn, &p)?;
        hooks::recover(&conn)?;
        let orb = orb::row(&conn)?;
        if orb.provision_state != "Provisioned" {
            bail!(
                "orb is {} — refusing to start (fail closed). Run `orbd provision`.",
                orb.provision_state
            );
        }
        let cfg = Config::load(&orb.project_dir)?;
        let services = Manager::new(
            p.clone(),
            orb.project_dir.clone(),
            orb.orb_id.clone(),
            cfg.services.clone(),
        );
        conn.execute(
            "UPDATE orb SET desired_state = 'Active', updated_at = ?1",
            [now_ms()],
        )?;
        let mut s = Supervisor {
            spool: Spool::new(p.clone()),
            conn,
            p,
            lease,
            orb,
            services,
            worker_boot: None,
            last_docker_check: 0,
            last_renew: 0,
            container_id: String::new(),
            opts,
            cfg: cfg.clone(),
            last_tick: 0,
            grace_until: 0,
        };
        s.bring_up(&cfg)?;
        Ok(s)
    }

    fn bring_up(&mut self, cfg: &Config) -> Result<()> {
        let boot = boot_id();
        let mut pl = plan(
            &self.orb.activation_state,
            self.orb.activation_boot_id.as_deref(),
            &boot,
            self.orb.activation_epoch,
        );
        if pl == Plan::FinishDeactivation {
            log!(self, "finishing interrupted deactivation");
            self.deactivate_now()?;
            self.conn
                .execute("UPDATE orb SET desired_state = 'Active'", [])?;
            self.orb = orb::row(&self.conn)?;
            pl = Plan::NewEpoch("reactivation after interrupted deactivation".into());
        }
        log!(self, "plan: {pl:?}");
        match pl {
            Plan::Reconnect => {
                self.container_id = worker::ensure(&self.conn, &self.p, &self.orb.orb_id)?;
                self.services.adopt(&self.conn)?;
                log!(
                    self,
                    "reconnected to worker container {} (activation epoch {}; resume not re-run)",
                    &self.container_id[..12],
                    self.orb.activation_epoch
                );
            }
            Plan::NewEpoch(reason) => {
                let epoch = self.orb.activation_epoch + 1;
                self.conn.execute(
                    "UPDATE orb SET activation_epoch = ?1, activation_state = 'Activating', updated_at = ?2",
                    params![epoch, now_ms()],
                )?;
                self.conn.execute(
                    "INSERT INTO activations (epoch, reason, boot_id, state, started_at) VALUES (?1, ?2, ?3, 'Activating', ?4)",
                    params![epoch, reason, boot, now_ms()],
                )?;
                self.conn.execute(
                    "UPDATE orb SET handled_wake_seq = wake_seq WHERE id = 1",
                    [],
                )?;
                self.activate(cfg, epoch, &boot)?;
            }
            Plan::ContinueEpoch(reason) => {
                log!(self, "{reason}");
                self.conn.execute(
                    "UPDATE orb SET activation_state = 'Activating' WHERE id = 1",
                    [],
                )?;
                self.conn.execute(
                    "UPDATE activations SET state = 'Activating', error = NULL WHERE epoch = ?1",
                    [self.orb.activation_epoch],
                )?;
                self.activate(cfg, self.orb.activation_epoch, &boot)?;
            }
            Plan::FinishDeactivation => unreachable!(),
        }
        self.orb = orb::row(&self.conn)?;
        Ok(())
    }

    fn fail_activation(&mut self, epoch: i64, why: String) -> anyhow::Error {
        let _ = orb::set_activation_state(&self.conn, "ActivationFailed");
        let _ = self.conn.execute(
            "UPDATE activations SET state = 'Failed', error = ?1, finished_at = ?2 WHERE epoch = ?3",
            params![why, now_ms(), epoch],
        );
        let _ = self.services.stop_all(&self.conn, "activation failed");
        anyhow::anyhow!("activation epoch {epoch} failed closed: {why}")
    }

    /// Genuine activation: worker up, resume once for this epoch, services restored.
    fn activate(&mut self, cfg: &Config, epoch: i64, boot: &str) -> Result<()> {
        log!(self, "activating epoch {epoch}");
        self.container_id = match worker::ensure(&self.conn, &self.p, &self.orb.orb_id) {
            Ok(id) => id,
            Err(e) => return Err(self.fail_activation(epoch, format!("worker: {e:#}"))),
        };
        if hooks::succeeded(&self.conn, "resume", Some(epoch))? {
            log!(
                self,
                "resume already succeeded for epoch {epoch}; not re-run"
            );
        } else {
            let mut env = hooks::runtime_secrets();
            env.push(("ORB_ID".into(), self.orb.orb_id.clone()));
            env.push(("ORB_ACTIVATION_EPOCH".into(), epoch.to_string()));
            env.push((
                "ORB_RUNTIME_DIR".into(),
                self.p.runtime().to_string_lossy().into_owned(),
            ));
            let r = hooks::run(
                &self.conn,
                &self.p,
                &self.orb.project_dir,
                HookCall {
                    kind: "resume",
                    epoch: Some(epoch),
                    timeout_ms: (cfg.hooks.resume.timeout_secs * 1000.0) as i64,
                    extra_env: env,
                },
            )?;
            log!(self, "resume hook: {} exit={:?}", r.status, r.exit_code);
            if !r.ok() && cfg.hooks.resume.required {
                return Err(
                    self.fail_activation(epoch, format!("required resume hook {}", r.status))
                );
            }
        }
        crash::point("activate.after_resume");
        let failed = self.services.start_all(&self.conn, epoch)?;
        if !failed.is_empty() {
            return Err(
                self.fail_activation(epoch, format!("required services unhealthy: {failed:?}"))
            );
        }
        self.conn.execute(
            "UPDATE orb SET activation_state = 'Active', activation_boot_id = ?1, updated_at = ?2",
            params![boot, now_ms()],
        )?;
        self.conn.execute(
            "UPDATE activations SET state = 'Active', finished_at = ?1 WHERE epoch = ?2",
            params![now_ms(), epoch],
        )?;
        log!(
            self,
            "orb active (epoch {epoch}, container {})",
            &self.container_id[..12]
        );
        Ok(())
    }

    pub fn run(mut self) -> Result<()> {
        loop {
            self.tick()?;
            let o = orb::row(&self.conn)?;
            if o.wake_seq > o.handled_wake_seq && o.desired_state == "Active" {
                self.warm_wake(o.wake_seq)?;
            }
            if o.desired_state == "Inactive" {
                log!(self, "deactivation requested");
                self.drain()?;
                self.deactivate_now()?;
                log!(self, "orb inactive; supervisor exiting");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Warm wake after the sandbox was frozen (`docker unpause`): processes
    /// survived, but this is still a genuine wake, so it gets a new activation
    /// epoch: resume runs, and services are ensured (adopted if alive).
    fn warm_wake(&mut self, seq: i64) -> Result<()> {
        let epoch = self.orb.activation_epoch + 1;
        log!(
            self,
            "warm wake request {seq}: starting activation epoch {epoch}"
        );
        let boot = boot_id();
        self.conn.execute(
            "UPDATE orb SET activation_epoch = ?1, activation_state = 'Activating', handled_wake_seq = ?2, updated_at = ?3",
            params![epoch, seq, now_ms()],
        )?;
        self.conn.execute(
            "INSERT INTO activations (epoch, reason, boot_id, state, started_at) VALUES (?1, 'warm wake after suspend', ?2, 'Activating', ?3)",
            params![epoch, boot, now_ms()],
        )?;
        let cfg = self.cfg.clone();
        self.activate(&cfg, epoch, &boot)?;
        self.orb = orb::row(&self.conn)?;
        Ok(())
    }

    pub fn tick(&mut self) -> Result<()> {
        let now = now_ms();
        if self.last_tick > 0 && now - self.last_tick > 5_000 {
            // We were frozen (suspend) or starved: give the worker and
            // services a moment to catch up before judging staleness.
            log!(
                self,
                "clock jumped {}ms since last tick (suspended?); grace period",
                now - self.last_tick
            );
            self.grace_until = now + 5_000;
            self.last_docker_check = 0;
        }
        self.last_tick = now;
        if now - self.last_renew > 1000 {
            orb::renew_lease(&self.conn, &self.lease)?;
            self.last_renew = now;
        }
        self.check_worker()?;
        self.process_outbox()?;
        if now > self.grace_until {
            self.reconcile_in_flight()?;
        }
        self.promote_pending()?;
        self.services.tick(&self.conn, self.orb.activation_epoch)?;
        crate::procs::reap_any();
        self.maybe_dispatch()?;
        Ok(())
    }

    fn check_worker(&mut self) -> Result<()> {
        let now = now_ms();
        let hb = spool::read_heartbeat(&self.p);
        let fresh = hb.as_ref().is_some_and(|h| now - h.at < 3_000);
        if fresh && now - self.last_docker_check < 2_000 {
            self.worker_boot = hb.map(|h| h.boot_id);
            return Ok(());
        }
        self.last_docker_check = now;
        let running = worker::is_running(&self.p, &self.container_id)?;
        let stale_for = hb.as_ref().map(|h| now - h.at).unwrap_or(i64::MAX);
        if running && fresh {
            self.worker_boot = hb.map(|h| h.boot_id);
            return Ok(());
        }
        if running && stale_for > 10_000 && now > self.grace_until {
            log!(
                self,
                "worker heartbeat stale for {stale_for}ms; killing hung worker"
            );
            worker::kill(&self.p, &self.container_id);
        } else if running {
            return Ok(()); // briefly stale; give it time
        }
        if self.worker_boot.is_some() {
            log!(self, "worker {} is down; restarting it", self.container_id);
        }
        self.worker_boot = None;
        self.container_id = worker::ensure(&self.conn, &self.p, &self.orb.orb_id)?;
        self.worker_boot = spool::read_heartbeat(&self.p).map(|h| h.boot_id);
        Ok(())
    }

    fn process_outbox(&mut self) -> Result<()> {
        for (task_id, token, path) in self.spool.outbox_entries() {
            let t = tasks::get(&self.conn, task_id)?;
            match t {
                Some(t)
                    if t.fence_token == Some(token)
                        && tasks::IN_FLIGHT.contains(&t.state.as_str()) =>
                {
                    self.process_receipt(task_id, token, &path)?;
                }
                Some(t) if t.fence_token == Some(token) => {
                    // Already committed (crash after commit, before archive).
                    self.spool.archive(task_id, token, &self.p.done())?;
                }
                other => {
                    let cur = other.as_ref().and_then(|t| t.fence_token);
                    log!(
                        self,
                        "stale receipt task={task_id} token={token} (current {cur:?}) quarantined, no effect"
                    );
                    self.spool.quarantine(&path)?;
                }
            }
        }
        Ok(())
    }

    fn process_receipt(&mut self, task: i64, token: i64, path: &std::path::Path) -> Result<()> {
        let e = self.lease.epoch;
        match self.spool.read_receipt(path, task, token) {
            Err(ReceiptError::Corrupt(why)) | Err(ReceiptError::Mismatch(why)) => {
                log!(self, "task {task}: corrupt receipt ({why}); pausing");
                self.spool.quarantine(path)?;
                tasks::pause(
                    &mut self.conn,
                    e,
                    task,
                    token,
                    &format!("corrupt receipt: {why}"),
                )?;
                self.spool.revoke_fence(task)?;
            }
            Ok(body) => {
                let result = serde_json::json!({
                    "status": body.status, "exit_code": body.exit_code, "detail": body.detail,
                    "boot_id": body.boot_id, "started_at": body.started_at, "finished_at": body.finished_at,
                }).to_string();
                let arts = serde_json::to_string(&body.artifacts)?;
                let committed = match body.status.as_str() {
                    "succeeded" => {
                        if let Err(err) = self.spool.verify_staged(task, token, &body.artifacts) {
                            log!(
                                self,
                                "task {task}: artifact verification failed ({err:#}); pausing"
                            );
                            self.spool.quarantine(path)?;
                            tasks::pause(
                                &mut self.conn,
                                e,
                                task,
                                token,
                                &format!("artifact verification failed: {err:#}"),
                            )?;
                            self.spool.revoke_fence(task)?;
                            return Ok(());
                        }
                        tasks::finish(&mut self.conn, e, task, token, "Completed", &result, &arts)?
                    }
                    "failed" => {
                        tasks::finish(&mut self.conn, e, task, token, "Failed", &result, "[]")?
                    }
                    "deadline_exceeded" => {
                        tasks::finish(&mut self.conn, e, task, token, "TimedOut", &result, "[]")?
                    }
                    _ => {
                        tasks::pause(
                            &mut self.conn,
                            e,
                            task,
                            token,
                            &format!("worker rejected job: {}", body.detail.unwrap_or_default()),
                        )?;
                        false
                    }
                };
                self.spool.revoke_fence(task)?;
                if committed && body.status == "succeeded" {
                    spool::promote(&self.p, task, token, &body.artifacts)?;
                    tasks::mark_promoted(&mut self.conn, task, token)?;
                }
                self.spool.archive(task, token, &self.p.done())?;
                log!(
                    self,
                    "task {task} token {token}: receipt {} committed={committed}",
                    body.status
                );
            }
        }
        Ok(())
    }

    fn reconcile_in_flight(&mut self) -> Result<()> {
        let e = self.lease.epoch;
        for t in tasks::in_flight(&self.conn)? {
            let token = t.fence_token.expect("in-flight task has a token");
            let view = self.spool.observe(t.id, token);
            let d = tasks::decide(
                &t.state,
                &view,
                self.worker_boot.as_deref(),
                t.deadline_at,
                now_ms(),
            );
            match d {
                Decision::Wait => {}
                Decision::Attach => {
                    if t.state != "Running" {
                        let boot = self.worker_boot.clone().unwrap();
                        tasks::mark_running(&mut self.conn, e, t.id, token, &boot)?;
                        log!(
                            self,
                            "task {} token {token}: attached to running job on worker boot {boot}",
                            t.id
                        );
                    }
                }
                Decision::ProcessReceipt => {
                    let path = self.spool.receipt_path(t.id, token);
                    self.process_receipt(t.id, token, &path)?;
                }
                Decision::RevokeInbox => {
                    if self.spool.revoke_inbox(t.id, token)? {
                        self.spool.revoke_fence(t.id)?;
                        if t.deadline_at.is_some_and(|d| now_ms() > d) {
                            let r = r#"{"status":"deadline_exceeded","detail":"deadline passed before any worker started it"}"#;
                            tasks::finish(&mut self.conn, e, t.id, token, "TimedOut", r, "[]")?;
                            log!(
                                self,
                                "task {} token {token}: revoked before start; deadline passed -> TimedOut",
                                t.id
                            );
                        } else {
                            tasks::requeue_unstarted(
                                &mut self.conn,
                                e,
                                t.id,
                                token,
                                "inbox revoked before any worker took it",
                            )?;
                            log!(
                                self,
                                "task {} token {token}: revoked unstarted job; requeued (token retired)",
                                t.id
                            );
                        }
                    }
                }
                Decision::RequeueNeverDispatched => {
                    self.spool.revoke_fence(t.id)?;
                    tasks::requeue_unstarted(
                        &mut self.conn,
                        e,
                        t.id,
                        token,
                        "claim never reached the spool",
                    )?;
                    log!(
                        self,
                        "task {} token {token}: never dispatched; requeued (token retired)",
                        t.id
                    );
                }
                Decision::Pause(reason) => {
                    self.spool.revoke_fence(t.id)?;
                    tasks::pause(&mut self.conn, e, t.id, token, &reason)?;
                    log!(
                        self,
                        "task {} token {token}: PAUSED (ambiguous, not replayed): {reason}",
                        t.id
                    );
                }
            }
        }
        Ok(())
    }

    fn promote_pending(&mut self) -> Result<()> {
        for t in tasks::unpromoted(&self.conn)? {
            let arts: Vec<spool::ArtifactRef> =
                serde_json::from_str(t.artifacts.as_deref().unwrap_or("[]"))?;
            let token = t.fence_token.unwrap();
            spool::promote(&self.p, t.id, token, &arts)?;
            tasks::mark_promoted(&mut self.conn, t.id, token)?;
            log!(self, "task {}: artifacts promoted after recovery", t.id);
        }
        Ok(())
    }

    fn maybe_dispatch(&mut self) -> Result<()> {
        if self.worker_boot.is_none() || !tasks::in_flight(&self.conn)?.is_empty() {
            return Ok(());
        }
        if !self.services.required_unhealthy(&self.conn)?.is_empty() {
            return Ok(()); // fail closed while a required service is down
        }
        let e = self.lease.epoch;
        let Some(c) = tasks::claim_next(&mut self.conn, e)? else {
            return Ok(());
        };
        self.spool.write_fence(c.task_id, c.token)?;
        crash::point("dispatch.after_fence");
        self.spool.write_job(&Job {
            task_id: c.task_id,
            fence_token: c.token,
            deadline_at: c.deadline_at,
            supervisor_epoch: e,
            dispatched_at: now_ms(),
            payload: serde_json::from_str(&c.payload)?,
        })?;
        crash::point("dispatch.after_inbox");
        tasks::mark_dispatched(&mut self.conn, e, c.task_id, c.token)?;
        log!(
            self,
            "task {} dispatched with fence token {} (deadline {})",
            c.task_id,
            c.token,
            c.deadline_at
        );
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        let until = now_ms() + self.opts.drain_ms;
        while now_ms() < until && !tasks::in_flight(&self.conn)?.is_empty() {
            self.check_worker()?;
            self.process_outbox()?;
            self.reconcile_in_flight()?;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Stop everything the control plane owns. In-flight work that provably
    /// never started is requeued; anything else becomes Paused.
    pub fn deactivate_now(&mut self) -> Result<()> {
        orb::set_activation_state(&self.conn, "Deactivating")?;
        self.process_outbox()?;
        let e = self.lease.epoch;
        for t in tasks::in_flight(&self.conn)? {
            let token = t.fence_token.unwrap();
            if self.spool.revoke_inbox(t.id, token)?
                || self.spool.observe(t.id, token) == tasks::SpoolView::Nothing
            {
                self.spool.revoke_fence(t.id)?;
                tasks::requeue_unstarted(
                    &mut self.conn,
                    e,
                    t.id,
                    token,
                    "orb deactivated before start",
                )?;
            } else {
                self.spool.revoke_fence(t.id)?;
                tasks::pause(
                    &mut self.conn,
                    e,
                    t.id,
                    token,
                    "orb deactivated while task in flight",
                )?;
            }
        }
        self.services.stop_all(&self.conn, "orb deactivation")?;
        worker::stop(&self.conn, &self.p)?;
        let epoch = orb::row(&self.conn)?.activation_epoch;
        self.conn.execute(
            "UPDATE activations SET state = 'Deactivated', finished_at = ?1 WHERE epoch = ?2",
            params![now_ms(), epoch],
        )?;
        orb::set_activation_state(&self.conn, "Inactive")?;
        Ok(())
    }
}

/// Deactivate without a running supervisor (or ask the running one to).
pub fn deactivate(p: &OrbPaths, wait_ms: i64) -> Result<String> {
    let conn = orb::open(p)?;
    conn.execute(
        "UPDATE orb SET desired_state = 'Inactive', updated_at = ?1",
        [now_ms()],
    )?;
    if orb::supervisor_running(p) {
        let until = now_ms() + wait_ms;
        while now_ms() < until {
            if !orb::supervisor_running(p) && orb::row(&conn)?.activation_state == "Inactive" {
                return Ok("supervisor drained and deactivated the orb".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("supervisor did not deactivate within {wait_ms}ms");
    }
    let lease = orb::acquire_lease(&conn, p)?;
    let o = orb::row(&conn)?;
    let cfg = Config::load(&o.project_dir)?;
    let services = Manager::new(
        p.clone(),
        o.project_dir.clone(),
        o.orb_id.clone(),
        cfg.services,
    );
    let container_id = worker::row(&conn)?.container_id.unwrap_or_default();
    let mut s = Supervisor {
        spool: Spool::new(p.clone()),
        conn,
        p: p.clone(),
        lease,
        orb: o,
        services,
        worker_boot: None,
        last_docker_check: 0,
        last_renew: 0,
        container_id,
        opts: UpOpts { drain_ms: 0 },
        cfg: Config::default(),
        last_tick: 0,
        grace_until: 0,
    };
    s.deactivate_now()?;
    Ok("no supervisor running; deactivated directly".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_plan_distinguishes_wake_from_reconnect() {
        assert_eq!(plan("Active", Some("b1"), "b1", 3), Plan::Reconnect);
        assert!(
            matches!(plan("Active", Some("b1"), "b2", 3), Plan::NewEpoch(r) if r.starts_with("wake"))
        );
        assert!(
            matches!(plan("Inactive", None, "b1", 0), Plan::NewEpoch(r) if r == "initial activation")
        );
        assert!(matches!(
            plan("Inactive", Some("b1"), "b1", 2),
            Plan::NewEpoch(_)
        ));
        assert!(matches!(
            plan("Activating", Some("b1"), "b1", 2),
            Plan::ContinueEpoch(_)
        ));
        assert!(matches!(
            plan("ActivationFailed", None, "b1", 1),
            Plan::ContinueEpoch(_)
        ));
        assert!(matches!(
            plan("Activating", Some("b0"), "b1", 2),
            Plan::NewEpoch(_)
        ));
        assert_eq!(
            plan("Deactivating", Some("b1"), "b1", 2),
            Plan::FinishDeactivation
        );
    }
}

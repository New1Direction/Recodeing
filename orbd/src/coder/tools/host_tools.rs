//! Calls the host answers itself.

use super::ToolCtx;
use crate::host::Host;
use anyhow::{Context, Result, bail};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

impl ToolCtx<'_> {
    /// Read-only host tools: runner discovery and thread/knowledge retrieval.
    /// They read host.db; they never touch the sandbox or credentials.
    pub(super) fn host_tool(&self, name: &str, args: &Value) -> Result<Value> {
        use crate::threads;
        let c = self.conn;
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let lim = |d: usize| {
            args.get("limit")
                .and_then(|v| v.as_u64())
                .map(|n| (n as usize).min(50))
                .unwrap_or(d)
        };
        match name {
            "load_skill" => {
                let h = Host::open(&self.ctx.home)?;
                let admitted: Option<String> = c.query_row("SELECT data FROM agent_events WHERE run_id=?1 AND type='skills_admitted' ORDER BY seq LIMIT 1", [&self.run.id], |r| r.get(0)).optional()?;
                let admitted: Value = serde_json::from_str(
                    &admitted
                        .context("run has no skill admission; start a new run to admit skills")?,
                )?;
                crate::skills::load_admitted(
                    &h,
                    &self.run.orb,
                    &admitted,
                    s("name"),
                    args["resource"].as_str().unwrap_or("SKILL.md"),
                )
            }
            "list_runners" => {
                let runners = crate::runners::runners_json(c)?;
                Ok(json!(runners.iter().filter(|r| r["state"] == "Active").map(|r| json!({
                    "runner": r["name"], "id": r["id"], "online": r["online"], "os": r["os"], "os_version": r["os_version"],
                    "arch": r["arch"], "operations": r["operations"], "toolchains": r["toolchains"], "busy": r["busy"], "max_concurrent": r["max_concurrent"],
                })).collect::<Vec<_>>()))
            }
            "search_threads" => Ok(
                json!({ "query": s("query"), "results": threads::search(c, s("query"), lim(15))? }),
            ),
            "read_thread" => {
                // full=false returns the engine-neutral context; full=true the timeline.
                if args.get("full").and_then(|v| v.as_bool()).unwrap_or(false) {
                    threads::show(c, s("thread_id"))
                } else {
                    threads::context(c, s("thread_id"))
                }
            }
            "find_related_changes" => threads::find_related_changes(c, s("target"), lim(20)),
            "service_status" => {
                let h = Host::open(&self.ctx.home)?;
                Ok(json!(crate::orbservices::all(&h, &self.run.orb)?))
            }
            "propose_improvement" => {
                // Recorded for human review only; shared knowledge is never
                // changed by an agent's conclusion.
                let h = Host::open(&self.ctx.home)?;
                let base = crate::learning::committed_file(&h, &self.run.orb, s("path"))?;
                let pid = crate::learning::propose(
                    c,
                    None,
                    Some(&self.run.id),
                    s("kind"),
                    s("path"),
                    base,
                    s("mode"),
                    s("text"),
                    s("rationale"),
                    &format!("agent:{}", self.run.id),
                )?;
                Ok(json!({ "proposal": pid, "state": "Proposed",
                    "note": "Not applied. Regression tests and scripts must pass verification (fail on the broken change, pass on the fix); every proposal needs human review before it reaches shared instructions." }))
            }
            "register_service" => {
                let h = Host::open(&self.ctx.home)?;
                let env: std::collections::BTreeMap<String, String> = args
                    .get("env")
                    .and_then(|v| v.as_object())
                    .map(|o| {
                        o.iter()
                            .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                            .collect()
                    })
                    .unwrap_or_default();
                let spec = crate::orbservices::Spec {
                    command: s("command").to_string(),
                    cwd: args
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .unwrap_or(".")
                        .to_string(),
                    port: args
                        .get("port")
                        .and_then(|v| v.as_u64())
                        .context("port required")? as u16,
                    health: args
                        .get("health")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    env,
                    restart: args
                        .get("restart")
                        .and_then(|v| v.as_str())
                        .unwrap_or("on-failure")
                        .to_string(),
                };
                crate::orbservices::register(
                    &h,
                    &self.run.orb,
                    s("name"),
                    &spec,
                    &format!("agent:{}", self.run.id),
                    Some(&self.run.id),
                )?;
                crate::orbservices::start(&h, &self.run.orb, s("name"))?;
                let healthy = crate::orbservices::wait_healthy(&h, &self.run.orb, s("name"), 60)?;
                let base = std::env::var("ORBD_PORTAL_BASE")
                    .unwrap_or_else(|_| "http://localhost:7600".into());
                let (host_url, path_url) =
                    crate::portal::portal_urls(&h.must(&self.run.orb)?, s("name"), &base)
                        .unwrap_or_default();
                self.tx(|c| self.emit(c, "service_registered", json!({ "orb": self.run.orb, "name": s("name"), "port": spec.port, "healthy": healthy, "portal": path_url })))?;
                Ok(
                    json!({ "name": s("name"), "port": spec.port, "healthy": healthy,
                    "note": if healthy { "service is healthy and reachable through the portal" } else { "service did not become healthy within 60s; check logs and the command/port" },
                    "portal_url_host_style": host_url, "portal_url_path_style": path_url,
                    "logs_tail": crate::orbservices::logs(&h, &self.run.orb, s("name"), 1500).unwrap_or_default() }),
                )
            }
            "get_decision_history" => {
                let t = args.get("thread_id").and_then(|v| v.as_str());
                Ok(json!({ "decisions": threads::get_decision_history(c, s("query"), t)? }))
            }
            other => bail!("unknown host tool {other}"),
        }
    }
}

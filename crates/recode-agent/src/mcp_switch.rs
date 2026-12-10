//! `/mcp`: list this conversation's MCP servers, and turn one off or on for it.
//!
//! An off server's tools are left out of the next model request and a call to one is refused by
//! name; a server that is not ready no longer stops turns once it is off. Nothing is stopped, so
//! the hub and any other conversation keep the server. Turning a server on only offers again
//! what settings, trust and approval already allow. The choice is saved with the take under
//! `agent.mcp_off.<take id>`, so a resumed take keeps it, and a handoff carries it to the new
//! take.

use crate::session::blocking;
use crate::{Agent, AgentError, clean_text};
use recode_mcp::Hub;
use std::collections::BTreeSet;

const KEY_PREFIX: &str = "agent.mcp_off.";
const USAGE: &str = "use /mcp to list servers, /mcp off <server> or /mcp on <server>";

/// The store key that holds the names of the servers a take has turned off.
pub(crate) fn off_key(take: &str) -> String {
    format!("{KEY_PREFIX}{take}")
}

enum McpCommand<'a> {
    List,
    Switch { name: &'a str, on: bool },
}

fn parse(args: &str) -> Result<McpCommand<'_>, AgentError> {
    match args.split_whitespace().collect::<Vec<_>>().as_slice() {
        [] => Ok(McpCommand::List),
        ["on", name] => Ok(McpCommand::Switch { name, on: true }),
        ["off", name] => Ok(McpCommand::Switch { name, on: false }),
        _ => Err(AgentError::Mcp(USAGE.into())),
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

impl Agent {
    /// Runs `/mcp` with what followed it and returns the text to show the person. A front end
    /// calls this between turns.
    pub async fn mcp_command(&mut self, args: &str) -> Result<String, AgentError> {
        let command = parse(args)?;
        let Some(hub) = self.offered_hub() else {
            return match command {
                McpCommand::List => Ok("No MCP servers are set up for this conversation.".into()),
                McpCommand::Switch { .. } => Err(AgentError::Mcp(
                    "this conversation has no MCP servers to turn off or on".into(),
                )),
            };
        };
        match command {
            McpCommand::List => self.mcp_listing(&hub),
            McpCommand::Switch { name, on } => self.switch_mcp_server(&hub, name, on).await,
        }
    }

    /// The MCP server that offers `tool`, when this conversation has turned that server off.
    pub(crate) fn mcp_server_turned_off(&self, tool: &str) -> Option<String> {
        let (server, _) = self.offered_hub()?.resolve(tool)?;
        self.mcp_off.contains(&server).then_some(server)
    }

    /// Reads the servers a resumed take turned off. A saved list that cannot be read stops the
    /// resume rather than turning those servers back on.
    pub(crate) async fn load_mcp_off(&mut self) -> Result<(), AgentError> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        let key = off_key(session.take.as_str());
        let saved = blocking(session.store.clone(), move |db| {
            db.kv_get_json::<BTreeSet<String>>(&key).map_err(|error| {
                AgentError::Session(format!(
                    "cannot read which MCP servers this conversation turned off: {error}"
                ))
            })
        })
        .await?;
        self.mcp_off = saved.unwrap_or_default();
        Ok(())
    }

    fn mcp_listing(&self, hub: &Hub) -> Result<String, AgentError> {
        let mut out = String::from(
            "MCP servers in this conversation (/mcp off <server> or /mcp on <server>):",
        );
        let servers = hub.status();
        for server in &servers {
            let switch = if self.mcp_off.contains(&server.name) {
                "off"
            } else {
                "on"
            };
            let count = server.tools.len();
            out.push_str(&format!(
                "\n  {}  {switch}  {}, {count} tool{}",
                server.name,
                server.state.as_str(),
                plural(count)
            ));
        }
        for name in self
            .mcp_off
            .iter()
            .filter(|name| !servers.iter().any(|s| &s.name == *name))
        {
            out.push_str(&format!("\n  {name}  off  not set up"));
        }
        clean_text(&out)
    }

    async fn switch_mcp_server(
        &mut self,
        hub: &Hub,
        name: &str,
        on: bool,
    ) -> Result<String, AgentError> {
        let set_up = hub.server_status(name);
        if set_up.is_none() && !(on && self.mcp_off.contains(name)) {
            return Err(AgentError::Mcp(clean_text(&format!(
                "no MCP server is named `{name}`; /mcp lists them. Nothing changed"
            ))?));
        }
        if self.mcp_off.contains(name) != on {
            let state = if on { "on" } else { "off" };
            return clean_text(&format!(
                "The MCP server `{name}` is already {state} for this conversation."
            ));
        }
        let mut next = self.mcp_off.clone();
        if on {
            next.remove(name);
        } else {
            next.insert(name.to_owned());
        }
        self.save_mcp_off(&next).await?;
        self.mcp_off = next;
        let tools = set_up.map_or(0, |status| status.tools.len());
        clean_text(&if on {
            format!(
                "Turned on the MCP server `{name}` for this conversation. Its tools are offered again from the next request once it is ready."
            )
        } else {
            format!(
                "Turned off the MCP server `{name}` for this conversation: its {tools} tool{} are not offered from the next request. /mcp on {name} turns it back on.",
                plural(tools)
            )
        })
    }

    async fn save_mcp_off(&self, off: &BTreeSet<String>) -> Result<(), AgentError> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        let key = off_key(session.take.as_str());
        let off = off.clone();
        blocking(session.store.clone(), move |db| {
            let saved = if off.is_empty() {
                db.kv_delete(&key).map(|_| ())
            } else {
                db.kv_set_json(&key, &off)
            };
            saved.map_err(|error| {
                AgentError::Mcp(format!(
                    "cannot save the change, so nothing changed: {error}"
                ))
            })
        })
        .await
    }
}

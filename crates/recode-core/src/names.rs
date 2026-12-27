//! Every name the product shows or writes to disk. Rename here and nowhere else.

/// The project.
pub const PRODUCT: &str = "Recodeing";
/// The command.
pub const BIN: &str = "recode";
/// The self-hosted server binary name (Control Room).
pub const DAEMON: &str = "recoded";
/// Version of this build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Prefix of every environment variable the product reads.
pub const ENV_PREFIX: &str = "RECODE_";

/// Set for the program that does a Walk Away run, to the id of the run. Nobody is there to ask.
pub const WALKAWAY_RUN_ENV: &str = "RECODE_WALKAWAY_RUN_ID";
/// Directory name under the user's config, data and cache roots.
pub const USER_DIR: &str = "recode";
/// Directory name inside a project.
pub const PROJECT_DIR: &str = ".recode";
/// Settings file name (JSON with comments allowed).
pub const SETTINGS_FILE: &str = "settings.json";
/// The saved conversations, in the data folder.
pub const DATABASE_FILE: &str = "recode.db";
/// The lockbox of named secrets, in the data directory.
pub const SECRETS_FILE: &str = "secrets.json";
/// The ChatGPT plan sign-in, in the data directory.
pub const CHATGPT_AUTH_FILE: &str = "chatgpt-auth.json";
/// The folder of MCP sign-in tokens, in the data directory.
pub const MCP_LOGINS_DIR: &str = "mcp-logins";
/// Guidance file the agent reads in every directory from the working directory up to `$HOME`.
pub const CHART_FILE: &str = "AGENTS.md";
/// Guidance files read when `AGENTS.md` is absent, in this order.
pub const CHART_FALLBACKS: [&str; 2] = ["AGENT.md", "CLAUDE.md"];
/// File name of a riff's entry point. The cross-tool standard name.
pub const RIFF_FILE: &str = "SKILL.md";
/// `source_agent` written to the tape by the main agent. `agent:<runtime>/main@<version>`.
pub const TAPE_AGENT_MAIN: &str = concat!("agent:recode/main@", env!("CARGO_PKG_VERSION"));
/// Prefix of take identifiers.
pub const TAKE_PREFIX: &str = "tk_";
/// Prefix of message identifiers.
pub const MESSAGE_PREFIX: &str = "msg_";
/// Prefix of run identifiers.
pub const RUN_PREFIX: &str = "run_";
/// Version tag of the line-out protocol.
pub const LINE_PROTOCOL: &str = "recode-line@v1";
/// Version tag of the pedal (plugin) protocol.
pub const PEDAL_PROTOCOL: &str = "recode-pedal@v1";
/// Version tag of the rack (executable tool) protocol.
pub const RACK_PROTOCOL: &str = "recode-rack@v1";
/// First argument that turns the binary into the booth launcher. See `recode_native.h`.
pub const JAIL_ARG: &str = "__jail";

/// `RECODE_<NAME>`.
pub fn env_name(name: &str) -> String {
    format!("{ENV_PREFIX}{name}")
}

/// `source_agent` for an overdub: `agent:recode/sub-<first 8 of id>@<version>`.
pub fn tape_agent_sub(overdub_id: &str) -> String {
    let short: String = overdub_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    format!("agent:recode/sub-{short}@{VERSION}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_names_carry_the_prefix() {
        assert_eq!(env_name("HOME"), "RECODE_HOME");
    }

    #[test]
    fn sub_agent_label_uses_eight_characters() {
        let label = tape_agent_sub("run_01jabcdefghjk");
        assert!(label.starts_with("agent:recode/sub-run01jab@"), "{label}");
    }
}

//! The files where Recodeing itself keeps keys and sign-ins.
//!
//! `product_settings` guards them from writes, together with everything else in the data directory.
//! A command in the booth cannot read them where the booth can hide a path, and with
//! `gate.deny_secret_reads` a command line that names one is refused. The rest there, such as the
//! tapes and the database, a command may read.
//!
//! | File | What it holds | Written by |
//! | --- | --- | --- |
//! | `secrets.json` | Saved API keys | `recode-ext/src/secrets.rs` |
//! | `chatgpt-auth.json` | The sign-in with a ChatGPT plan | `recode-llm/src/chatgpt/store.rs` |
//! | `mcp-logins/` | Sign-ins with MCP servers | `recode-mcp/src/oauth.rs` |
//! | `mcp-secrets.json` | Tokens given to MCP servers | `recode-ext/src/mcp_catalog.rs` |
//! | `orb-fleet-secrets.json` | Tokens of remote boxes | `recode-server/src/orb_fleet_api.rs` |
//! | `cloud.token` | The token that opens a cloud dashboard | `recode-server/src/cloud_auth.rs` |
//! | `cloud.env`, in the settings directory | Provider, deploy and alert tokens | `recode-bots/src/notify.rs` |
//!
//! Limits: a file is known by its name, so a new place for keys has to be added here, and a token
//! file put elsewhere with `--token-file` is not known. The copies that an unfinished save leaves
//! are known by the names the savers use today.

use super::{BuiltIn, GuardedSet};
use globset::Candidate;
use std::path::PathBuf;

pub(super) const SAVED_KEYS: BuiltIn = BuiltIn {
    id: "product_settings",
    what: "the keys and sign-ins that Recodeing keeps",
    patterns: &[
        "{data}/secrets.json",
        "{data}/secrets.json.tmp",
        "{data}/chatgpt-auth.json",
        "{data}/.chatgpt-auth.json.*.tmp",
        "{data}/mcp-logins",
        "{data}/mcp-logins/**",
        "{data}/mcp-secrets.json",
        "{data}/orb-fleet-secrets.json",
        "{data}/orb-fleet-secrets.tmp.*",
        "{data}/cloud.token",
        "{config}/cloud.env",
        "{config}/cloud.env.tmp.*",
        // What `StateFile` and the MCP sign-ins write before they replace a file.
        "{data}/.recode-*",
    ],
    except: &[],
};

impl GuardedSet {
    /// The files and directories of [`SAVED_KEYS`] that exist now and are guarded.
    pub(super) fn saved_key_files(&self) -> Vec<PathBuf> {
        if self.disabled.contains(&self.saved_keys.id) {
            return Vec::new();
        }
        self.key_dirs
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flat_map(|entries| entries.flatten())
            .map(|entry| entry.path())
            .filter(|path| {
                let folded = self.folded(path);
                let written = folded.as_deref().unwrap_or(path);
                self.saved_keys.fits(&Candidate::new(written))
            })
            .filter(|path| !self.unguarded_set.is_match(path))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{GuardDirs, GuardedSet};
    use crate::paths::NormalPath;
    use recode_core::config::GateSettings;
    use recode_core::names::{CHATGPT_AUTH_FILE, MCP_LOGINS_DIR, SECRETS_FILE};
    use std::path::Path;

    /// The category that keeps `name` in the data directory from being read, with `unguarded` lifted.
    fn kept_by(name: &str, unguarded: &[&str]) -> Option<String> {
        let data = Path::new("/home/ada/.local/share/recode");
        let dirs = GuardDirs {
            data: vec![data.to_path_buf()],
            ..GuardDirs::default()
        };
        let settings = GateSettings {
            unguarded_files: unguarded.iter().map(|name| name.to_string()).collect(),
            ..GateSettings::default()
        };
        let path = NormalPath {
            lexical: data.join(name),
            resolved: data.join(name),
        };
        let guarded = GuardedSet::new(&settings, &dirs, false).unwrap();
        guarded.check_secret_read(&path).map(|hit| hit.category)
    }

    #[test]
    fn the_keys_recodeing_keeps_may_not_be_read_and_its_records_may() {
        let tokens = format!("{MCP_LOGINS_DIR}/server.json");
        for name in [SECRETS_FILE, CHATGPT_AUTH_FILE, &tokens, ".recode-Ab3xYz"] {
            assert_eq!(
                kept_by(name, &[]).as_deref(),
                Some("product_settings"),
                "{name}"
            );
        }
        for name in ["takes/tk_1/tape.jsonl", "recode.db", "bots/b1/.recode-x"] {
            assert_eq!(kept_by(name, &[]), None, "{name}");
        }
    }

    #[test]
    fn what_the_person_unguards_may_be_read() {
        for lifted in ["product_settings", "{data}/secrets.json"] {
            assert_eq!(kept_by(SECRETS_FILE, &[lifted]), None, "{lifted}");
        }
        assert!(kept_by(CHATGPT_AUTH_FILE, &["{data}/secrets.json"]).is_some());
    }
}

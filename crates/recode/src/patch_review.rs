//! User-driven, read-only preview of a bounded patch from standard input.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::ToolCall;
use recode_core::config::GateSettings;
use recode_core::paths::Dirs;
use recode_gate::{GuardDirs, GuardedSet};
use serde_json::{Value, json};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
pub(super) const FORMAT: &str = "recode-patch-preview-cli@v1";

fn guard_forms(path: &Path, root: &Path) -> Vec<PathBuf> {
    let normal = recode_gate::paths::normalize(path, root);
    if normal.lexical == normal.resolved {
        vec![normal.lexical]
    } else {
        vec![normal.lexical, normal.resolved]
    }
}

#[derive(Subcommand)]
pub enum Action {
    /// Read {"edits":[...]} from stdin and print one bounded preview page.
    Preview {
        /// Emit a versioned JSON result instead of text.
        #[arg(long)]
        json: bool,
        /// Require the same reviewed patch and rendered diff.
        #[arg(long)]
        review_id: Option<String>,
        /// Continue from a previous next_diff_offset, in redacted UTF-8 bytes.
        #[arg(long)]
        diff_offset: Option<u64>,
        /// Maximum page bytes, between 4 and 24576.
        #[arg(long)]
        diff_limit: Option<u64>,
    },
}

pub fn run(action: Action) -> Result<()> {
    let Action::Preview {
        json,
        review_id,
        diff_offset,
        diff_limit,
    } = action;
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .context("could not read preview input")?;
    if bytes.len() > MAX_INPUT_BYTES {
        bail!("preview input exceeds the 4 MiB limit");
    }
    let text = std::str::from_utf8(&bytes).context("preview input must be UTF-8")?;
    let mut input = recode_line::parse_unique_json(text)
        .map_err(|_| anyhow::anyhow!("preview input must be valid JSON without duplicate keys"))?;
    let object = input
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("preview input must be an object"))?;
    if object.len() != 1 || !object.contains_key("edits") {
        bail!("preview input must contain only an edits array");
    }
    object.insert("dry_run".into(), json!(true));
    if let Some(id) = review_id {
        object.insert("review_id".into(), Value::String(id));
    }
    if let Some(offset) = diff_offset {
        object.insert("diff_offset".into(), json!(offset));
    }
    if let Some(limit) = diff_limit {
        object.insert("diff_limit".into(), json!(limit));
    }

    let root = std::env::current_dir()
        .context("cannot find the project directory")?
        .canonicalize()
        .context("cannot resolve the project directory")?;
    let call = ToolCall {
        id: "direct_preview".into(),
        name: "patch".into(),
        input,
    };
    let prepared = recode_tools::prepare(&call, &root)
        .map_err(|message| anyhow::anyhow!("cannot prepare the preview: {message}"))?;
    for name in ["HOME", "RECODE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
        if std::env::var_os(name).is_some_and(|value| value.to_str().is_none()) {
            bail!("{name} must be UTF-8 for protected-path checks");
        }
    }
    if std::env::var("HOME")
        .ok()
        .is_none_or(|value| value.trim().is_empty())
    {
        bail!("HOME is required for protected-path checks");
    }
    let dirs =
        Dirs::from_env().context("cannot locate user directories for protected-path checks")?;
    let guarded_dirs = GuardDirs {
        home: guard_forms(&dirs.home, &root),
        roots: vec![root.clone()],
        config: guard_forms(&dirs.config, &root),
        data: guard_forms(&dirs.data, &root),
    };
    // Conservative even on case-sensitive filesystems: credential-like names with different
    // letter case should not become readable merely because the filesystem distinguishes them.
    let guarded = GuardedSet::new(&GateSettings::default(), &guarded_dirs, true)
        .context("cannot prepare protected-path checks")?;
    for path in prepared.facts().reads {
        let normal = recode_gate::paths::normalize(&path, &root);
        if guarded.check(&normal).is_some() {
            bail!("preview contains a protected path; no file contents were read");
        }
    }
    let result = prepared.run(&root);
    let ok = !result.is_error;
    let message = result.text();
    if json {
        let report = json!({"format":FORMAT, "ok":ok, "preview":result.data, "message":message});
        println!(
            "{}",
            super::json_terminal_safe(&serde_json::to_string(&report)?)
        );
    } else {
        println!("{}", super::terminal_safe(&message));
    }
    if !ok {
        bail!("preview could not be produced");
    }
    Ok(())
}

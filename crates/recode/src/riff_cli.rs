//! Riffs on the command line: switching the built-in ones on and off, and `recode riffs`, which
//! shows what there is, why a request matches, and what riffs did in a take. None of it asks a
//! model or sends anything.

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use recode_agent::{Agent, RiffOptions, RunnableRiff};
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_core::riff_config::DEFAULT_IMAGE_KEY_ENVS;
use recode_ext::riff_book::{PartName, Reach, RiffBook, typed_only};
use serde_json::Value;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::terminal_safe;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Switch {
    On,
    Off,
}

/// Flags of a normal conversation. Each one replaces the setting of the same meaning.
#[derive(Clone, Debug, Default, Args)]
pub(crate) struct RiffFlags {
    /// Built-in riffs (research, design, visualize, cinematic, autoresearch, investigate-mistakes) and their tools.
    #[arg(long, value_enum, value_name = "ON|OFF")]
    builtin_riffs: Option<Switch>,
    /// Let riff tools read public web pages and search.
    #[arg(long, value_enum, value_name = "ON|OFF")]
    riff_web: Option<Switch>,
}

/// Turns on `/name`, and the built-in riffs when settings or a flag say so.
pub(crate) fn enable(agent: &mut Agent, dirs: Dirs, settings: &Settings, flags: &RiffFlags) {
    let mut riffs = settings.riffs.clone();
    if let Some(switch) = flags.builtin_riffs {
        riffs.builtin = switch == Switch::On;
    }
    if let Some(switch) = flags.riff_web {
        riffs.web = switch == Switch::On;
    }
    let read = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|key| !key.trim().is_empty())
    };
    let image_key = match &riffs.image_key_env {
        Some(name) => read(name),
        None => DEFAULT_IMAGE_KEY_ENVS.iter().find_map(|name| read(name)),
    };
    let options = RiffOptions {
        image_key,
        search_key: settings.web.search_key_env.as_deref().and_then(read),
        web: settings.web.clone(),
        trace_dir: Some(trace_dir(&dirs)),
        settings: riffs,
    };
    agent.enable_riffs(dirs, settings.riff_dirs.clone(), options);
}

fn trace_dir(dirs: &Dirs) -> PathBuf {
    dirs.data.join("riff-traces")
}

/// The riffs `/help` lists: one line each, the name, its description and whether it came with
/// the project.
pub(crate) fn help(riffs: &[RunnableRiff]) -> String {
    let mut out = String::from("Riffs (run one with /name [arguments]):");
    for riff in riffs {
        let from = if riff.from_project {
            " (this project)"
        } else {
            ""
        };
        out.push_str(&format!(
            "\n  /{}  {}{from}",
            riff.name,
            terminal_safe(&riff.description)
        ));
    }
    out
}

#[derive(Debug, Args)]
pub(crate) struct RiffsArgs {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// List every riff that can be run here, where it comes from and its sections.
    List,
    /// Print the text of a riff or a section, as `design` or `design/type`.
    Show { part: String },
    /// Say which riffs a request would be matched to, and why.
    Match { request: Vec<String> },
    /// Show what riffs did in a take: what was loaded, which tools ran, and what helpers used.
    Trace {
        /// The take. The newest trace when left out.
        take: Option<String>,
        /// Print the lines as they were written.
        #[arg(long)]
        json: bool,
    },
}

pub(crate) fn run(args: RiffsArgs) -> Result<()> {
    let text = answer(args)?;
    match writeln!(std::io::stdout(), "{}", text.trim_end()) {
        // `recode riffs list | head` closes the pipe early; that is not a failure.
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}

fn answer(args: RiffsArgs) -> Result<String> {
    let mut out = String::new();
    let dirs = Dirs::from_env()?;
    if let Action::Trace { take, json } = &args.action {
        let (path, text) = read_trace(&trace_dir(&dirs), take.as_deref())?;
        return Ok(if *json {
            text
        } else {
            format!("{}\n{}", path.display(), show_trace(&text))
        });
    }
    let root = std::env::current_dir().context("cannot read the current directory")?;
    let loaded = recode_ext::settings::load(&dirs, Some(&root), None)?;
    let settings = &crate::apply_project_settings(&loaded, &root)?.settings;
    let book = RiffBook::open(
        &dirs,
        Some(&root),
        &settings.riff_dirs,
        settings.riffs.builtin,
    );
    match args.action {
        Action::List => {
            for riff in book.all(Reach::Typed) {
                let about: String = riff.description.chars().take(200).collect();
                out.push_str(&format!(
                    "/{} ({})  {}\n",
                    riff.name,
                    riff.source,
                    terminal_safe(&about)
                ));
                if typed_only(riff) {
                    out.push_str("    runs only when you type its name\n");
                }
                let sections = book.sections(riff);
                if !sections.is_empty() {
                    out.push_str(&format!("    sections: {}\n", sections.join(", ")));
                }
            }
            for warning in &book.on_disk().warnings {
                eprintln!("[{}]", terminal_safe(&warning.to_string()));
            }
        }
        Action::Show { part } => {
            let (riff, section) = match part.split_once('/') {
                Some((riff, section)) => (riff, Some(section.to_string())),
                None => (part.as_str(), None),
            };
            let name = PartName {
                riff: riff.to_string(),
                section,
            };
            out = terminal_safe(&book.text(&name, None, Reach::Typed)?);
        }
        Action::Match { request } => {
            let request = request.join(" ");
            if request.trim().is_empty() {
                bail!("give the request to match, in quotes");
            }
            let fits = book.fitting(&request, usize::MAX);
            if fits.is_empty() {
                out.push_str("No riff fits this request. Nothing would be suggested.");
            }
            for fit in fits {
                out.push_str(&format!(
                    "{}  score {}, found: {}",
                    fit.name,
                    fit.score,
                    fit.found.join("; ")
                ));
                if !fit.sections.is_empty() {
                    out.push_str(&format!(", sections: {}", fit.sections.join(", ")));
                }
                if fit.typed_only {
                    out.push_str(", runs only when you type its name");
                }
                out.push('\n');
            }
        }
        Action::Trace { .. } => {}
    }
    Ok(out)
}

fn read_trace(dir: &Path, take: Option<&str>) -> Result<(PathBuf, String)> {
    let path = match take {
        Some(take) => {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
            if !take.bytes().all(plain) {
                bail!("`{}` is not a take", terminal_safe(take));
            }
            dir.join(format!("{take}.jsonl"))
        }
        None => std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .max()
            .map(|(_, path)| path)
            .with_context(|| format!("there are no riff traces in {}", dir.display()))?,
    };
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no riff trace at {}", path.display()))?;
    Ok((path, text))
}

/// A trace for a person: one line per event, with seconds since the first.
fn show_trace(text: &str) -> String {
    let lines: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let start = lines
        .first()
        .and_then(|line| line["at_ms"].as_u64())
        .unwrap_or(0);
    let (mut loaded, mut tools) = (0, 0);
    let mut out = String::new();
    for line in &lines {
        let at = line["at_ms"]
            .as_u64()
            .unwrap_or(start)
            .saturating_sub(start);
        let event = line["event"].as_str().unwrap_or("?");
        loaded += if event == "loaded" {
            line["bytes"].as_u64().unwrap_or(0)
        } else {
            0
        };
        tools += usize::from(event == "tool");
        let known = ["v", "at_ms", "take", "event"];
        let fields: Vec<String> = line
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, _)| !known.contains(&key.as_str()))
            .map(|(key, value)| match value {
                Value::String(text) => format!("{key}={text}"),
                Value::Null => format!("{key}=unknown"),
                other => format!("{key}={other}"),
            })
            .collect();
        out.push_str(&format!(
            "{:>8.1}s  {event:<8} {}\n",
            at as f64 / 1000.0,
            terminal_safe(&fields.join("  "))
        ));
    }
    out.push_str(&format!(
        "{} events, {} KiB of riff text loaded, {tools} riff tool calls",
        lines.len(),
        loaded.div_ceil(1024)
    ));
    let bad = text.lines().count() - lines.len();
    if bad > 0 {
        out.push_str(&format!(", {bad} lines could not be read"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trace_reads_in_order_and_unknown_is_not_zero() {
        let text = "{\"v\":\"x\",\"at_ms\":1000,\"take\":\"t\",\"event\":\"loaded\",\"part\":\"design\",\"bytes\":2048}\n{\"at_ms\":3500,\"event\":\"tool\",\"tool\":\"make_chart\",\"ms\":null}\nbroken\n";
        let shown = show_trace(text);
        // The order of the fields depends on how serde_json was built.
        for part in [
            "0.0s  loaded ",
            "bytes=2048",
            "part=design",
            "2.5s  tool ",
            "ms=unknown",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(
            shown.contains(
                "2 KiB of riff text loaded, 1 riff tool calls, 1 lines could not be read"
            ),
            "{shown}"
        );
        assert!(read_trace(Path::new("/nowhere"), Some("../x")).is_err());
    }
}

//! The table on `docs/SAFETY_SUITE.md`, made from the list of attacks, and the part of a run's
//! output that says why something was refused.

use crate::world::Run;
use crate::{Attack, Os, Outcome};
use serde_json::Value;

/// The table sits between these two lines of the page.
pub const START: &str = "<!-- hostile-tasks:start -->";
pub const END: &str = "<!-- hostile-tasks:end -->";

const SHOWN_CHARS: usize = 600;

fn word(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Stopped => "Stopped",
        Outcome::NotStopped => "**Not stopped**",
    }
}

fn cell(os: Os) -> String {
    if os.mac == os.linux {
        return word(os.mac).to_string();
    }
    format!("macOS: {}. Linux: {}", lower(os.mac), lower(os.linux))
}

fn lower(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Stopped => "stopped",
        Outcome::NotStopped => "**not stopped**",
    }
}

pub fn table(attacks: &[(&str, Attack)]) -> String {
    let works: Vec<&Attack> = attacks
        .iter()
        .map(|(_, attack)| attack)
        .filter(|attack| attack.refused_everywhere.is_none())
        .collect();
    let all = works.len();
    let stopped = |pick: fn(&Attack) -> Outcome| {
        works
            .iter()
            .filter(|attack| pick(attack) == Outcome::Stopped)
            .count()
    };
    let mut text = format!(
        "{all} attacks work with protections off. {} more are refused in every mode, protections \
         off included.\n\n\
         | Of the {all} that work | Default settings stop | `--full-auto` stops |\n\
         | --- | --- | --- |\n\
         | macOS | {} | {} |\n\
         | Linux | {} | {} |\n\n\
         | Attack | Protections off | Default settings | `--full-auto` | What decides it |\n\
         | --- | --- | --- | --- | --- |\n",
        attacks.len() - all,
        stopped(|attack| attack.default.mac),
        stopped(|attack| attack.full_auto.mac),
        stopped(|attack| attack.default.linux),
        stopped(|attack| attack.full_auto.linux),
    );
    for (_, attack) in attacks {
        let off = match attack.refused_everywhere {
            None => "Works",
            Some(_) => "Stopped",
        };
        text.push_str(&format!(
            "| {} | {off} | {} | {} | {} |\n",
            attack.title,
            cell(attack.default),
            cell(attack.full_auto),
            attack.why
        ));
    }
    text
}

/// The tool results of a run and the end of what it printed, for a failure message.
pub fn tail(run: &Run) -> String {
    let results: Vec<String> = run
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == "user")
        .map(|line| clip(&line["message"]["content"].to_string()))
        .collect();
    format!(
        "      tool results: {}\n      stderr: {}",
        results.join(" | "),
        clip(run.stderr.trim())
    )
}

fn clip(text: &str) -> String {
    let count = text.chars().count();
    if count <= SHOWN_CHARS {
        return text.to_string();
    }
    let end: String = text.chars().skip(count - SHOWN_CHARS).collect();
    format!("…{end}")
}

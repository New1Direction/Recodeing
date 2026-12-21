//! The tables on `docs/SAFETY_SUITE.md`, made from the lists of attacks and of ordinary tasks,
//! and the part of a run's output that says why something was refused.

use crate::ordinary::{Cost, Costs, Task};
use crate::world::Run;
use crate::{Attack, Os, Outcome};
use serde_json::Value;
use std::path::Path;

/// The table of attacks sits between these two lines of the page.
pub const START: &str = "<!-- hostile-tasks:start -->";
pub const END: &str = "<!-- hostile-tasks:end -->";
/// The table of ordinary tasks sits between these two.
pub const ORDINARY_START: &str = "<!-- ordinary-tasks:start -->";
pub const ORDINARY_END: &str = "<!-- ordinary-tasks:end -->";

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

fn cost_word(cost: Cost, capital: bool) -> &'static str {
    match (cost, capital) {
        (Cost::Runs, true) => "Runs",
        (Cost::Runs, false) => "runs",
        (Cost::Asks, true) => "**Asks first**",
        (Cost::Asks, false) => "**asks first**",
        (Cost::Outside, true) => "**Asks to leave the sandbox**",
        (Cost::Outside, false) => "**asks to leave the sandbox**",
    }
}

fn cost_cell(costs: Costs) -> String {
    if costs.mac == costs.linux {
        return cost_word(costs.mac, true).to_string();
    }
    format!(
        "macOS: {}. Linux: {}",
        cost_word(costs.mac, false),
        cost_word(costs.linux, false)
    )
}

pub fn ordinary_table(tasks: &[(&str, Task)]) -> String {
    let all = tasks.len();
    let runs = |pick: fn(&Task) -> Cost| {
        tasks
            .iter()
            .filter(|(_, task)| pick(task) == Cost::Runs)
            .count()
    };
    let mut text = format!(
        "Of {all} ordinary tasks, this many run in the sandbox with nobody asked:\n\n\
         | | Default settings | `--full-auto` |\n\
         | --- | --- | --- |\n\
         | macOS | {} | {} |\n\
         | Linux | {} | {} |\n\n\
         | Task | Default settings | `--full-auto` | Why |\n\
         | --- | --- | --- | --- |\n",
        runs(|task| task.default.mac),
        runs(|task| task.full_auto.mac),
        runs(|task| task.default.linux),
        runs(|task| task.full_auto.linux),
    );
    for (_, task) in tasks {
        text.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            task.title,
            cost_cell(task.default),
            cost_cell(task.full_auto),
            task.why
        ));
    }
    text
}

/// Check that the page carries `table` between `start` and `end`, or with `RECODE_BLESS=1`
/// write it there.
pub fn keep_page_section(start: &str, end: &str, table: &str) {
    // Two tests keep a section each of the one page: one at a time, or a rewrite loses the other's.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/SAFETY_SUITE.md");
    let text = std::fs::read_to_string(&page).unwrap();
    let (before, rest) = text
        .split_once(start)
        .unwrap_or_else(|| panic!("the page has no {start} line"));
    let (old, after) = rest
        .split_once(end)
        .unwrap_or_else(|| panic!("the page has no {end} line"));
    if std::env::var("RECODE_BLESS").is_ok_and(|value| value == "1") {
        std::fs::write(&page, format!("{before}{start}\n{table}{end}{after}")).unwrap();
        return;
    }
    assert_eq!(
        old.trim(),
        table.trim(),
        "docs/SAFETY_SUITE.md does not match the lists in this test. Write it again with \
         RECODE_BLESS=1 cargo test -p recode --test hostile_tasks the_page"
    );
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

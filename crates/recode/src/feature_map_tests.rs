//! Every command and flag of `recode` belongs to a feature in docs/features.json, and none claimed
//! there is gone. `scripts/feature_map.py` checks the rest of that file.

use clap::CommandFactory;
use std::collections::BTreeSet;

/// The names claimed under `kind` by all the features.
fn claimed(kind: &str) -> BTreeSet<String> {
    let map: serde_json::Value =
        serde_json::from_str(include_str!("../../../docs/features.json")).unwrap();
    let features = map["features"].as_array().unwrap();
    let names = features
        .iter()
        .filter_map(|feature| feature["claims"][kind].as_array())
        .flatten();
    names
        .map(|name| name.as_str().unwrap().to_owned())
        .collect()
}

/// `recode`, `recode cloud`, `recode cloud serve` and so on, each with its own flags.
fn walk(command: &clap::Command, path: &str, found: &mut (BTreeSet<String>, BTreeSet<String>)) {
    found.0.insert(path.to_owned());
    let flags = command.get_arguments().filter_map(clap::Arg::get_long);
    found.1.extend(flags.map(|flag| format!("{path} --{flag}")));
    for child in command.get_subcommands() {
        walk(child, &format!("{path} {}", child.get_name()), found);
    }
}

#[test]
fn every_command_and_flag_belongs_to_a_feature() {
    let mut found = (BTreeSet::new(), BTreeSet::new());
    walk(&crate::Args::command(), "recode", &mut found);
    // Commands that the program gives itself are not in the parser, nor are they typed by anyone.
    let commands: BTreeSet<_> = claimed("commands")
        .into_iter()
        .filter(|command| !command.contains(" __"))
        .collect();
    assert_eq!(found.0, commands, "commands: the parser is on the left");
    // The parser adds these two by itself, and only when it runs.
    let flags: BTreeSet<_> = claimed("flags")
        .into_iter()
        .filter(|flag| flag != "recode --help" && flag != "recode --version")
        .collect();
    assert_eq!(found.1, flags, "flags: the parser is on the left");
}

//! Swarms, evaluations and worktree tasks do less than a conversation with the models that the command
//! line names. What such a run leaves out it says on stderr before anything is sent.

use crate::args::Args;
use crate::flags::provider_arg_name;
use crate::providers::Pair;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Run {
    Swarm,
    Evaluation,
    Worktrees,
}

pub(crate) fn tell(args: &Args, pair: Option<&Pair>, run: Run) {
    let options = left_out(args, pair, run);
    let Some((last, others)) = options.split_last() else {
        return;
    };
    let who = match run {
        Run::Swarm => "a swarm run does not use",
        Run::Evaluation => "an evaluation does not use",
        Run::Worktrees => "worktree tasks do not use",
    };
    if others.is_empty() {
        eprintln!("[{who} {last}]");
    } else {
        eprintln!("[{who} {} or {last}]", others.join(", "));
    }
}

fn left_out(args: &Args, pair: Option<&Pair>, run: Run) -> Vec<String> {
    // A worktree task has helpers, so what is chosen for them holds there.
    let has_helpers = run == Run::Worktrees;
    let partner = pair.map(|pair| match has_helpers {
        true => "the review of changes that --pair turns on".to_owned(),
        false => format!(
            "the partner of --pair ({}/{})",
            provider_arg_name(pair.partner.0),
            pair.partner.1
        ),
    });
    let flags = [
        ("--fast-model", args.fast_model.is_some() && !has_helpers),
        ("--needle", args.needle && !has_helpers),
        ("--effort", args.effort.is_some() && !has_helpers),
        ("--second-ear", args.second_ear),
        ("--verify-before-done", args.verify_before_done),
        ("--on-refusal", args.on_refusal.is_some()),
    ];
    let named = flags.iter().filter(|(_, is_left_out)| *is_left_out);
    partner
        .into_iter()
        .chain(named.map(|(flag, _)| (*flag).to_owned()))
        .collect()
}

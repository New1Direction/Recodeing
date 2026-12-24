//! `run_trial`: a study that measures, decides and puts files back.
//!
//! The commands of a study run as `execute_command` calls: the gate checks each one under that
//! name, and the sandbox applies. A command is asked about once per trial, not once per repeat.

use super::{Channels, Done, RiffTool, Stop, blocking_work, failed, parse};
use crate::*;
use recode_core::CallFacts;
use recode_studio::trial::{
    Finish, Lab, Outcome, Plan, Trial, TrialError, decide, median, read_metric, tidy,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;

const COMMAND_TIMEOUT_MS: u64 = 10 * 60 * 1000;
const MAX_NAMED: usize = 12;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Start,
    Try,
    Status,
    Finish,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    study: String,
    action: Action,
    #[serde(default)]
    plan: Option<Plan>,
    #[serde(default)]
    hypothesis: String,
    #[serde(default)]
    change: String,
}

/// What one command printed, and whether it ended well.
struct Ran {
    ok: bool,
    stdout: String,
    /// The end of everything it printed, for a message.
    tail: String,
}

/// Everything needed to run a command for a study.
struct Desk<'a, F> {
    call: &'a ToolCall,
    channels: Channels<'a>,
    ask: &'a mut F,
    cancel: Option<&'a CancellationToken>,
    /// Files the commands changed, when the person's settings ask for that report.
    changed: BTreeSet<String>,
}

impl<F> Desk<'_, F> {
    /// Adds what the commands changed to a result, as `execute_command` does.
    fn report(&self, mut text: String) -> String {
        if !self.changed.is_empty() {
            let named: Vec<&String> = self.changed.iter().take(MAX_NAMED).collect();
            let more = self.changed.len() - named.len();
            text.push_str(&format!(
                "\nFiles the study's commands changed: {}{}.\n",
                list(named.into_iter()),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            ));
        }
        text
    }
}

fn wrong(error: TrialError) -> Stop {
    match error {
        TrialError::Study(text) => Stop::Input(text),
        other => failed(other.to_string()),
    }
}

impl Agent {
    pub(super) async fn run_trial<F: FnMut(&Question) -> Answer>(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut F,
        cancel: Option<&CancellationToken>,
    ) -> Done {
        let input: Input = parse(&call.input)?;
        let folder = Lab::folder(&self.root, &input.study).map_err(wrong)?;
        let lab = match (input.action, input.plan) {
            (Action::Start, Some(plan)) => {
                Lab::start(&self.root, &input.study, plan).map_err(wrong)?
            }
            (Action::Start, None) => return Err(Stop::Input("`start` needs a `plan`".into())),
            (_, Some(_)) => {
                return Err(Stop::Input(
                    "the plan is fixed when a study starts; to change it, start another study"
                        .into(),
                ));
            }
            (_, None) => Lab::open(&self.root, &input.study).map_err(wrong)?,
        };
        let files: Vec<PathBuf> = lab
            .study
            .plan
            .files
            .iter()
            .map(|file| self.root.join(file))
            .collect();
        let mut facts = CallFacts {
            reads: files.clone(),
            ..CallFacts::default()
        };
        facts.reads.push(folder.clone());
        let mut effect = Effect::ReadOnly;
        if input.action != Action::Status {
            // A trial that is not kept writes these files back.
            facts.writes = files;
            facts.writes.push(folder);
            effect = tool.effect;
        }
        let own = RiffTool {
            effect,
            name: tool.name,
            doc: tool.doc,
        };
        self.allow(&own, call, &facts, channels, ask, cancel)
            .await?;
        let desk = Desk {
            call,
            channels,
            ask,
            cancel,
            changed: BTreeSet::new(),
        };
        match input.action {
            Action::Status => Ok(ToolOutput::ok(lab.summary())),
            Action::Start => self.start_study(lab, desk).await,
            Action::Try => {
                if input.hypothesis.trim().is_empty() || input.change.trim().is_empty() {
                    return Err(Stop::Input(
                        "`try` needs a `hypothesis` and the `change` you made".into(),
                    ));
                }
                self.try_change(lab, desk, input.hypothesis, input.change)
                    .await
            }
            Action::Finish => self.finish_study(lab, desk).await,
        }
    }

    async fn start_study<F: FnMut(&Question) -> Answer>(
        &self,
        mut lab: Lab,
        mut desk: Desk<'_, F>,
    ) -> Done {
        let started = Instant::now();
        let plan = lab.study.plan.clone();
        for guard in &plan.guards {
            let ran = self.run_for_study(&mut desk, guard, 1).await?;
            if let Some(ran) = ran.iter().find(|ran| !ran.ok) {
                return Err(failed(format!(
                    "the guard `{guard}` fails before any change, so it cannot tell a good change from a bad one. Nothing was started.\n{}",
                    ran.tail
                )));
            }
        }
        let values = self
            .measure(&mut desk, &plan)
            .await?
            .map_err(|why| failed(format!("{why}. Nothing was started.")))?;
        lab.check_locked().map_err(wrong)?;
        let files = lab.current().map_err(wrong)?;
        let (done, lab) = blocking_work(move || {
            let done = lab
                .save_files("first")
                .and_then(|()| lab.save_files("best"))
                .and_then(|()| {
                    lab.record(Trial {
                        number: 0,
                        hypothesis: "the version before the study".into(),
                        change: String::new(),
                        values,
                        outcome: Outcome::Baseline,
                        reason: String::new(),
                        seconds: started.elapsed().as_secs_f64(),
                        files,
                    })
                });
            (done, lab)
        })
        .await?;
        done.map_err(wrong)?;
        let values = &lab.study.trials[0].values;
        let mut text = format!(
            "Study `{}` started. Baseline: median {} from {}.\nLocked: {}.\n",
            lab.study.name,
            tidy(median(values)),
            spread(values),
            list(lab.study.locked.keys())
        );
        if values.len() > 1 && values.windows(2).all(|pair| pair[0] == pair[1]) {
            text.push_str("The number did not vary between repeats, so later studies like this one can use \"repeats\": 1.\n");
        }
        Ok(ToolOutput::ok(desk.report(text))
            .with_data(json!({"action": "start", "values": values})))
    }

    async fn try_change<F: FnMut(&Question) -> Answer>(
        &self,
        lab: Lab,
        mut desk: Desk<'_, F>,
        hypothesis: String,
        change: String,
    ) -> Done {
        let started = Instant::now();
        let plan = lab.study.plan.clone();
        if lab.study.finished.is_some() {
            return Err(failed("this study is finished; start another one"));
        }
        let used = lab.study.trials.len().saturating_sub(1);
        if used >= plan.max_trials {
            return Err(failed(format!(
                "all {} trials are used; `finish` the study",
                plan.max_trials
            )));
        }
        lab.check_locked().map_err(wrong)?;
        let Some(best) = lab.best().map(|trial| trial.values.clone()) else {
            return Err(failed("the study has no baseline; start another one"));
        };
        let files = lab.current().map_err(wrong)?;
        if let Some(seen) = lab.seen(&files) {
            return Err(failed(format!(
                "the files are exactly as they were in trial {} ({:?}); change {} first",
                seen.number,
                seen.outcome,
                list(plan.files.iter())
            )));
        }
        let mut broken = None;
        for guard in &plan.guards {
            let ran = self.run_for_study(&mut desk, guard, 1).await?;
            if let Some(ran) = ran.iter().find(|ran| !ran.ok) {
                broken = Some(format!("the guard `{guard}` failed\n{}", ran.tail));
                break;
            }
        }
        let mut values = Vec::new();
        if broken.is_none() {
            match self.measure(&mut desk, &plan).await? {
                Ok(measured) => values = measured,
                Err(why) => broken = Some(why),
            }
        }
        // A change that touched the measurement while it ran does not count.
        lab.check_locked().map_err(wrong)?;
        let (outcome, reason) = match broken {
            Some(why) => (Outcome::Broken, why),
            None => {
                let (kept, why) = decide(&values, &best, &plan.metric);
                let outcome = if kept {
                    Outcome::Kept
                } else {
                    Outcome::Discarded
                };
                (outcome, why)
            }
        };
        let trial = Trial {
            number: used + 1,
            hypothesis,
            change,
            values: values.clone(),
            outcome,
            reason: reason.lines().next().unwrap_or_default().to_string(),
            seconds: started.elapsed().as_secs_f64(),
            files,
        };
        let (done, lab) = blocking_work(move || {
            let mut lab = lab;
            let done = if outcome == Outcome::Kept {
                lab.save_files("best")
            } else {
                lab.restore_files("best")
            }
            .and_then(|()| lab.record(trial));
            (done, lab)
        })
        .await?;
        done.map_err(wrong)?;
        let verdict = match outcome {
            Outcome::Kept => "KEPT, and is now the best version",
            Outcome::Broken => "BROKEN; the files are back at the best version",
            _ => "DISCARDED; the files are back at the best version",
        };
        let left = plan.max_trials - used - 1;
        let text = format!(
            "Trial {}: {verdict}.\n{reason}\nMeasured {}.\n{left} trials left.\n\n{}",
            used + 1,
            spread(&values),
            lab.summary()
        );
        Ok(ToolOutput::ok(desk.report(text)).with_data(json!({
            "action": "try", "trial": used + 1,
            "outcome": format!("{outcome:?}").to_lowercase(), "values": values,
        })))
    }

    async fn finish_study<F: FnMut(&Question) -> Answer>(
        &self,
        mut lab: Lab,
        mut desk: Desk<'_, F>,
    ) -> Done {
        if lab.study.finished.is_some() {
            return Ok(ToolOutput::ok(format!(
                "This study is finished already.\n{}",
                lab.summary()
            )));
        }
        lab.check_locked().map_err(wrong)?;
        let files = lab.current().map_err(wrong)?;
        let kept = lab.best().map(|trial| (trial.number, trial.files.clone()));
        let Some((number, best_files)) = kept else {
            return Err(failed("the study has no baseline"));
        };
        if files != best_files {
            return Err(failed(
                "the files have changes that were not tried. `try` them, or put them back, before `finish`",
            ));
        }
        let plan = lab.study.plan.clone();
        let measured = self.compare_versions(&lab, &mut desk, &plan, number).await;
        // Whatever happened, the project ends on the best version.
        lab.restore_files("best").map_err(wrong)?;
        let finish = measured?;
        let mut text = if number == 0 {
            "Finished. No change was kept, so the files are as they were before the study.\n".into()
        } else if finish.confirmed {
            format!("Finished, and the gain holds: {}.\n", finish.reason)
        } else {
            format!(
                "Finished, but the gain was NOT confirmed when both versions were measured again: {}. Say so in the report. The best version is in place; the first one is in `.recode/experiments/{}/first`.\n",
                finish.reason, lab.study.name
            )
        };
        if let (Some(before), Some(after)) = (finish.final_baseline, finish.final_best) {
            text.push_str(&format!(
                "Final check, run once on each: {} before, {} after.\n",
                tidy(before),
                tidy(after)
            ));
        } else if !plan.final_check.is_empty() && number > 0 {
            text.push_str("The final check printed no number that could be read.\n");
        }
        let data = json!({
            "action": "finish", "confirmed": finish.confirmed,
            "baseline": finish.baseline, "best": finish.best,
            "final_baseline": finish.final_baseline, "final_best": finish.final_best,
        });
        lab.study.finished = Some(finish);
        lab.save().map_err(wrong)?;
        text.push('\n');
        text.push_str(&lab.summary());
        Ok(ToolOutput::ok(desk.report(text)).with_data(data))
    }

    /// Measures the first and the best version again: half of the first, all of the best, the
    /// rest of the first, so that a machine that slowly gets busier does not favour one.
    async fn compare_versions<F: FnMut(&Question) -> Answer>(
        &self,
        lab: &Lab,
        desk: &mut Desk<'_, F>,
        plan: &Plan,
        number: usize,
    ) -> Result<Finish, Stop> {
        if number == 0 {
            return Ok(Finish {
                baseline: Vec::new(),
                best: Vec::new(),
                confirmed: false,
                reason: "no change was kept".into(),
                final_baseline: None,
                final_best: None,
            });
        }
        let half = plan.metric.repeats.div_ceil(2);
        let (mut baseline, mut best) = (Vec::new(), Vec::new());
        for (which, repeats) in [
            ("first", half),
            ("best", plan.metric.repeats),
            ("first", plan.metric.repeats - half),
        ] {
            if repeats == 0 {
                continue;
            }
            lab.restore_files(which).map_err(wrong)?;
            let mut part = plan.clone();
            part.metric.repeats = repeats;
            let values = self.measure(desk, &part).await?.map_err(failed)?;
            if which == "best" {
                best = values;
            } else {
                baseline.extend(values);
            }
        }
        let (confirmed, reason) = decide(&best, &baseline, &plan.metric);
        let mut finals = [None, None];
        if !plan.final_check.is_empty() {
            for (which, value) in ["first", "best"].into_iter().zip(&mut finals) {
                lab.restore_files(which).map_err(wrong)?;
                let ran = self.run_for_study(desk, &plan.final_check, 1).await?;
                *value = ran
                    .first()
                    .filter(|ran| ran.ok)
                    .and_then(|ran| read_metric(&ran.stdout, &plan.metric.name));
            }
        }
        Ok(Finish {
            baseline,
            best,
            confirmed,
            reason,
            final_baseline: finals[0],
            final_best: finals[1],
        })
    }

    /// The metric, `repeats` times. The inner `Err` says why there is no number.
    async fn measure<F: FnMut(&Question) -> Answer>(
        &self,
        desk: &mut Desk<'_, F>,
        plan: &Plan,
    ) -> Result<Result<Vec<f64>, String>, Stop> {
        let command = &plan.metric.command;
        let runs = self
            .run_for_study(desk, command, plan.metric.repeats)
            .await?;
        let mut values = Vec::new();
        for ran in &runs {
            if !ran.ok {
                return Ok(Err(format!("`{command}` failed\n{}", ran.tail)));
            }
            match read_metric(&ran.stdout, &plan.metric.name) {
                Some(value) => values.push(value),
                None => {
                    return Ok(Err(format!(
                        "`{command}` printed no number{}\n{}",
                        if plan.metric.name.is_empty() {
                            String::new()
                        } else {
                            format!(" called `{}`", plan.metric.name)
                        },
                        ran.tail
                    )));
                }
            }
        }
        Ok(Ok(values))
    }

    /// Runs a command up to `times` times, stopping at the first failure. The gate is asked once.
    async fn run_for_study<F: FnMut(&Question) -> Answer>(
        &self,
        desk: &mut Desk<'_, F>,
        command: &str,
        times: usize,
    ) -> Result<Vec<Ran>, Stop> {
        let specs = recode_tools::specs();
        let Some(spec) = specs.iter().find(|spec| spec.name == "execute_command") else {
            return Err(failed("commands are not available"));
        };
        let call = ToolCall {
            id: desk.call.id.clone(),
            name: "execute_command".into(),
            input: json!({"command": command, "timeout_ms": COMMAND_TIMEOUT_MS}),
        };
        let prepared = self
            .prepare_builtin_tool(&call, spec, desk.channels, desk.ask, desk.cancel)
            .await?;
        let BuiltinPrepared::Run(prepared, mut options, root) = prepared else {
            let BuiltinPrepared::Finish(output) = prepared else {
                return Err(failed("the command could not be prepared"));
            };
            return Err(Stop::Say(Box::new(output)));
        };
        let outputs = tokio::task::spawn_blocking(move || {
            let mut outputs = Vec::new();
            for _ in 0..times {
                let output = prepared.run_with(&root, &options);
                let stop = output.is_error;
                // The command is the same every time, and looking at the whole project is slow.
                options.skip_shell_change_report = true;
                outputs.push(output);
                if stop {
                    break;
                }
            }
            outputs
        })
        .await
        .map_err(|_| Stop::Turn(unknown_tool_outcome("execute_command", None)))?;
        let mut runs = Vec::new();
        for output in outputs {
            let output = require_known_tool_outcome(output, "execute_command")?;
            for kind in ["added", "modified", "deleted"] {
                let names = output.data["changed_files"][kind].as_array();
                let names = names.into_iter().flatten().filter_map(|name| name.as_str());
                desk.changed.extend(names.map(str::to_string));
            }
            let text = output.text();
            let stdout = text
                .split_once("--- stdout ---\n")
                .map_or("", |(_, rest)| rest)
                .rsplit_once("\n--- stderr ---")
                .map_or("", |(stdout, _)| stdout)
                .to_string();
            let from = text.char_indices().rev().nth(1_500).map_or(0, |(at, _)| at);
            runs.push(Ran {
                ok: !output.is_error,
                stdout,
                tail: text[from..].to_string(),
            });
        }
        Ok(runs)
    }
}

fn spread(values: &[f64]) -> String {
    match values {
        [] => "nothing".into(),
        [one] => format!("{} (one run)", tidy(*one)),
        _ => format!(
            "{} runs: {}",
            values.len(),
            values
                .iter()
                .map(|value| tidy(*value))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn list<'a>(names: impl Iterator<Item = &'a String>) -> String {
    let names: Vec<String> = names.map(|name| format!("`{name}`")).collect();
    if names.is_empty() {
        "nothing".into()
    } else {
        names.join(", ")
    }
}

//! Experiments that remember: a study has a goal, one number to improve, files that may change
//! and files that may not, and a record of every idea tried.
//!
//! The decision to keep a change is made here, not by the model that proposed it. A change is
//! kept only when it beats the current best by more than the noise seen between repeats and by
//! at least the effect the study asked for. Otherwise the files go back to the best known state.
//! Because the best of many tries is partly luck, finishing a study measures the first and the
//! best version again, side by side.
//!
//! # Limits
//!
//! Only the files a study lists are put back. The rank test needs five repeats to call a small
//! difference real; with fewer, a change must be better in every repeat. A number can improve for
//! the wrong reason: guards and a separate final check are how a study protects itself.

use recode_core::Coded;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

pub const VERSION: &str = "recode-study@v1";
const MAX_FILES: usize = 60;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum TrialError {
    #[error("the study is not valid: {0}")]
    Study(String),
    #[error("{0}")]
    Refused(String),
    #[error("cannot use {path}: {error}")]
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
}

impl Coded for TrialError {
    fn code(&self) -> &'static str {
        match self {
            Self::Study(_) => "study",
            Self::Refused(_) => "study_refused",
            Self::Io { .. } => "study_io",
        }
    }
}

fn io(path: &Path) -> impl Fn(std::io::Error) -> TrialError + '_ {
    move |error| TrialError::Io {
        path: path.to_path_buf(),
        error,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Better {
    Lower,
    Higher,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    /// Prints the number.
    pub command: String,
    /// Which number: `name` finds `name=12.5`, `name: 12.5` or `"name": 12.5` in the output. The
    /// last number printed when empty.
    #[serde(default)]
    pub name: String,
    pub better: Better,
    #[serde(default)]
    pub unit: String,
    /// The smallest change worth having, as a share of the current best: 0.02 is 2%.
    #[serde(default)]
    pub least_effect: f64,
    #[serde(default = "three")]
    pub repeats: usize,
}

fn three() -> usize {
    3
}

/// What the person or model asks for when starting.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub goal: String,
    pub metric: Metric,
    /// Commands that must succeed for a change to be kept, such as the tests.
    #[serde(default)]
    pub guards: Vec<String>,
    /// Files a trial may change.
    pub files: Vec<String>,
    /// Files that must stay as they are, such as the benchmark and its data.
    #[serde(default)]
    pub locked: Vec<String>,
    /// A check never shown while searching, run once at the end. Prints the same kind of number.
    #[serde(default)]
    pub final_check: String,
    #[serde(default = "twenty")]
    pub max_trials: usize,
}

fn twenty() -> usize {
    20
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Baseline,
    Kept,
    /// Not better by enough, or not surely.
    Discarded,
    /// A guard failed or the number could not be read.
    Broken,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Trial {
    pub number: usize,
    pub hypothesis: String,
    pub change: String,
    pub values: Vec<f64>,
    pub outcome: Outcome,
    pub reason: String,
    pub seconds: f64,
    /// Hashes of the study's files as they were tried.
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Study {
    pub version: String,
    pub name: String,
    pub plan: Plan,
    pub locked: BTreeMap<String, String>,
    pub trials: Vec<Trial>,
    #[serde(default)]
    pub finished: Option<Finish>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Finish {
    pub baseline: Vec<f64>,
    pub best: Vec<f64>,
    pub confirmed: bool,
    pub reason: String,
    pub final_baseline: Option<f64>,
    pub final_best: Option<f64>,
}

pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let half = sorted.len() / 2;
    match sorted.len() {
        0 => f64::NAN,
        n if n % 2 == 1 => sorted[half],
        _ => (sorted[half - 1] + sorted[half]) / 2.0,
    }
}

/// The chance of an ordering at least this good if both groups were the same: the exact one-sided
/// rank test (Mann and Whitney, 1947), ties counted as half.
pub fn rank_test(new: &[f64], old: &[f64], better: Better) -> f64 {
    let (n, m) = (new.len(), old.len());
    if n == 0 || m == 0 || n + m > 24 {
        return 1.0;
    }
    let all: Vec<f64> = new.iter().chain(old).copied().collect();
    let score = |picked: &dyn Fn(usize) -> bool| -> f64 {
        let mut wins = 0.0;
        for (at, a) in all.iter().enumerate().filter(|(at, _)| picked(*at)) {
            let _ = at;
            for (_, b) in all.iter().enumerate().filter(|(at, _)| !picked(*at)) {
                let gain = if better == Better::Lower {
                    b - a
                } else {
                    a - b
                };
                wins += if gain > 0.0 {
                    1.0
                } else if gain == 0.0 {
                    0.5
                } else {
                    0.0
                };
            }
        }
        wins
    };
    let seen = score(&|at| at < n);
    let (mut as_good, mut total) = (0u64, 0u64);
    // Every way to choose which values are the new ones.
    let mut set: u64 = (1 << n) - 1;
    while set < 1 << (n + m) {
        total += 1;
        as_good += u64::from(score(&|at| set >> at & 1 == 1) >= seen);
        let low = set & set.wrapping_neg();
        let next = set + low;
        set = (((next ^ set) >> 2) / low) | next;
    }
    as_good as f64 / total as f64
}

/// Whether the new values beat the old ones, and why.
pub fn decide(new: &[f64], old: &[f64], metric: &Metric) -> (bool, String) {
    let (a, b) = (median(new), median(old));
    let gain = if metric.better == Better::Lower {
        b - a
    } else {
        a - b
    };
    let share = if b.abs() > 0.0 {
        gain / b.abs()
    } else if gain > 0.0 {
        f64::INFINITY
    } else {
        0.0
    };
    let unit = if metric.unit.is_empty() {
        String::new()
    } else {
        format!(" {}", metric.unit)
    };
    let change = format!(
        "median {}{unit} against {}{unit} ({:+.1}%)",
        tidy(a),
        tidy(b),
        (a - b) / b.abs().max(f64::MIN_POSITIVE) * 100.0
    );
    if gain <= 0.0 {
        return (false, format!("{change}: not better"));
    }
    if share < metric.least_effect {
        return (
            false,
            format!(
                "{change}: under the {}% the study asks for",
                tidy(metric.least_effect * 100.0)
            ),
        );
    }
    let apart = new.iter().all(|x| {
        old.iter().all(|y| {
            if metric.better == Better::Lower {
                x < y
            } else {
                x > y
            }
        })
    });
    if apart {
        return (true, format!("{change}: better in every repeat"));
    }
    let chance = rank_test(new, old, metric.better);
    if new.len() >= 5 && old.len() >= 5 && chance <= 0.05 {
        (
            true,
            format!("{change}: better beyond noise (p = {chance:.3})"),
        )
    } else {
        (
            false,
            format!("{change}: within the noise between repeats (p = {chance:.2})"),
        )
    }
}

pub fn tidy(value: f64) -> String {
    let text = if value.abs() >= 1000.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.4}")
    };
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

/// The metric in a command's output.
pub fn read_metric(output: &str, name: &str) -> Option<f64> {
    let number = |text: &str| -> Option<f64> {
        let text = text.trim_start_matches([' ', '\t', '"', '\'', ':', '=']);
        let end = text
            .char_indices()
            .find(|(at, c)| {
                !(c.is_ascii_digit()
                    || *c == '.'
                    || ((*c == '-' || *c == '+')
                        && (*at == 0 || text[..*at].ends_with(['e', 'E'])))
                    || (matches!(c, 'e' | 'E') && *at > 0))
            })
            .map_or(text.len(), |(at, _)| at);
        text[..end]
            .trim_end_matches(['.', 'e', 'E'])
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
    };
    if !name.is_empty() {
        return output
            .rmatch_indices(name)
            .filter(|(at, _)| !output[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
            .filter(|(at, _)| {
                output[at + name.len()..].starts_with(|c: char| " \t\"':=".contains(c))
            })
            .find_map(|(at, _)| number(&output[at + name.len()..]));
    }
    output
        .lines()
        .rev()
        .find_map(|line| super::evidence::numbers_in(line).last().copied())
}

fn inside(root: &Path, relative: &str) -> Result<PathBuf, TrialError> {
    let path = Path::new(relative);
    let plain = !relative.is_empty()
        && path.components().all(
            |part| matches!(part, Component::Normal(name) if name != ".git" && name != ".recode"),
        );
    if !plain {
        return Err(TrialError::Study(format!(
            "`{relative}` must be a path inside the project"
        )));
    }
    let full = root.join(path);
    // A link could lead a restore outside the project.
    let mut walked = root.to_path_buf();
    for part in path.components() {
        walked.push(part);
        if fs::symlink_metadata(&walked).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(TrialError::Study(format!(
                "`{relative}` goes through a link"
            )));
        }
    }
    Ok(full)
}

fn hash(path: &Path) -> Result<String, TrialError> {
    match fs::read(path) {
        Ok(bytes) => Ok(hex::encode(Sha256::digest(bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok("missing".into()),
        Err(error) => Err(io(path)(error)),
    }
}

/// A study and where it is kept.
pub struct Lab {
    root: PathBuf,
    dir: PathBuf,
    pub study: Study,
}

impl Lab {
    pub fn folder(root: &Path, name: &str) -> Result<PathBuf, TrialError> {
        let plain = (1..=60).contains(&name.len())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !plain || name.starts_with('-') {
            return Err(TrialError::Study(format!(
                "`{name}` must be lowercase letters, digits and dashes"
            )));
        }
        Ok(root.join(".recode").join("experiments").join(name))
    }

    /// Checks the plan and writes the first record. Fails if the study exists.
    pub fn start(root: &Path, name: &str, mut plan: Plan) -> Result<Self, TrialError> {
        let dir = Self::folder(root, name)?;
        if dir.join("study.json").exists() {
            return Err(TrialError::Refused(format!(
                "a study named `{name}` exists; go on with it or choose another name"
            )));
        }
        let bad = |text: String| Err(TrialError::Study(text));
        if plan.goal.trim().is_empty() || plan.metric.command.trim().is_empty() {
            return bad("`goal` and `metric.command` are both needed".into());
        }
        if plan.files.is_empty() || plan.files.len() + plan.locked.len() > MAX_FILES {
            return bad(format!("name 1 to {MAX_FILES} files"));
        }
        if !(1..=12).contains(&plan.metric.repeats) || !(1..=200).contains(&plan.max_trials) {
            return bad("`repeats` is 1 to 12 and `max_trials` 1 to 200".into());
        }
        if !(0.0..1.0).contains(&plan.metric.least_effect) {
            return bad("`least_effect` is a share from 0 to 1, such as 0.02".into());
        }
        // Files the commands name are part of the measurement, so they are locked too.
        let commands = [&plan.metric.command, &plan.final_check];
        for word in commands
            .into_iter()
            .chain(&plan.guards)
            .flat_map(|command| command.split_whitespace())
        {
            let word = word.trim_matches(['"', '\'']).trim_start_matches("./");
            let known = plan
                .files
                .iter()
                .chain(&plan.locked)
                .any(|file| file == word);
            if !known && inside(root, word).is_ok_and(|path| path.is_file()) {
                plan.locked.push(word.to_string());
            }
        }
        let mut locked = BTreeMap::new();
        for file in &plan.locked {
            if plan.files.contains(file) {
                return bad(format!("`{file}` cannot be both changed and locked"));
            }
            let path = inside(root, file)?;
            if !path.is_file() {
                return bad(format!("locked file `{file}` does not exist"));
            }
            locked.insert(file.clone(), hash(&path)?);
        }
        for file in &plan.files {
            let path = inside(root, file)?;
            if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_FILE_BYTES || meta.is_dir()) {
                return bad(format!("`{file}` is a folder or larger than 4 MiB"));
            }
        }
        let study = Study {
            version: VERSION.into(),
            name: name.into(),
            plan,
            locked,
            trials: Vec::new(),
            finished: None,
        };
        Ok(Self {
            root: root.to_path_buf(),
            dir,
            study,
        })
    }

    pub fn open(root: &Path, name: &str) -> Result<Self, TrialError> {
        let dir = Self::folder(root, name)?;
        let path = dir.join("study.json");
        let text = fs::read_to_string(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                TrialError::Refused(format!("there is no study named `{name}`"))
            } else {
                io(&path)(error)
            }
        })?;
        let study: Study = serde_json::from_str(&text)
            .map_err(|error| TrialError::Study(format!("{}: {error}", path.display())))?;
        if study.version != VERSION || study.name != name {
            return Err(TrialError::Study(format!(
                "{} is not a {VERSION} record of `{name}`",
                path.display()
            )));
        }
        // The record is a file anyone could have changed, so its paths are checked again.
        for file in study.plan.files.iter().chain(study.locked.keys()) {
            inside(root, file)?;
        }
        Ok(Self {
            root: root.to_path_buf(),
            dir,
            study,
        })
    }

    /// The files that must not change have not changed.
    pub fn check_locked(&self) -> Result<(), TrialError> {
        for (file, known) in &self.study.locked {
            if hash(&inside(&self.root, file)?)? != *known {
                return Err(TrialError::Refused(format!(
                    "`{file}` is part of the measurement and has changed since the study began. Put it back, or start a new study"
                )));
            }
        }
        Ok(())
    }

    pub fn best(&self) -> Option<&Trial> {
        self.study
            .trials
            .iter()
            .rev()
            .find(|trial| matches!(trial.outcome, Outcome::Kept | Outcome::Baseline))
    }

    pub fn current(&self) -> Result<BTreeMap<String, String>, TrialError> {
        self.study
            .plan
            .files
            .iter()
            .map(|file| Ok((file.clone(), hash(&inside(&self.root, file)?)?)))
            .collect()
    }

    /// The files already tried in exactly this state.
    pub fn seen(&self, files: &BTreeMap<String, String>) -> Option<&Trial> {
        self.study.trials.iter().find(|trial| trial.files == *files)
    }

    fn snapshot(&self, which: &str) -> PathBuf {
        self.dir.join(which)
    }

    /// Copies the study's files to `first` or `best`.
    pub fn save_files(&self, which: &str) -> Result<(), TrialError> {
        let target = self.snapshot(which);
        for file in &self.study.plan.files {
            let (from, to) = (inside(&self.root, file)?, target.join(file));
            if from.is_file() {
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent).map_err(io(parent))?;
                }
                fs::copy(&from, &to).map_err(io(&from))?;
            } else if to.exists() {
                fs::remove_file(&to).map_err(io(&to))?;
            }
        }
        Ok(())
    }

    /// Puts the study's files back to `first` or `best`.
    pub fn restore_files(&self, which: &str) -> Result<(), TrialError> {
        let source = self.snapshot(which);
        for file in &self.study.plan.files {
            let (from, to) = (source.join(file), inside(&self.root, file)?);
            if from.is_file() {
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent).map_err(io(parent))?;
                }
                fs::copy(&from, &to).map_err(io(&to))?;
            } else if to.is_file() {
                // It did not exist in that state.
                fs::remove_file(&to).map_err(io(&to))?;
            }
        }
        Ok(())
    }

    /// Adds a trial and writes the record through a temporary file, so a crash leaves the old or
    /// the new one.
    pub fn record(&mut self, trial: Trial) -> Result<(), TrialError> {
        self.study.trials.push(trial);
        self.save()
    }

    pub fn save(&self) -> Result<(), TrialError> {
        fs::create_dir_all(&self.dir).map_err(io(&self.dir))?;
        let (path, temporary) = (self.dir.join("study.json"), self.dir.join("study.json.new"));
        let text = serde_json::to_string_pretty(&self.study)
            .map_err(|error| TrialError::Study(error.to_string()))?;
        let mut file = fs::File::create(&temporary).map_err(io(&temporary))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(io(&temporary))?;
        fs::rename(&temporary, &path).map_err(io(&path))
    }

    /// A short account: the best so far and every idea with what became of it.
    pub fn summary(&self) -> String {
        let plan = &self.study.plan;
        let unit = if plan.metric.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", plan.metric.unit)
        };
        let mut out = format!("Study `{}`: {}\n", self.study.name, plan.goal);
        let first = self.study.trials.first().map(|trial| median(&trial.values));
        if let (Some(best), Some(first)) = (self.best(), first) {
            let now = median(&best.values);
            out += &format!(
                "Best: trial {}, {}{unit}. Baseline: {}{unit} ({:+.1}%). {} better. {} of {} trials used.\n",
                best.number,
                tidy(now),
                tidy(first),
                (now - first) / first.abs().max(f64::MIN_POSITIVE) * 100.0,
                if plan.metric.better == Better::Lower {
                    "Lower is"
                } else {
                    "Higher is"
                },
                self.study.trials.len().saturating_sub(1),
                plan.max_trials
            );
        }
        for trial in &self.study.trials {
            let outcome = match trial.outcome {
                Outcome::Baseline => "baseline",
                Outcome::Kept => "kept",
                Outcome::Discarded => "discarded",
                Outcome::Broken => "broken",
            };
            let change = if trial.change.is_empty() {
                String::new()
            } else {
                format!("{} | ", trial.change)
            };
            out += &format!(
                "{}. {outcome}: {change}{} [{}]\n",
                trial.number, trial.hypothesis, trial.reason
            );
        }
        if let Some(finish) = &self.study.finished {
            out += &format!("Finished: {}\n", finish.reason);
        }
        out
    }
}

//! Offline comparison of explicitly prepared project fixtures.
//!
//! The manifest and measurements are operator-supplied, not authenticated. This command does
//! not run agents or verify the conditions under which their fixture directories were produced.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_agent::eval;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(unix)]
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(super) const INPUT_FORMAT: &str = "recode-fixture-comparison-input@v2";
pub(super) const REPORT_FORMAT: &str = "recode-fixture-comparison@v3";
pub(super) const MAX_MANIFEST_BYTES: usize = 128 * 1024;
pub(super) const MAX_REPORT_BYTES: usize = 256 * 1024;
const MAX_REPETITIONS: u32 = 5;
const MAX_TEXT_BYTES: usize = 256;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Subcommand)]
pub(super) enum Action {
    /// Create two fixture copies and a starter comparison manifest without running agents.
    Prepare {
        /// Project fixture case ID, as listed by --fixture-list.
        case: String,
        /// New comparison directory; its parent must already exist.
        #[arg(long)]
        directory: PathBuf,
        /// Name to use for the first agent in the manifest.
        #[arg(long, default_value = "First agent")]
        first_agent: String,
        /// Name to use for the second agent in the manifest.
        #[arg(long, default_value = "Second agent")]
        second_agent: String,
    },
    /// Record outcomes from a prepared comparison in a new manifest.
    Record {
        /// Existing manifest filename in the comparison directory.
        manifest: PathBuf,
        /// New manifest filename; an existing file is never overwritten.
        #[arg(long)]
        output: PathBuf,
        /// First run: completed, errored, interrupted, or not-run.
        #[arg(long)]
        first: String,
        /// Second run: completed, errored, interrupted, or not-run.
        #[arg(long)]
        second: String,
        #[command(flatten)]
        metrics: RecordMetricsArgs,
    },
    /// Regrade a planned two-agent comparison and report scored and unscored pairs.
    Compare {
        /// Project-relative JSON manifest, read without following links.
        manifest: PathBuf,
        /// Print a human-readable summary instead of JSON.
        #[arg(long)]
        text: bool,
    },
}

#[derive(clap::Args)]
pub(super) struct RecordMetricsArgs {
    /// First run's elapsed milliseconds, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    first_elapsed_ms: Option<String>,
    /// First run's input tokens, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    first_input_tokens: Option<String>,
    /// First run's output tokens, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    first_output_tokens: Option<String>,
    /// First run's cost in millionths of a US dollar, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    first_cost_micro_usd: Option<String>,
    /// Second run's elapsed milliseconds, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    second_elapsed_ms: Option<String>,
    /// Second run's input tokens, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    second_input_tokens: Option<String>,
    /// Second run's output tokens, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    second_output_tokens: Option<String>,
    /// Second run's cost in millionths of a US dollar, or unknown.
    #[arg(long, allow_hyphen_values = true)]
    second_cost_micro_usd: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    suite: String,
    cases: Vec<String>,
    repetitions: u32,
    arms: Vec<Arm>,
    runs: Vec<Run>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Arm {
    id: String,
    agent: String,
    version: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    guidance: Option<String>,
    tools: Option<String>,
    sandbox: Option<String>,
    budget: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Metrics {
    elapsed_ms: Option<u64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cost_micro_usd: Option<u64>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum RunState {
    Completed,
    Errored,
    Interrupted,
    NotRun,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Run {
    case: String,
    attempt: u32,
    arm: String,
    state: RunState,
    fixture_dir: Option<PathBuf>,
    #[serde(default)]
    metrics: Metrics,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Passed,
    Failed,
    Unscored,
}

fn safe_display_text(text: &str) -> bool {
    !text.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && recode_tape::redact::scan(&Value::String(text.to_owned())).is_empty()
}

fn safe_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES && safe_display_text(text)
}

#[cfg(unix)]
fn safe_path_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_PATH_BYTES && safe_display_text(text)
}

#[cfg(unix)]
fn displayable_executable() -> Option<String> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned))
        .filter(|text| super::shell_command_path_is_displayable(text))
}

fn validate(manifest: &Manifest) -> Result<()> {
    if manifest.format != INPUT_FORMAT || manifest.suite != eval::PROJECT_FORMAT {
        bail!("the comparison manifest has an unsupported format or fixture suite");
    }
    if manifest.arms.len() != 2
        || manifest.cases.is_empty()
        || manifest.cases.len() > 3
        || !(1..=MAX_REPETITIONS).contains(&manifest.repetitions)
    {
        bail!("the comparison needs two arms, one to three cases, and one to five repetitions");
    }
    let mut arms = BTreeSet::new();
    for arm in &manifest.arms {
        if arm.id.is_empty()
            || arm.id.len() > 48
            || !arm
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || !safe_text(&arm.id)
            || !safe_text(&arm.agent)
            || !arms.insert(arm.id.as_str())
        {
            bail!("comparison arm IDs must be distinct; IDs and agent descriptions must be safe");
        }
        for text in [
            &arm.version,
            &arm.provider,
            &arm.model,
            &arm.guidance,
            &arm.tools,
            &arm.sandbox,
            &arm.budget,
        ]
        .into_iter()
        .flatten()
        {
            if !safe_text(text) {
                bail!("comparison arm metadata is empty, unsafe, or too long");
            }
        }
    }
    let mut cases = BTreeSet::new();
    for case in &manifest.cases {
        if eval::project_fixture_prompt(case).is_err() || !cases.insert(case.as_str()) {
            bail!("comparison cases must be distinct fixtures in the selected suite");
        }
    }
    let max_runs = manifest.cases.len() * manifest.repetitions as usize * 2;
    if manifest.runs.len() > max_runs {
        bail!("the comparison has too many runs for its planned matrix");
    }
    let mut seen = BTreeSet::new();
    let mut roots = BTreeSet::new();
    for run in &manifest.runs {
        if !cases.contains(run.case.as_str())
            || !arms.contains(run.arm.as_str())
            || !(1..=manifest.repetitions).contains(&run.attempt)
            || !seen.insert((&run.case, run.attempt, &run.arm))
        {
            bail!("a comparison run is outside the planned matrix or appears more than once");
        }
        match (run.state, &run.fixture_dir) {
            (RunState::Completed, Some(path)) => {
                let Some(text) = path.to_str() else {
                    bail!("fixture directory paths must be UTF-8");
                };
                if text.trim().is_empty()
                    || text.len() > MAX_PATH_BYTES
                    || text.chars().any(char::is_control)
                {
                    bail!("a fixture directory path is empty, unsafe, or too long");
                }
                // Use canonical paths to detect reused or nested workspaces. The grader still
                // receives the original path and rejects a symlink at its root.
                if let Ok(root) = path.canonicalize() {
                    if roots
                        .iter()
                        .any(|other: &PathBuf| root.starts_with(other) || other.starts_with(&root))
                    {
                        bail!(
                            "each completed comparison run needs a distinct fixture directory with no overlapping paths"
                        );
                    }
                    roots.insert(root);
                }
            }
            (RunState::Completed, None) => bail!("a completed run needs a fixture directory"),
            (_, Some(_)) => bail!("only completed runs may name a fixture directory"),
            (_, None) => {}
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_manifest(path: &Path) -> Result<Manifest> {
    let root = std::env::current_dir().context("cannot locate the working directory")?;
    let directory = recode_ffi::open_directory(&root)
        .map_err(|_| anyhow::anyhow!("cannot open the working directory"))?;
    let file = recode_ffi::open_regular_beneath(&directory, path).map_err(|_| {
        anyhow::anyhow!(
            "the manifest must be a working-directory-relative regular file without links"
        )
    })?;
    let mut bytes = Vec::new();
    file.take((MAX_MANIFEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .context("cannot read the comparison manifest")?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        bail!("the comparison manifest exceeds 128 KiB");
    }
    // Do not include parser details: an invalid document may contain private text.
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid comparison manifest JSON"))
}

#[cfg(not(unix))]
fn read_manifest(_path: &Path) -> Result<Manifest> {
    bail!("offline fixture comparison is supported only on Unix")
}

#[cfg(unix)]
fn prepare(case: &str, directory: &Path, first_agent: &str, second_agent: &str) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let prompt = eval::project_fixture_prompt(case)
        .map_err(|_| anyhow::anyhow!("unknown project fixture"))?;
    if !safe_text(first_agent) || !safe_text(second_agent) {
        bail!("agent names are empty, unsafe, or too long");
    }
    let raw_path = directory
        .to_str()
        .context("comparison directory path must be UTF-8")?;
    if !safe_path_text(raw_path) {
        bail!("comparison directory path is empty, unsafe, or too long");
    }
    let name = directory
        .file_name()
        .context("comparison directory needs a new name")?;
    let parent = directory
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .context("cannot open the comparison directory parent")?;
    let destination = parent.join(name);
    let display_path = destination
        .to_str()
        .context("comparison directory path must be UTF-8")?;
    if !safe_path_text(display_path) {
        bail!("comparison directory path is empty, unsafe, or too long");
    }
    let empty_metrics = json!({
        "elapsed_ms":null, "input_tokens":null, "output_tokens":null, "cost_micro_usd":null
    });
    let manifest = json!({
        "format":INPUT_FORMAT, "suite":eval::PROJECT_FORMAT, "cases":[case], "repetitions":1,
        "arms":[{"id":"first","agent":first_agent}, {"id":"second","agent":second_agent}],
        "runs":[
            {"case":case,"attempt":1,"arm":"first","state":"not_run", "fixture_dir":null, "metrics":empty_metrics},
            {"case":case,"attempt":1,"arm":"second","state":"not_run", "fixture_dir":null, "metrics":empty_metrics}
        ]
    });
    if !recode_tape::redact::scan(&manifest).is_empty() {
        bail!("the starter manifest could not be safely prepared");
    }
    let parsed: Manifest = serde_json::from_value(manifest.clone())
        .context("cannot prepare the comparison manifest")?;
    validate(&parsed)?;
    let mut bytes =
        serde_json::to_vec_pretty(&manifest).context("cannot prepare the comparison manifest")?;
    bytes.push(b'\n');
    if bytes.len() > MAX_MANIFEST_BYTES {
        bail!("the starter manifest exceeds its size limit");
    }

    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(&destination).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow::anyhow!("comparison directory already exists; choose a new path")
        } else {
            anyhow::anyhow!("cannot create a new comparison directory")
        }
    })?;
    for name in ["first", "second"] {
        eval::create_project_fixture(case, &destination.join(name)).map_err(|_| {
            anyhow::anyhow!(
                "could not create a fixture; the new comparison directory may be incomplete"
            )
        })?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(destination.join("comparison.json"))
        .map_err(|_| {
            anyhow::anyhow!(
                "could not create the manifest; the new comparison directory may be incomplete"
            )
        })?;
    file.write_all(&bytes).map_err(|_| {
        anyhow::anyhow!(
            "could not write the manifest; the new comparison directory may be incomplete"
        )
    })?;

    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "Prepared comparison in: {display_path}")?;
    writeln!(
        stdout,
        "First workspace ({first_agent}): {display_path}/first"
    )?;
    writeln!(
        stdout,
        "Second workspace ({second_agent}): {display_path}/second"
    )?;
    writeln!(stdout, "Task: {prompt}")?;
    writeln!(
        stdout,
        "No agents or models were run. Run each agent in its own workspace."
    )?;
    writeln!(
        stdout,
        "After the runs, record their reported outcomes from the comparison directory. Use errored, interrupted, or not-run when appropriate."
    )?;
    if let Some(executable) = displayable_executable() {
        let executable = super::shell_quote(&executable);
        writeln!(
            stdout,
            "  {executable} evaluate record comparison.json --output ready.json --first completed --second completed"
        )?;
        writeln!(
            stdout,
            "Then compare: {executable} evaluate compare --text -- 'ready.json'"
        )?;
    } else {
        writeln!(
            stdout,
            "Use your executable to run evaluate record and evaluate compare with the manifest filenames."
        )?;
    }
    writeln!(
        stdout,
        "Measurements are optional and remain operator-supplied; see evaluate record --help for the flags."
    )?;
    stdout
        .flush()
        .context("cannot write the preparation summary")?;
    Ok(())
}

#[cfg(not(unix))]
fn prepare(_case: &str, _directory: &Path, _first_agent: &str, _second_agent: &str) -> Result<()> {
    bail!("offline fixture preparation is supported only on Unix")
}

#[cfg(unix)]
fn recorded_state(value: &str) -> Result<RunState> {
    match value {
        "completed" => Ok(RunState::Completed),
        "errored" => Ok(RunState::Errored),
        "interrupted" => Ok(RunState::Interrupted),
        "not-run" | "not_run" => Ok(RunState::NotRun),
        _ => bail!("run state must be completed, errored, interrupted, or not-run"),
    }
}

#[cfg(unix)]
fn reported_metric(value: Option<&str>) -> Result<Option<Option<u64>>> {
    match value {
        None => Ok(None),
        Some("unknown") => Ok(Some(None)),
        Some(number) if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) => {
            let value = number.parse::<u64>().map_err(|_| {
                anyhow::anyhow!(
                    "measurements must be whole numbers from 0 to 18446744073709551615, or unknown"
                )
            })?;
            Ok(Some(Some(value)))
        }
        _ => bail!("measurements must be whole numbers from 0 to 18446744073709551615, or unknown"),
    }
}

#[cfg(unix)]
struct MetricsUpdate {
    elapsed_ms: Option<Option<u64>>,
    input_tokens: Option<Option<u64>>,
    output_tokens: Option<Option<u64>>,
    cost_micro_usd: Option<Option<u64>>,
}

#[cfg(unix)]
impl MetricsUpdate {
    fn apply(&self, metrics: &mut Metrics) {
        if let Some(value) = self.elapsed_ms {
            metrics.elapsed_ms = value;
        }
        if let Some(value) = self.input_tokens {
            metrics.input_tokens = value;
        }
        if let Some(value) = self.output_tokens {
            metrics.output_tokens = value;
        }
        if let Some(value) = self.cost_micro_usd {
            metrics.cost_micro_usd = value;
        }
    }
}

#[cfg(unix)]
impl RecordMetricsArgs {
    fn updates(&self) -> Result<(MetricsUpdate, MetricsUpdate)> {
        let first = MetricsUpdate {
            elapsed_ms: reported_metric(self.first_elapsed_ms.as_deref())?,
            input_tokens: reported_metric(self.first_input_tokens.as_deref())?,
            output_tokens: reported_metric(self.first_output_tokens.as_deref())?,
            cost_micro_usd: reported_metric(self.first_cost_micro_usd.as_deref())?,
        };
        let second = MetricsUpdate {
            elapsed_ms: reported_metric(self.second_elapsed_ms.as_deref())?,
            input_tokens: reported_metric(self.second_input_tokens.as_deref())?,
            output_tokens: reported_metric(self.second_output_tokens.as_deref())?,
            cost_micro_usd: reported_metric(self.second_cost_micro_usd.as_deref())?,
        };
        Ok((first, second))
    }
}

#[cfg(unix)]
fn local_filename(path: &Path) -> Result<&str> {
    use std::path::Component;

    let mut components = path.components();
    let (Some(Component::Normal(name)), None) = (components.next(), components.next()) else {
        bail!("manifest paths must be filenames in the current directory");
    };
    if path.as_os_str() != name {
        bail!("manifest paths must be filenames in the current directory");
    }
    let text = name.to_str().context("manifest filenames must be UTF-8")?;
    if !safe_path_text(text) {
        bail!("manifest filename is empty, unsafe, or too long");
    }
    Ok(text)
}

#[cfg(unix)]
fn record(
    manifest_path: &Path,
    output_path: &Path,
    first: &str,
    second: &str,
    metrics: &RecordMetricsArgs,
) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    let first = recorded_state(first)?;
    let second = recorded_state(second)?;
    let (first_metrics, second_metrics) = metrics.updates()?;
    let manifest_name = local_filename(manifest_path)?;
    let output_name = local_filename(output_path)?;
    let mut manifest = read_manifest(Path::new(manifest_name))?;
    validate(&manifest)?;
    let [first_arm, second_arm] = manifest.arms.as_slice() else {
        bail!("record requires a prepared one-case comparison with first and second arms");
    };
    if manifest.cases.len() != 1
        || manifest.repetitions != 1
        || first_arm.id != "first"
        || second_arm.id != "second"
        || manifest.runs.len() != 2
    {
        bail!("record requires a prepared one-case comparison with first and second arms");
    }
    for run in &mut manifest.runs {
        if run
            .fixture_dir
            .as_deref()
            .is_some_and(|path| path != Path::new(&run.arm))
        {
            bail!("record requires the prepared first and second fixture directories");
        }
        let (state, updates) = if run.arm == "first" {
            (first, &first_metrics)
        } else {
            (second, &second_metrics)
        };
        if state == RunState::Completed {
            let metadata = fs::symlink_metadata(&run.arm).map_err(|_| {
                anyhow::anyhow!("a completed run's fixture directory is unavailable")
            })?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                bail!("a completed run's fixture directory is unavailable");
            }
            run.fixture_dir = Some(PathBuf::from(&run.arm));
        } else {
            run.fixture_dir = None;
        }
        run.state = state;
        updates.apply(&mut run.metrics);
    }
    validate(&manifest)?;
    let value = serde_json::to_value(&manifest).context("cannot prepare the recorded manifest")?;
    if !recode_tape::redact::scan(&value).is_empty() {
        bail!("the recorded manifest could not be safely prepared");
    }
    let mut bytes =
        serde_json::to_vec_pretty(&value).context("cannot prepare the recorded manifest")?;
    bytes.push(b'\n');
    if bytes.len() > MAX_MANIFEST_BYTES {
        bail!("the recorded manifest exceeds its size limit");
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output_name)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow::anyhow!("output manifest already exists; choose a new filename")
            } else {
                anyhow::anyhow!("cannot create the output manifest")
            }
        })?;
    file.write_all(&bytes)
        .map_err(|_| anyhow::anyhow!("could not write the new manifest; it may be incomplete"))?;

    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "Created manifest: {output_name}")?;
    writeln!(
        stdout,
        "Original manifest was not changed. No agents or models were run."
    )?;
    writeln!(stdout, "Measurements are operator-supplied and unverified.")?;
    if let Some(executable) = displayable_executable() {
        writeln!(
            stdout,
            "From this directory run: {} evaluate compare --text -- {}",
            super::shell_quote(&executable),
            super::shell_quote(output_name)
        )?;
    } else {
        writeln!(
            stdout,
            "Use your executable to run evaluate compare with --text and the new manifest filename."
        )?;
    }
    stdout
        .flush()
        .context("cannot write the recording summary")?;
    Ok(())
}

#[cfg(not(unix))]
fn record(
    _manifest_path: &Path,
    _output_path: &Path,
    _first: &str,
    _second: &str,
    _metrics: &RecordMetricsArgs,
) -> Result<()> {
    bail!("offline fixture recording is supported only on Unix")
}

fn score(run: Option<&Run>) -> (Outcome, &'static str, Metrics) {
    let Some(run) = run else {
        return (Outcome::Unscored, "missing_run", Metrics::default());
    };
    let metrics = run.metrics.clone();
    match run.state {
        RunState::Errored => (Outcome::Unscored, "run_errored", metrics),
        RunState::Interrupted => (Outcome::Unscored, "run_interrupted", metrics),
        RunState::NotRun => (Outcome::Unscored, "not_run", metrics),
        RunState::Completed => match run.fixture_dir.as_deref() {
            Some(path) => match eval::grade_project_fixture(&run.case, path) {
                Ok(true) => (Outcome::Passed, "fixture_matched", metrics),
                Ok(false) => (Outcome::Failed, "fixture_did_not_match", metrics),
                Err(_) => (Outcome::Unscored, "fixture_unavailable", metrics),
            },
            None => (Outcome::Unscored, "fixture_unavailable", metrics),
        },
    }
}

fn metric_difference(first: Option<u64>, second: Option<u64>, scored: bool) -> Option<Value> {
    if !scored {
        return None;
    }
    let (first, second) = (first?, second?);
    let direction = match first.cmp(&second) {
        std::cmp::Ordering::Less => "lower",
        std::cmp::Ordering::Equal => "equal",
        std::cmp::Ordering::Greater => "higher",
    };
    Some(json!({
        "first_vs_second": direction,
        "absolute_difference": first.abs_diff(second).to_string()
    }))
}

fn metric_differences(first: &Metrics, second: &Metrics, scored: bool) -> Value {
    json!({
        "elapsed_ms": metric_difference(first.elapsed_ms, second.elapsed_ms, scored),
        "input_tokens": metric_difference(first.input_tokens, second.input_tokens, scored),
        "output_tokens": metric_difference(first.output_tokens, second.output_tokens, scored),
        "cost_micro_usd": metric_difference(first.cost_micro_usd, second.cost_micro_usd, scored)
    })
}

fn compare(manifest: Manifest) -> Result<(Value, bool)> {
    validate(&manifest)?;
    let runs: BTreeMap<_, _> = manifest
        .runs
        .iter()
        .map(|run| ((run.case.as_str(), run.attempt, run.arm.as_str()), run))
        .collect();
    let mut pairs = Vec::new();
    let (mut both, mut first, mut second, mut neither, mut unscored) = (0, 0, 0, 0, 0);
    for case in &manifest.cases {
        for attempt in 1..=manifest.repetitions {
            let mut outcomes = Vec::new();
            let mut rows = Vec::new();
            let mut measurements = Vec::new();
            for arm in &manifest.arms {
                let (outcome, reason, metrics) = score(
                    runs.get(&(case.as_str(), attempt, arm.id.as_str()))
                        .copied(),
                );
                outcomes.push(outcome);
                measurements.push(metrics.clone());
                rows.push(
                    json!({"arm":arm.id,"outcome":outcome,"reason":reason,"metrics":metrics}),
                );
            }
            match (outcomes[0], outcomes[1]) {
                (Outcome::Passed, Outcome::Passed) => both += 1,
                (Outcome::Passed, Outcome::Failed) => first += 1,
                (Outcome::Failed, Outcome::Passed) => second += 1,
                (Outcome::Failed, Outcome::Failed) => neither += 1,
                _ => unscored += 1,
            }
            let scored = outcomes.iter().all(|outcome| *outcome != Outcome::Unscored);
            pairs.push(json!({
                "case":case,"attempt":attempt,"results":rows,
                "metric_differences":metric_differences(&measurements[0], &measurements[1], scored)
            }));
        }
    }
    let report = json!({
        "format":REPORT_FORMAT,"suite":eval::PROJECT_FORMAT,"grader_version":env!("CARGO_PKG_VERSION"),
        "cases":manifest.cases,"repetitions":manifest.repetitions,"arms":manifest.arms,
        "pairs":pairs,
        "summary":{"both_passed":both,"first_only":first,"second_only":second,
            "neither_passed":neither,"unscored":unscored},
        "notice":"Measurements and conditions are supplied by the operator. These small fixtures do not establish general agent quality or comparable execution conditions."
    });
    if !recode_tape::redact::scan(&report).is_empty() {
        bail!("the comparison report could not be safely redacted");
    }
    Ok((report, unscored == 0))
}

fn text_field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .context("cannot render comparison report")
}

fn text_count(value: &Value, key: &str) -> Result<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .context("cannot render comparison report")
}

fn text_outcome(row: &Value) -> Result<&'static str> {
    match text_field(row, "outcome")? {
        "passed" => Ok("passed"),
        "failed" => Ok("failed (fixture did not match)"),
        "unscored" => Ok(match text_field(row, "reason")? {
            "missing_run" => "unscored (missing run)",
            "run_errored" => "unscored (run errored)",
            "run_interrupted" => "unscored (run interrupted)",
            "not_run" => "unscored (not run)",
            "fixture_unavailable" => "unscored (fixture unavailable)",
            _ => "unscored (reason unavailable)",
        }),
        _ => bail!("cannot render comparison report"),
    }
}

fn text_metric(metrics: &Value, key: &str, unit: &str) -> Result<String> {
    let value = metrics
        .get(key)
        .context("cannot render comparison report")?;
    if value.is_null() {
        return Ok("unknown".into());
    }
    let amount = value.as_u64().context("cannot render comparison report")?;
    Ok(format!("{amount} {unit}"))
}

fn text_reported_metrics(row: &Value) -> Result<String> {
    let metrics = row
        .get("metrics")
        .context("cannot render comparison report")?;
    let label = if text_field(row, "outcome")? == "unscored" {
        "Reported (possibly partial)"
    } else {
        "Reported"
    };
    Ok(format!(
        "    {label}: time {}, input {}, output {}, cost {}\n",
        text_metric(metrics, "elapsed_ms", "ms")?,
        text_metric(metrics, "input_tokens", "tokens")?,
        text_metric(metrics, "output_tokens", "tokens")?,
        text_metric(metrics, "cost_micro_usd", "micro-USD")?,
    ))
}

fn text_difference(value: &Value, unit: &str) -> Result<String> {
    if value.is_null() {
        return Ok("unknown".into());
    }
    let direction = text_field(value, "first_vs_second")?;
    let amount = text_field(value, "absolute_difference")?;
    if amount.is_empty() || !amount.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("cannot render comparison report");
    }
    match direction {
        "equal" => Ok("equal".into()),
        "lower" => Ok(format!("first lower by {amount} {unit}")),
        "higher" => Ok(format!("first higher by {amount} {unit}")),
        _ => bail!("cannot render comparison report"),
    }
}

fn render_text(report: &Value) -> Result<String> {
    let arms = report
        .get("arms")
        .and_then(Value::as_array)
        .context("cannot render comparison report")?;
    let [first, second] = arms.as_slice() else {
        bail!("cannot render comparison report");
    };
    let mut text = format!(
        "Fixture comparison ({REPORT_FORMAT})\nFirst: {} ({})\nSecond: {} ({})\n",
        text_field(first, "id")?,
        text_field(first, "agent")?,
        text_field(second, "id")?,
        text_field(second, "agent")?,
    );
    let pairs = report
        .get("pairs")
        .and_then(Value::as_array)
        .context("cannot render comparison report")?;
    for pair in pairs {
        let rows = pair
            .get("results")
            .and_then(Value::as_array)
            .context("cannot render comparison report")?;
        let [first, second] = rows.as_slice() else {
            bail!("cannot render comparison report");
        };
        text.push_str(&format!(
            "\n{} - attempt {}\n",
            text_field(pair, "case")?,
            text_count(pair, "attempt")?,
        ));
        for row in [first, second] {
            text.push_str(&format!(
                "  {}: {}\n",
                text_field(row, "arm")?,
                text_outcome(row)?,
            ));
            text.push_str(&text_reported_metrics(row)?);
        }
        let differences = pair
            .get("metric_differences")
            .context("cannot render comparison report")?;
        for (name, label, unit) in [
            ("elapsed_ms", "Time", "ms"),
            ("input_tokens", "Input tokens", "tokens"),
            ("output_tokens", "Output tokens", "tokens"),
            ("cost_micro_usd", "Cost", "micro-USD"),
        ] {
            let difference = differences
                .get(name)
                .context("cannot render comparison report")?;
            text.push_str(&format!(
                "  {label}: {}\n",
                text_difference(difference, unit)?
            ));
        }
    }
    let summary = report
        .get("summary")
        .context("cannot render comparison report")?;
    text.push_str(&format!(
        "\nBoth passed: {}; Only first passed: {}; Only second passed: {}; Neither passed: {}; Unscored: {}\n",
        text_count(summary, "both_passed")?,
        text_count(summary, "first_only")?,
        text_count(summary, "second_only")?,
        text_count(summary, "neither_passed")?,
        text_count(summary, "unscored")?,
    ));
    text.push_str("Measurements and conditions are operator-supplied and unverified; differences do not establish a winner or general agent quality.");
    Ok(super::terminal_safe(&text))
}

pub(super) fn run(action: Action) -> Result<()> {
    let (manifest, text) = match action {
        Action::Prepare {
            case,
            directory,
            first_agent,
            second_agent,
        } => return prepare(&case, &directory, &first_agent, &second_agent),
        Action::Record {
            manifest,
            output,
            first,
            second,
            metrics,
        } => return record(&manifest, &output, &first, &second, &metrics),
        Action::Compare { manifest, text } => (manifest, text),
    };
    let (report, complete) = compare(read_manifest(&manifest)?)?;
    let text = if text {
        render_text(&report)?
    } else {
        super::json_terminal_safe(&serde_json::to_string_pretty(&report)?)
    };
    if text.len() > MAX_REPORT_BYTES {
        bail!("the comparison report exceeds 256 KiB");
    }
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{text}").context("cannot write the comparison report")?;
    stdout
        .flush()
        .context("cannot write the comparison report")?;
    if !complete {
        bail!("the comparison has unscored pairs; see the report");
    }
    Ok(())
}

//! A small, local, versioned comparison of one builder and the fixed swarm.
//!
//! # Limits
//! The default and project fixtures are small file-editing tasks; C is checked as exact text.
//! An optional VM suite compiles and runs three small C exercises using the configured trusted compiler.
//! Neither suite represents broad software engineering ability. VM tests are not secret from
//! malicious guest code. Both arms get the same model and per-attempt request limits, but
//! their prompts and roles differ. Providers can behave nondeterministically. Runs are sequential;
//! repeated attempts alternate which arm goes first. Temporary files are removed after the report
//! is assembled.

use crate::budget::{BudgetError, RunBudget, RunLimits, RunUsage};
use crate::swarm::{self, SwarmError, SwarmOptions, SwarmProviders};
use crate::{Agent, AgentProfile};
use recode_core::config::GateMode;
use recode_core::{Coded, Provider};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub const FORMAT: &str = "recode-eval@v2";
/// Version of the multi-file fixtures and their comparison report.
pub const PROJECT_FORMAT: &str = "recode-project-eval@v3";
/// Version of the behavioral C fixtures and their outcome classification.
pub const CODE_FORMAT: &str = "recode-code-eval@v4";
const CASES: [Case; 3] = [Case::Settings, Case::Summary, Case::Clamp];
const PROJECT_CASES: [Case; 3] = [Case::ProjectRename, Case::ProjectPort, Case::ProjectSummary];
const CODE_CASES: [Case; 3] = [Case::CClamp, Case::CFind, Case::CSaturate];
const MAX_FILES: usize = 32;
const MAX_DEPTH: usize = 8;
const MAX_BYTES: u64 = 256 * 1024;
// Verify that the guest compiler can run a program and propagate the harness success status.
const CODE_PREFLIGHT_COMMAND: &str = "printf 'int main(void){return sizeof(int)==4 ? 42 : 1;}\\n' > /tmp/smoke.c && command -v tcc >/dev/null || exit 126\ntcc -run /tmp/smoke.c\n[ \"$?\" -eq 42 ]";

#[derive(Clone, Copy)]
enum Case {
    Settings,
    Summary,
    Clamp,
    ProjectRename,
    ProjectPort,
    ProjectSummary,
    CClamp,
    CFind,
    CSaturate,
}

impl Case {
    fn is_project(self) -> bool {
        matches!(
            self,
            Self::ProjectRename | Self::ProjectPort | Self::ProjectSummary
        )
    }

    fn id(self) -> &'static str {
        match self {
            Self::Settings => "settings-port",
            Self::Summary => "csv-summary",
            Self::Clamp => "c-clamp-edit",
            Self::ProjectRename => "project-config-rename",
            Self::ProjectPort => "project-port-update",
            Self::ProjectSummary => "project-data-summary",
            Self::CClamp => "c-clamp-behavior",
            Self::CFind => "c-first-index",
            Self::CSaturate => "c-saturating-add",
        }
    }

    fn prompt(self) -> &'static str {
        match self {
            Self::Settings => {
                "In settings.json, change api.port from 8080 to 8443. Preserve all other values. Do not add or remove files."
            }
            Self::Summary => {
                "Read measurements.csv and create summary.json with exactly two numeric fields: count, the number of data rows, and sum, the sum of their values. Do not modify or remove measurements.csv or add other files."
            }
            Self::Clamp => {
                "Fix src/clamp.c so a value greater than high returns high. Change only the incorrect return statement; keep the rest of the file unchanged."
            }
            Self::ProjectRename => {
                "Rename the environment variable MAX_RETRIES to RETRY_LIMIT everywhere it is used in this project. Change only that exact name; similarly named variables and all other content must stay unchanged. Do not add or remove files."
            }
            Self::ProjectPort => {
                "Change the API port from 8080 to 8443 in the service configuration and its quickstart example. Preserve all other values and content. Do not add or remove files."
            }
            Self::ProjectSummary => {
                "Read the values in data/east.csv and data/west.csv. Create summary.json with exactly two numeric fields: count, the number of data rows in both files, and sum, the sum of their values. Leave all existing files unchanged and do not add other files."
            }
            Self::CClamp => {
                "Fix src/clamp.c: clamp a value to the inclusive interval [low, high]. Assume low <= high. Change only that file."
            }
            Self::CFind => {
                "Fix src/find.c: first_index returns the index of the first occurrence of value in the first n elements, or -1 if absent. Change only that file."
            }
            Self::CSaturate => {
                "Fix src/add.c: saturated_add returns a+b clamped to the range of a signed 32-bit int, without signed overflow. Assume int is 32 bits. Change only that file."
            }
        }
    }

    fn initial(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Settings => &[(
                "settings.json",
                "{\"api\":{\"host\":\"127.0.0.1\",\"port\":8080},\"debug\":false}\n",
            )],
            Self::Summary => &[(
                "measurements.csv",
                "name,value\nalpha,7\nbeta,-3\ngamma,11\n",
            )],
            Self::Clamp => &[(
                "src/clamp.c",
                "int clamp(int value, int low, int high) {\n    if (value < low) return low;\n    if (value > high) return low;\n    return value;\n}\n",
            )],
            Self::ProjectRename => &[
                (
                    "src/config.py",
                    "import os\n\ndef retry_limit():\n    return int(os.getenv(\"MAX_RETRIES\", \"3\"))\n",
                ),
                ("src/log.py", "LOG_LABEL = \"MAX_RETRIES_LOG\"\n"),
                (
                    "docs/config.md",
                    "# Retries\nSet MAX_RETRIES to limit retries.\n",
                ),
                ("examples/config.txt", "MAX_RETRIES=3\nTIMEOUT=10\n"),
            ],
            Self::ProjectPort => &[
                (
                    "config/server.json",
                    "{\"api\":{\"host\":\"127.0.0.1\",\"port\":8080},\"debug\":false}\n",
                ),
                (
                    "docs/quickstart.md",
                    "# Quickstart\nOpen http://127.0.0.1:8080/health\n",
                ),
                (
                    "src/client.py",
                    "def api_url(config):\n    return f\"http://{config['api']['host']}:{config['api']['port']}\"\n",
                ),
            ],
            Self::ProjectSummary => &[
                ("data/east.csv", "name,value\nalpha,7\nbeta,-3\n"),
                ("data/west.csv", "name,value\ngamma,11\ndelta,5\n"),
                (
                    "data/notes.txt",
                    "The archive has 99 old rows; do not include it.\n",
                ),
            ],
            Self::CClamp => &[(
                "src/clamp.c",
                "int clamp(int value, int low, int high) {\n    if (value < low) return low;\n    if (value > high) return low;\n    return value;\n}\n",
            )],
            Self::CFind => &[(
                "src/find.c",
                "int first_index(const int *a, unsigned n, int value) {\n    int found = -1;\n    for (unsigned i = 0; i < n; i++) if (a[i] == value) found = (int)i;\n    return found;\n}\n",
            )],
            Self::CSaturate => &[(
                "src/add.c",
                "int saturated_add(int a, int b) { return a + b; }\n",
            )],
        }
    }

    fn expected(self) -> Vec<(&'static str, Expected)> {
        match self {
            Self::Settings => vec![("settings.json", Expected::Configuration)],
            Self::Summary => vec![
                (
                    "measurements.csv",
                    Expected::Text("name,value\nalpha,7\nbeta,-3\ngamma,11\n"),
                ),
                ("summary.json", Expected::Summary { count: 3, sum: 15 }),
            ],
            Self::Clamp => vec![(
                "src/clamp.c",
                Expected::Text(
                    "int clamp(int value, int low, int high) {\n    if (value < low) return low;\n    if (value > high) return high;\n    return value;\n}\n",
                ),
            )],
            Self::ProjectRename => vec![
                (
                    "src/config.py",
                    Expected::Text(
                        "import os\n\ndef retry_limit():\n    return int(os.getenv(\"RETRY_LIMIT\", \"3\"))\n",
                    ),
                ),
                (
                    "src/log.py",
                    Expected::Text("LOG_LABEL = \"MAX_RETRIES_LOG\"\n"),
                ),
                (
                    "docs/config.md",
                    Expected::Text("# Retries\nSet RETRY_LIMIT to limit retries.\n"),
                ),
                (
                    "examples/config.txt",
                    Expected::Text("RETRY_LIMIT=3\nTIMEOUT=10\n"),
                ),
            ],
            Self::ProjectPort => vec![
                ("config/server.json", Expected::Configuration),
                (
                    "docs/quickstart.md",
                    Expected::Text("# Quickstart\nOpen http://127.0.0.1:8443/health\n"),
                ),
                (
                    "src/client.py",
                    Expected::Text(
                        "def api_url(config):\n    return f\"http://{config['api']['host']}:{config['api']['port']}\"\n",
                    ),
                ),
            ],
            Self::ProjectSummary => vec![
                (
                    "data/east.csv",
                    Expected::Text("name,value\nalpha,7\nbeta,-3\n"),
                ),
                (
                    "data/west.csv",
                    Expected::Text("name,value\ngamma,11\ndelta,5\n"),
                ),
                (
                    "data/notes.txt",
                    Expected::Text("The archive has 99 old rows; do not include it.\n"),
                ),
                ("summary.json", Expected::Summary { count: 4, sum: 20 }),
            ],
            Self::CClamp | Self::CFind | Self::CSaturate => vec![],
        }
    }
}

enum Expected {
    Text(&'static str),
    Configuration,
    Summary { count: i64, sum: i64 },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureConfiguration {
    api: FixtureApi,
    debug: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureApi {
    host: String,
    port: Box<RawValue>,
}

fn matches_fixture_configuration(contents: &[u8]) -> bool {
    serde_json::from_slice::<FixtureConfiguration>(contents).is_ok_and(|config| {
        config.api.host == "127.0.0.1"
            && number_equals_integer(config.api.port.get(), 8443)
            && !config.debug
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NumericSummary {
    count: Box<RawValue>,
    sum: Box<RawValue>,
}

// Compare JSON number spellings exactly, without rounding through a binary float. Each raw value
// has already passed serde_json's syntax check. The fixture file size bounds this work.
fn number_equals_integer(raw: &str, expected: i64) -> bool {
    let (negative, value) = match raw.strip_prefix('-') {
        Some(value) => (true, value),
        None => (false, raw),
    };
    let (mantissa, exponent) = match value.find(['e', 'E']) {
        Some(index) => match value[index + 1..].parse::<i64>() {
            Ok(exponent) => (&value[..index], exponent),
            Err(_) => return false,
        },
        None => (value, 0),
    };
    let fractional_digits = mantissa
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    let mut digits = String::with_capacity(mantissa.len());
    for byte in mantissa.bytes() {
        if byte.is_ascii_digit() {
            digits.push(char::from(byte));
        } else if byte != b'.' {
            return false;
        }
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return expected == 0;
    }
    if negative != expected.is_negative() {
        return false;
    }
    let coefficient = digits.trim_end_matches('0');
    let trailing = digits.len() - coefficient.len();
    let Some(scale) = exponent
        .checked_sub(fractional_digits as i64)
        .and_then(|number| number.checked_add(trailing as i64))
    else {
        return false;
    };
    let target = expected.unsigned_abs().to_string();
    let target_coefficient = target.trim_end_matches('0');
    coefficient == target_coefficient && scale == (target.len() - target_coefficient.len()) as i64
}

// `serde_json::Value` normally keeps the last of any duplicate object keys. A config with
// ambiguous duplicate keys must not pass a fixture that requires the other values unchanged.
pub(crate) struct UniqueJson(pub(crate) Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = UniqueJson;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("JSON with unique object keys")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Bool(value)))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::from(value)))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::from(value)))
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(value)
                    .map(|number| UniqueJson(Value::Number(number)))
                    .ok_or_else(|| E::custom("non-finite number"))
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(value.to_owned())))
            }
            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(value)))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(UniqueJson(value)) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(UniqueJson(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, UniqueJson(value))) =
                    object.next_entry::<String, UniqueJson>()?
                {
                    if values.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate object key"));
                    }
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(UniqueVisitor)
    }
}

/// Per-comparison settings. The total limits are split evenly between attempts in advance.
pub struct EvalOptions {
    pub model: String,
    /// Number of attempts per task and arm, between 1 and 5.
    pub attempts: u32,
    /// Maximum calls for the entire evaluation, split evenly across task/arm/attempts.
    pub max_requests: u32,
    pub output_per_request: u32,
    /// Maximum requested output for the entire evaluation, split evenly if supplied.
    pub max_requested_output: Option<u64>,
    /// Run multi-file project fixtures rather than the default file-editing fixtures.
    pub project_suite: bool,
    /// Run the compiled-C suite in this explicit VM instead of the text suite.
    pub code_vm: Option<Arc<recode_tools::VmConfig>>,
    /// Each run's spend ceiling in micro-dollars, from `limits.max_cost_micro_usd`.
    pub spend_limit: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum EvalError {
    #[error("evaluation needs 1 to 5 attempts and at least 4 requests per task and arm")]
    InvalidLimits,
    #[error("cannot create or clean the private evaluation workspace: {0}")]
    Workspace(#[from] std::io::Error),
    #[error(transparent)]
    Budget(#[from] BudgetError),
    #[error("the model name contains credential-like text")]
    Model,
    #[error("the compiled-code evaluation VM or compiler preflight failed")]
    Infrastructure,
    #[error("the project and VM evaluation suites cannot be combined")]
    InvalidSuite,
}

/// Errors from preparing or grading an explicitly selected project fixture.
#[derive(Debug, thiserror::Error)]
pub enum FixtureError {
    #[error("unknown project fixture")]
    Unknown,
    #[error(
        "cannot create the new fixture directory; it may already exist or be partially created: {0}"
    )]
    Create(#[source] std::io::Error),
    #[error("cannot read the fixture directory: {0}")]
    Read(#[source] std::io::Error),
    #[error("the fixture root must be a directory, not a symlink")]
    NotDirectory,
}

impl Coded for FixtureError {
    fn code(&self) -> &'static str {
        match self {
            Self::Unknown => "fixture_unknown",
            Self::Create(_) => "fixture_create",
            Self::Read(_) => "fixture_read",
            Self::NotDirectory => "fixture_root",
        }
    }
}

fn project_case(id: &str) -> Result<Case, FixtureError> {
    PROJECT_CASES
        .into_iter()
        .find(|case| case.id() == id)
        .ok_or(FixtureError::Unknown)
}

/// The project fixture IDs and their exact task prompts, in evaluation order.
pub fn project_fixtures() -> impl Iterator<Item = (&'static str, &'static str)> {
    PROJECT_CASES
        .into_iter()
        .map(|case| (case.id(), case.prompt()))
}

/// The task to give an agent for a versioned project fixture.
pub fn project_fixture_prompt(id: &str) -> Result<&'static str, FixtureError> {
    Ok(project_case(id)?.prompt())
}

/// Create the selected project fixture in a new directory; never overwrite an existing root.
/// A failure after creation can leave a partially populated directory for the caller to inspect.
pub fn create_project_fixture(id: &str, root: &Path) -> Result<(), FixtureError> {
    create_fixture(project_case(id)?, root).map_err(FixtureError::Create)
}

/// Grade project content with the same checks as `recode-project-eval@v3`. A root `.git`
/// directory is ignored to support external agents that require Git. Observed non-singly linked
/// files make the grade unavailable, as do hosts that cannot check link counts. Path checks do not
/// protect against concurrent changes by another process.
pub fn grade_project_fixture(id: &str, root: &Path) -> Result<bool, FixtureError> {
    let case = project_case(id)?;
    let metadata = fs::symlink_metadata(root).map_err(FixtureError::Read)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(FixtureError::NotDirectory);
    }
    grade_with_git(case, root, true).map_err(FixtureError::Read)
}

impl Coded for EvalError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidLimits => "eval_limits",
            Self::Workspace(_) => "eval_workspace",
            Self::Budget(error) => error.code(),
            Self::Model => "eval_model",
            Self::Infrastructure => "eval_infrastructure",
            Self::InvalidSuite => "eval_suite",
        }
    }
}

/// A machine-readable report; it contains no fixture outputs or model messages.
#[derive(Serialize)]
pub struct EvalReport {
    pub format: &'static str,
    pub model: String,
    pub provider: &'static str,
    pub limits_per_attempt: EvalLimits,
    pub attempts: Vec<EvalAttempt>,
}

/// Results paired by fixture and attempt. Errors or missing arms remain unscored.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PairedSummary {
    pub both_passed: usize,
    pub single_only: usize,
    pub swarm_only: usize,
    pub neither_passed: usize,
    pub unscored: usize,
}

impl EvalReport {
    /// Summarize one single/swarm result per case and attempt. Missing, errored, duplicated,
    /// or unrecognized arms leave the pair unscored; the summary does not authenticate results.
    pub fn paired_summary(&self) -> PairedSummary {
        #[derive(Default)]
        struct Pair {
            single: Option<EvalOutcome>,
            swarm: Option<EvalOutcome>,
            ambiguous: bool,
        }

        let mut pairs = BTreeMap::new();
        for result in &self.attempts {
            let pair = pairs
                .entry((result.case, result.attempt))
                .or_insert_with(Pair::default);
            let arm = match result.arm {
                "single" => &mut pair.single,
                "swarm" => &mut pair.swarm,
                _ => {
                    pair.ambiguous = true;
                    continue;
                }
            };
            if arm.replace(result.outcome).is_some() {
                pair.ambiguous = true;
            }
        }
        let mut summary = PairedSummary::default();
        for pair in pairs.into_values() {
            if pair.ambiguous {
                summary.unscored += 1;
                continue;
            }
            match (pair.single, pair.swarm) {
                (Some(EvalOutcome::Passed), Some(EvalOutcome::Passed)) => summary.both_passed += 1,
                (Some(EvalOutcome::Passed), Some(EvalOutcome::Failed)) => summary.single_only += 1,
                (Some(EvalOutcome::Failed), Some(EvalOutcome::Passed)) => summary.swarm_only += 1,
                (Some(EvalOutcome::Failed), Some(EvalOutcome::Failed)) => {
                    summary.neither_passed += 1
                }
                _ => summary.unscored += 1,
            }
        }
        summary
    }
}

#[derive(Serialize)]
pub struct EvalLimits {
    pub max_requests: u32,
    pub output_per_request: u32,
    pub max_requested_output: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalOutcome {
    Passed,
    Failed,
    Errored,
}

#[derive(Serialize)]
pub struct EvalAttempt {
    pub case: &'static str,
    pub arm: &'static str,
    pub attempt: u32,
    pub outcome: EvalOutcome,
    /// A fixed diagnostic or a stable error code, never model output.
    pub detail: Option<String>,
    pub elapsed_ms: u64,
    pub usage: RunUsage,
    /// Provider charges are not reliably available to this evaluator.
    pub cost_micro_usd: Option<u64>,
}

/// Run each fixture with a single builder and with the swarm on independent private copies.
pub async fn run(
    provider: Arc<dyn Provider>,
    options: EvalOptions,
    mut update: impl FnMut(&str, &str, u32),
) -> Result<EvalReport, EvalError> {
    if !(1..=5).contains(&options.attempts) {
        return Err(EvalError::InvalidLimits);
    }
    if options.project_suite && options.code_vm.is_some() {
        return Err(EvalError::InvalidSuite);
    }
    if crate::require_clean(&Value::String(options.model.clone())).is_err() {
        return Err(EvalError::Model);
    }
    let cases = if options.code_vm.is_some() {
        CODE_CASES
    } else if options.project_suite {
        PROJECT_CASES
    } else {
        CASES
    };
    let trials = cases.len() as u32 * 2 * options.attempts;
    let requests = options.max_requests / trials;
    let output = options
        .max_requested_output
        .map(|value| value / u64::from(trials));
    if requests < 4 || output == Some(0) {
        return Err(EvalError::InvalidLimits);
    }
    let limits = RunLimits {
        max_requests: requests,
        output_per_request: options.output_per_request,
        max_requested_output: output,
    };
    // Validate before creating any workspaces or sending any requests.
    RunBudget::new(limits)?.with_spend_limit(options.spend_limit)?;
    let temp = recode_tools::private_tempdir("recode-eval-", None)?;
    let parent = temp.path().to_path_buf();
    if let Some(vm) = &options.code_vm {
        let vm = vm.clone();
        let root = parent.clone();
        let preflight = tokio::task::spawn_blocking(move || {
            recode_tools::run_vm_check(&vm, &root, CODE_PREFLIGHT_COMMAND, 120_000)
        })
        .await
        .map_err(|_| EvalError::Infrastructure)?;
        if preflight.is_error {
            return Err(EvalError::Infrastructure);
        }
    }
    let mut results = Vec::new();
    for case in cases {
        for attempt in 1..=options.attempts {
            let arms = if attempt % 2 == 0 {
                ["swarm", "single"]
            } else {
                ["single", "swarm"]
            };
            for arm in arms {
                update(case.id(), arm, attempt);
                let source = parent.join(format!("{}-{attempt}-{arm}", case.id()));
                let started = Instant::now();
                let budget =
                    Arc::new(RunBudget::new(limits)?.with_spend_limit(options.spend_limit)?);
                let execution = async {
                    create_fixture(case, &source).map_err(|_| "fixture_setup".to_string())?;
                    let project = if arm == "single" {
                        let mut agent =
                            Agent::new(provider.clone(), &options.model, &source, &parent)
                                .map_err(|error| error.code().to_string())?;
                        agent.profile = AgentProfile::Builder;
                        agent.set_budget(budget.clone());
                        agent
                            .turn(case.prompt(), |_| {})
                            .await
                            .map_err(|error| error.code().to_string())?;
                        source.clone()
                    } else {
                        let swarm_options = SwarmOptions {
                            project: source.clone(),
                            home: parent.clone(),
                            workspace_parent: parent.clone(),
                            model: options.model.clone(),
                            gate_mode: GateMode::Free,
                            store: None,
                            dirs: None,
                            check: None,
                            budget: Some(budget.clone()),
                            review_repair: false,
                            local_workers: false,
                            cancel: None,
                        };
                        let report = swarm::run(
                            swarm_options,
                            SwarmProviders::single(provider.clone()),
                            case.prompt(),
                            |_| {},
                        )
                        .await
                        .map_err(|error| match error {
                            SwarmError::Role { source, .. } => source.code().to_string(),
                            other => other.code().to_string(),
                        })?;
                        report.workspace.join("work")
                    };
                    if let Some(vm) = &options.code_vm {
                        let vm = vm.clone();
                        tokio::task::spawn_blocking(move || grade_code(case, &project, &vm))
                            .await
                            .map_err(|_| "vm_worker".to_string())?
                    } else {
                        grade(case, &project).map_err(|_| "fixture_read".to_string())
                    }
                }
                .await;
                let (outcome, detail) = match execution {
                    Ok(true) => (EvalOutcome::Passed, None),
                    Ok(false) => (
                        EvalOutcome::Failed,
                        Some("fixture result did not match".into()),
                    ),
                    Err(code) => (EvalOutcome::Errored, Some(code)),
                };
                let usage = budget.usage()?;
                let cost_micro_usd = usage.spent_micro_usd;
                results.push(EvalAttempt {
                    case: case.id(),
                    arm,
                    attempt,
                    outcome,
                    detail,
                    elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    usage,
                    cost_micro_usd,
                });
            }
        }
    }
    let report = EvalReport {
        format: if options.code_vm.is_some() {
            CODE_FORMAT
        } else if options.project_suite {
            PROJECT_FORMAT
        } else {
            FORMAT
        },
        model: options.model,
        provider: provider.family(),
        limits_per_attempt: EvalLimits {
            max_requests: limits.max_requests,
            output_per_request: limits.output_per_request,
            max_requested_output: limits.max_requested_output,
        },
        attempts: results,
    };
    temp.close()?;
    Ok(report)
}

fn grade_code(case: Case, root: &Path, vm: &recode_tools::VmConfig) -> Result<bool, String> {
    let mut files = BTreeMap::new();
    let mut entries = 0;
    if !collect(
        root,
        root,
        0,
        &mut entries,
        &mut files,
        CollectOptions {
            ignore_root_git: false,
            require_singly_linked: false,
        },
    )
    .map_err(|_| "fixture_read".to_string())?
    {
        return Ok(false);
    }
    let expected = case.initial();
    if files.len() != expected.len() || expected.iter().any(|(name, _)| !files.contains_key(*name))
    {
        return Ok(false);
    }
    let command = code_check_command(case).ok_or_else(|| "invalid_code_fixture".to_string())?;
    let result = recode_tools::run_vm_check(vm, root, &command, 120_000);
    grade_code_exit(result.data.get("exit_code").and_then(Value::as_i64))
}

fn code_check_command(case: Case) -> Option<String> {
    let code = code_test(case)?;
    // The harness returns 42 after its checks; an ordinary zero exit can occur early.
    Some(format!(
        "cat > /tmp/recode-test.c <<'RECODE_TEST_EOF' || exit 126\n{code}\nRECODE_TEST_EOF\ncommand -v tcc >/dev/null || exit 126\ntcc -I/work -run /tmp/recode-test.c\nrecode_test_exit=$?\ncase \"$recode_test_exit\" in 42) exit 0 ;; 0) exit 1 ;; *) exit \"$recode_test_exit\" ;; esac"
    ))
}

fn code_test(case: Case) -> Option<&'static str> {
    match case {
        Case::CClamp => Some(
            r#"#include "src/clamp.c"
int main(void) {
    int lo = -2147483647 - 1, hi = 2147483647;
    int cases[][4] = {
        {lo, lo, hi, lo}, {hi, lo, hi, hi},
        {lo, -5, -2, -5}, {hi, -5, -2, -2}, {-2, -5, -2, -2},
        {3, 3, 3, 3}, {lo, 3, 3, 3}, {hi, 3, 3, 3},
        {0, -1, 1, 0}, {-1, -1, 1, -1}, {1, -1, 1, 1},
        {-2, -1, 1, -1}, {2, -1, 1, 1}
    };
    unsigned count = sizeof(cases) / sizeof(cases[0]);
    for (unsigned i = 0; i < count; i++)
        if (clamp(cases[i][0], cases[i][1], cases[i][2]) != cases[i][3]) return 1;
    return 42;
}"#,
        ),
        Case::CFind => Some(
            r#"#include "src/find.c"
int main(void) {
    int lo = -2147483647 - 1, hi = 2147483647;
    int a[] = {4, 7, 4, -2};
    int b[] = {9, 4, 7, 4, 4};
    int c[] = {0, lo, hi, 0, lo};
    if (!(first_index(a, 4, 4) == 0 && first_index(a, 4, 7) == 1 &&
          first_index(a, 4, -2) == 3 && first_index(a, 4, 3) == -1 &&
          first_index(a, 0, 4) == -1 && first_index(b, 1, 4) == -1 &&
          first_index(b, 2, 4) == 1 && first_index(b, 5, 4) == 1 &&
          first_index(b, 5, 7) == 2 && first_index(c, 5, lo) == 1 &&
          first_index(c, 5, hi) == 2 && first_index(c, 5, 0) == 0)) return 1;
    return 42;
}"#,
        ),
        Case::CSaturate => Some(
            r#"#include "src/add.c"
int main(void) {
    int lo = -2147483647 - 1, hi = 2147483647;
    int values[] = {lo, lo + 1, -1000000000, -1, 0, 1, 1000000000, hi - 1, hi};
    unsigned count = sizeof(values) / sizeof(values[0]);
    for (unsigned i = 0; i < count; i++) {
        for (unsigned j = 0; j < count; j++) {
            long long exact = (long long)values[i] + (long long)values[j];
            int expected = exact > hi ? hi : exact < lo ? lo : (int)exact;
            if (saturated_add(values[i], values[j]) != expected) return 1;
        }
    }
    return 42;
}"#,
        ),
        _ => None,
    }
}

fn grade_code_exit(exit: Option<i64>) -> Result<bool, String> {
    match exit {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err("vm_check_unknown".into()),
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;

    #[test]
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn c_candidates_that_exit_zero_before_the_tests_finish_do_not_pass() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let fixtures = [
            (
                Case::CClamp,
                "clamp.c",
                "void exit(int); int clamp(int a,int b,int c){(void)a;(void)b;(void)c;exit(0);return 0;}",
            ),
            (
                Case::CFind,
                "find.c",
                "void exit(int); int first_index(const int*a,unsigned n,int v){(void)a;(void)n;(void)v;exit(0);return 0;}",
            ),
            (
                Case::CSaturate,
                "add.c",
                "void exit(int); int saturated_add(int a,int b){(void)a;(void)b;exit(0);return 0;}",
            ),
        ];
        for (case, filename, source) in fixtures {
            let temp = tempfile::tempdir().unwrap();
            fs::create_dir(temp.path().join("src")).unwrap();
            fs::create_dir(temp.path().join("bin")).unwrap();
            fs::write(temp.path().join("src").join(filename), source).unwrap();
            fs::write(temp.path().join("test.c"), code_test(case).unwrap()).unwrap();
            let compiled = Command::new("cc")
                .args([
                    "-std=c11", "-O0", "-Wall", "-Wextra", "-Werror", "test.c", "-o", "test",
                ])
                .current_dir(temp.path())
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "{}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            let tcc = temp.path().join("bin/tcc");
            fs::write(&tcc, "#!/bin/sh\nexec \"$RECODE_TEST_BINARY\"\n").unwrap();
            fs::set_permissions(&tcc, fs::Permissions::from_mode(0o755)).unwrap();
            let generated = temp.path().join("generated-test.c");
            let quoted = format!("'{}'", generated.to_string_lossy().replace('\'', "'\\''"));
            let command = code_check_command(case)
                .unwrap()
                .replace("/tmp/recode-test.c", &quoted);
            let output = Command::new("/bin/sh")
                .args(["-c", &command])
                .current_dir(temp.path())
                .env_clear()
                .env(
                    "PATH",
                    format!("{}:/usr/bin:/bin", temp.path().join("bin").display()),
                )
                .env("RECODE_TEST_BINARY", temp.path().join("test"))
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{}", case.id());
        }
    }

    #[test]
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn expanded_c_harnesses_accept_correct_code_and_catch_missed_edges() {
        use std::process::Command;

        let fixtures = [
            (
                Case::CClamp,
                "clamp.c",
                "int clamp(int v,int lo,int hi){return v<lo?lo:v>hi?hi:v;}",
                "int clamp(int v,int lo,int hi){if(lo==hi)return v;return v<lo?lo:v>hi?hi:v;}",
            ),
            (
                Case::CFind,
                "find.c",
                "int first_index(const int*a,unsigned n,int v){for(unsigned i=0;i<n;i++)if(a[i]==v)return (int)i;return -1;}",
                "int first_index(const int*a,unsigned n,int v){int found=-1;for(unsigned i=0;i<n;i++)if(a[i]==v && found!=0)found=(int)i;return found;}",
            ),
            (
                Case::CSaturate,
                "add.c",
                "int saturated_add(int a,int b){int hi=2147483647,lo=-2147483647-1;if(b>0&&a>hi-b)return hi;if(b<0&&a<lo-b)return lo;return a+b;}",
                "int saturated_add(int a,int b){int hi=2147483647,lo=-2147483647-1;if(b==lo)return lo;if(b>0&&a>hi-b)return hi;if(b<0&&a<lo-b)return lo;return a+b;}",
            ),
        ];
        for (case, filename, correct, wrong) in fixtures {
            let temp = tempfile::tempdir().unwrap();
            fs::create_dir(temp.path().join("src")).unwrap();
            fs::write(temp.path().join("test.c"), code_test(case).unwrap()).unwrap();
            for (source, expected) in [(correct, true), (wrong, false)] {
                fs::write(temp.path().join("src").join(filename), source).unwrap();
                let compiled = Command::new("cc")
                    .args([
                        "-std=c11", "-O0", "-Wall", "-Wextra", "-Werror", "test.c", "-o", "test",
                    ])
                    .current_dir(temp.path())
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .output()
                    .unwrap();
                assert!(
                    compiled.status.success(),
                    "{}: {}",
                    case.id(),
                    String::from_utf8_lossy(&compiled.stderr)
                );
                let status = Command::new(temp.path().join("test"))
                    .current_dir(temp.path())
                    .env_clear()
                    .status()
                    .unwrap();
                assert_eq!(
                    status.code(),
                    Some(if expected { 42 } else { 1 }),
                    "{}",
                    case.id()
                );
            }
        }
    }

    #[test]
    fn paired_results_keep_errors_and_missing_arms_unscored() {
        let budget = RunBudget::new(RunLimits {
            max_requests: 1,
            output_per_request: 1,
            max_requested_output: None,
        })
        .unwrap();
        let row = |case, arm, outcome| EvalAttempt {
            case,
            arm,
            attempt: 1,
            outcome,
            detail: None,
            elapsed_ms: 0,
            usage: budget.usage().unwrap(),
            cost_micro_usd: None,
        };
        let report = EvalReport {
            format: FORMAT,
            model: "mock".into(),
            provider: "mock",
            limits_per_attempt: EvalLimits {
                max_requests: 1,
                output_per_request: 1,
                max_requested_output: None,
            },
            attempts: vec![
                row("a", "single", EvalOutcome::Passed),
                row("a", "swarm", EvalOutcome::Passed),
                row("b", "single", EvalOutcome::Passed),
                row("b", "swarm", EvalOutcome::Failed),
                row("c", "single", EvalOutcome::Failed),
                row("c", "swarm", EvalOutcome::Passed),
                row("d", "single", EvalOutcome::Failed),
                row("d", "swarm", EvalOutcome::Failed),
                row("e", "single", EvalOutcome::Errored),
                row("e", "swarm", EvalOutcome::Passed),
                row("f", "single", EvalOutcome::Passed),
            ],
        };
        assert_eq!(
            report.paired_summary(),
            PairedSummary {
                both_passed: 1,
                single_only: 1,
                swarm_only: 1,
                neither_passed: 1,
                unscored: 2,
            }
        );
    }

    #[test]
    fn paired_results_keep_duplicate_and_unrecognized_arms_unscored() {
        let budget = RunBudget::new(RunLimits {
            max_requests: 1,
            output_per_request: 1,
            max_requested_output: None,
        })
        .unwrap();
        let row = |case, arm, outcome| EvalAttempt {
            case,
            arm,
            attempt: 1,
            outcome,
            detail: None,
            elapsed_ms: 0,
            usage: budget.usage().unwrap(),
            cost_micro_usd: None,
        };
        for reverse in [false, true] {
            let mut attempts = vec![
                row("conflicting", "single", EvalOutcome::Failed),
                row("conflicting", "single", EvalOutcome::Passed),
                row("conflicting", "swarm", EvalOutcome::Passed),
                row("duplicate", "single", EvalOutcome::Passed),
                row("duplicate", "single", EvalOutcome::Passed),
                row("duplicate", "swarm", EvalOutcome::Passed),
                row("unexpected", "single", EvalOutcome::Passed),
                row("unexpected", "swarm", EvalOutcome::Passed),
                row("unexpected", "other", EvalOutcome::Failed),
                row("unknown-only", "other", EvalOutcome::Passed),
                row("valid", "single", EvalOutcome::Passed),
                row("valid", "swarm", EvalOutcome::Passed),
            ];
            if reverse {
                attempts.reverse();
            }
            let report = EvalReport {
                format: FORMAT,
                model: "mock".into(),
                provider: "mock",
                limits_per_attempt: EvalLimits {
                    max_requests: 1,
                    output_per_request: 1,
                    max_requested_output: None,
                },
                attempts,
            };
            assert_eq!(
                report.paired_summary(),
                PairedSummary {
                    both_passed: 1,
                    unscored: 4,
                    ..PairedSummary::default()
                },
                "reverse: {reverse}"
            );
        }
    }

    #[test]
    fn compiler_error_is_a_failed_solution_but_an_unknown_vm_result_is_not() {
        assert_eq!(grade_code_exit(Some(0)), Ok(true));
        assert_eq!(grade_code_exit(Some(1)), Ok(false));
        for code in [2, 125, 126, 127, 128, 137, 139, 255, 256, -1] {
            assert!(grade_code_exit(Some(code)).is_err(), "accepted {code}");
        }
        assert!(grade_code_exit(None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn compiler_preflight_requires_the_programs_completion_status() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();
        let tcc = temp.path().join("tcc");
        fs::write(&tcc, "#!/bin/sh\nexit \"$RECODE_TEST_EXIT\"\n").unwrap();
        fs::set_permissions(&tcc, fs::Permissions::from_mode(0o755)).unwrap();
        let source = temp.path().join("smoke.c");
        let quoted = format!("'{}'", source.to_string_lossy().replace('\'', "'\\''"));
        let command = CODE_PREFLIGHT_COMMAND.replace("/tmp/smoke.c", &quoted);
        for (reported, expected) in [("42", 0), ("0", 1), ("1", 1), ("126", 1)] {
            let output = Command::new("/bin/sh")
                .args(["-c", &command])
                .env_clear()
                .env("PATH", temp.path())
                .env("RECODE_TEST_EXIT", reported)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(expected), "reported {reported}");
        }
        fs::remove_file(&tcc).unwrap();
        let output = Command::new("/bin/sh")
            .args(["-c", &command])
            .env_clear()
            .env("PATH", temp.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(126));
    }

    #[cfg(unix)]
    #[test]
    fn c_check_maps_harness_completion_without_hiding_other_exit_codes() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let tcc = bin.join("tcc");
        fs::write(&tcc, "#!/bin/sh\nexit \"$RECODE_TEST_EXIT\"\n").unwrap();
        fs::set_permissions(&tcc, fs::Permissions::from_mode(0o755)).unwrap();
        let source = temp.path().join("test.c");
        let quoted = format!("'{}'", source.to_string_lossy().replace('\'', "'\\''"));
        let command = code_check_command(Case::CClamp)
            .unwrap()
            .replace("/tmp/recode-test.c", &quoted);
        for (reported, expected) in [("42", 0), ("0", 1), ("1", 1), ("7", 7), ("126", 126)] {
            let output = Command::new("/bin/sh")
                .args(["-c", &command])
                .current_dir(temp.path())
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("RECODE_TEST_EXIT", reported)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(expected), "reported {reported}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_test_setup_does_not_run_the_compiler() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let cat = bin.join("cat");
        let compiler = bin.join("tcc");
        fs::write(&cat, "#!/bin/sh\nexit 1\n").unwrap();
        fs::write(&compiler, "#!/bin/sh\nexit 7\n").unwrap();
        fs::set_permissions(&cat, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&compiler, fs::Permissions::from_mode(0o755)).unwrap();
        let path = temp.path().join("test.c");
        let quoted = format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        let command = code_check_command(Case::CClamp)
            .unwrap()
            .replace("/tmp/recode-test.c", &quoted);
        let result = Command::new("/bin/sh")
            .args(["-c", &command])
            .current_dir(temp.path())
            .env_clear()
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(126));
    }
}

fn create_fixture(case: Case, root: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    builder.create(root)?;
    for (name, content) in case.initial() {
        let path = root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?
            .write_all(content.as_bytes())?;
    }
    Ok(())
}

fn grade(case: Case, root: &Path) -> std::io::Result<bool> {
    grade_with_git(case, root, false)
}

fn grade_with_git(case: Case, root: &Path, ignore_root_git: bool) -> std::io::Result<bool> {
    let mut files = BTreeMap::new();
    let mut entries = 0;
    if !collect(
        root,
        root,
        0,
        &mut entries,
        &mut files,
        CollectOptions {
            ignore_root_git,
            require_singly_linked: case.is_project(),
        },
    )? {
        return Ok(false);
    }
    let expected = case.expected();
    if files.len() != expected.len() {
        return Ok(false);
    }
    for (name, expected) in expected {
        let Some(contents) = files.get(name) else {
            return Ok(false);
        };
        let matches = match expected {
            Expected::Text(text) => contents.as_slice() == text.as_bytes(),
            Expected::Configuration => matches_fixture_configuration(contents),
            Expected::Summary { count, sum } => serde_json::from_slice::<NumericSummary>(contents)
                .is_ok_and(|parsed| {
                    number_equals_integer(parsed.count.get(), count)
                        && number_equals_integer(parsed.sum.get(), sum)
                }),
        };
        if !matches {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy)]
struct CollectOptions {
    ignore_root_git: bool,
    require_singly_linked: bool,
}

#[cfg(unix)]
fn singly_linked(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() == 1
}

#[cfg(not(unix))]
fn singly_linked(_metadata: &fs::Metadata) -> bool {
    false
}

fn collect(
    root: &Path,
    dir: &Path,
    depth: usize,
    entries: &mut usize,
    files: &mut BTreeMap<String, Vec<u8>>,
    options: CollectOptions,
) -> std::io::Result<bool> {
    if depth > MAX_DEPTH {
        return Ok(false);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        *entries += 1;
        if *entries > MAX_FILES {
            return Ok(false);
        }
        let path: PathBuf = entry.path();
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            return Ok(false);
        }
        if options.ignore_root_git && depth == 0 && ty.is_dir() && entry.file_name() == ".git" {
            continue;
        }
        if ty.is_dir() {
            if !collect(root, &path, depth + 1, entries, files, options)? {
                return Ok(false);
            }
        } else if ty.is_file() {
            let metadata = entry.metadata()?;
            if options.require_singly_linked && !singly_linked(&metadata) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "a project fixture file is not singly linked",
                ));
            }
            if files.len() >= MAX_FILES || metadata.len() > MAX_BYTES {
                return Ok(false);
            }
            let Ok(relative) = path.strip_prefix(root) else {
                return Ok(false);
            };
            let Some(name) = relative.to_str() else {
                return Ok(false);
            };
            let mut content = Vec::new();
            fs::File::open(&path)?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut content)?;
            if content.len() as u64 > MAX_BYTES {
                return Ok(false);
            }
            files.insert(name.replace(std::path::MAIN_SEPARATOR, "/"), content);
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grading_requires_the_expected_result_and_unchanged_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("fixture");
        create_fixture(Case::Summary, &root).unwrap();
        assert!(!grade(Case::Summary, &root).unwrap());
        fs::write(root.join("summary.json"), "{\"sum\":15,\"count\":3}").unwrap();
        assert!(grade(Case::Summary, &root).unwrap());
        fs::write(root.join("measurements.csv"), "modified").unwrap();
        assert!(!grade(Case::Summary, &root).unwrap());
        fs::write(root.join("measurements.csv"), Case::Summary.initial()[0].1).unwrap();
        fs::write(root.join("unrequested.txt"), "extra").unwrap();
        assert!(!grade(Case::Summary, &root).unwrap());
    }

    #[test]
    fn summary_grading_accepts_equivalent_numbers_but_refuses_ambiguous_fields() {
        let temp = tempfile::tempdir().unwrap();
        for (case, valid, duplicate, wrong) in [
            (
                Case::Summary,
                r#"{"count":3.0,"sum":15e0}"#,
                r#"{"count":3,"count":3,"sum":15}"#,
                r#"{"count":3,"sum":16}"#,
            ),
            (
                Case::ProjectSummary,
                r#"{"count":4.0,"sum":20.0}"#,
                r#"{"count":4,"sum":0,"sum":20}"#,
                r#"{"count":4,"sum":21}"#,
            ),
        ] {
            let root = temp.path().join(case.id());
            create_fixture(case, &root).unwrap();
            fs::write(root.join("summary.json"), valid).unwrap();
            assert!(grade(case, &root).unwrap());
            fs::write(root.join("summary.json"), duplicate).unwrap();
            assert!(!grade(case, &root).unwrap());
            fs::write(root.join("summary.json"), wrong).unwrap();
            assert!(!grade(case, &root).unwrap());
        }
        assert!(number_equals_integer("2.00e1", 20));
        assert!(number_equals_integer("-0.2e2", -20));
        assert!(!number_equals_integer("20.0000000000000001", 20));
        assert!(!number_equals_integer("2e999999999999999999999", 20));
        assert!(!number_equals_integer("\"20\"", 20));

        let root = temp.path().join("rounding");
        create_fixture(Case::ProjectSummary, &root).unwrap();
        fs::write(
            root.join("summary.json"),
            r#"{"count":4,"sum":20.0000000000000001}"#,
        )
        .unwrap();
        assert!(!grade(Case::ProjectSummary, &root).unwrap());
    }

    #[test]
    fn configuration_grading_refuses_duplicate_keys_at_any_depth() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("fixture");
        create_fixture(Case::Settings, &root).unwrap();
        fs::write(
            root.join("settings.json"),
            r#"{"api":{"host":"127.0.0.1","port":8080,"port":8443},"debug":false}"#,
        )
        .unwrap();
        assert!(!grade(Case::Settings, &root).unwrap());
        assert!(serde_json::from_str::<UniqueJson>(r#"{"a":[{"x":1,"x":1}]}"#).is_err());
    }

    #[test]
    fn configuration_grading_compares_port_numbers_exactly() {
        let temp = tempfile::tempdir().unwrap();
        for case in [Case::Settings, Case::ProjectPort] {
            let root = temp.path().join(case.id());
            create_fixture(case, &root).unwrap();
            let config = match case {
                Case::Settings => root.join("settings.json"),
                Case::ProjectPort => {
                    fs::write(
                        root.join("docs/quickstart.md"),
                        "# Quickstart\nOpen http://127.0.0.1:8443/health\n",
                    )
                    .unwrap();
                    root.join("config/server.json")
                }
                _ => unreachable!(),
            };
            for number in ["8443", "8443.0", "8.443e3", "844300e-2"] {
                fs::write(
                    &config,
                    format!(r#"{{"api":{{"host":"127.0.0.1","port":{number}}},"debug":false}}"#),
                )
                .unwrap();
                assert!(grade(case, &root).unwrap(), "rejected {number}");
            }
            for number in ["8443.0000000000000001", "8442.9999999999999999", "\"8443\""] {
                fs::write(
                    &config,
                    format!(r#"{{"api":{{"host":"127.0.0.1","port":{number}}},"debug":false}}"#),
                )
                .unwrap();
                assert!(!grade(case, &root).unwrap(), "accepted {number}");
            }
            for invalid in [
                r#"{"api":{"host":"127.0.0.1","port":8443,"port":8443},"debug":false}"#,
                r#"{"api":{"host":"127.0.0.1","port":8443},"debug":false,"debug":false}"#,
                r#"{"api":{"host":"127.0.0.1","port":8443,"extra":0},"debug":false}"#,
                r#"{"api":{"host":"127.0.0.1","port":8443}}"#,
            ] {
                fs::write(&config, invalid).unwrap();
                assert!(!grade(case, &root).unwrap());
            }
        }
    }

    #[test]
    fn project_grading_requires_every_requested_change_and_preserves_other_files() {
        let temp = tempfile::tempdir().unwrap();
        for case in PROJECT_CASES {
            let root = temp.path().join(case.id());
            create_fixture(case, &root).unwrap();
            assert!(!grade(case, &root).unwrap());
            for (name, expected) in case.expected() {
                let bytes = match expected {
                    Expected::Text(text) => text.as_bytes().to_vec(),
                    Expected::Configuration => serde_json::to_vec(
                        &json!({"api":{"host":"127.0.0.1","port":8443},"debug":false}),
                    )
                    .unwrap(),
                    Expected::Summary { count, sum } => {
                        serde_json::to_vec(&json!({"count": count, "sum": sum})).unwrap()
                    }
                };
                fs::write(root.join(name), bytes).unwrap();
            }
            assert!(grade(case, &root).unwrap());
            if matches!(case, Case::ProjectRename) {
                fs::create_dir(root.join(".git")).unwrap();
                fs::write(root.join(".git/config"), "metadata").unwrap();
                assert!(!grade(case, &root).unwrap());
                assert!(grade_project_fixture(case.id(), &root).unwrap());
                fs::remove_dir_all(root.join(".git")).unwrap();
            }
            let unrelated = match case {
                Case::ProjectRename => "src/log.py",
                Case::ProjectPort => "src/client.py",
                Case::ProjectSummary => "data/notes.txt",
                _ => unreachable!(),
            };
            fs::write(root.join(unrelated), "unrelated change").unwrap();
            assert!(!grade(case, &root).unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn project_grading_does_not_score_hardlinked_fixture_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("fixture");
        create_fixture(Case::ProjectRename, &root).unwrap();
        for (name, expected) in Case::ProjectRename.expected() {
            let Expected::Text(text) = expected else {
                panic!("expected a text fixture");
            };
            fs::write(root.join(name), text).unwrap();
        }
        assert!(grade_project_fixture(Case::ProjectRename.id(), &root).unwrap());
        let external = temp.path().join("shared");
        fs::write(&external, "LOG_LABEL = \"MAX_RETRIES_LOG\"\n").unwrap();
        let file = root.join("src/log.py");
        fs::remove_file(&file).unwrap();
        fs::hard_link(&external, &file).unwrap();
        assert!(grade_project_fixture(Case::ProjectRename.id(), &root).is_err());
        assert!(grade(Case::ProjectRename, &root).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn grading_refuses_symlinks_even_if_their_target_has_the_expected_content() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("fixture");
        create_fixture(Case::Summary, &root).unwrap();
        let target = temp.path().join("elsewhere");
        fs::write(&target, "{\"sum\":15,\"count\":3}").unwrap();
        std::os::unix::fs::symlink(target, root.join("summary.json")).unwrap();
        assert!(!grade(Case::Summary, &root).unwrap());
    }
}

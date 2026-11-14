//! A small, local, versioned comparison of one builder and the fixed swarm.
//!
//! # Limits
//! The default fixtures are small file-editing tasks; C is checked as exact text. An optional
//! VM suite compiles and runs three small C exercises using the configured trusted compiler.
//! Neither suite represents broad software engineering ability. VM tests are not secret from
//! malicious guest code. Both arms get the same model and per-attempt request limits, but
//! their prompts and roles differ. Providers can behave nondeterministically. Runs are sequential,
//! always single then swarm, and temporary files are removed after the report is assembled.

use crate::budget::{BudgetError, RunBudget, RunLimits, RunUsage};
use crate::swarm::{self, SwarmError, SwarmOptions, SwarmProviders};
use crate::{Agent, AgentProfile};
use recode_core::config::GateMode;
use recode_core::{Coded, Provider};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub const FORMAT: &str = "recode-eval@v1";
const CASES: [Case; 3] = [Case::Settings, Case::Summary, Case::Clamp];
const CODE_CASES: [Case; 3] = [Case::CClamp, Case::CFind, Case::CSaturate];
const MAX_FILES: usize = 32;
const MAX_DEPTH: usize = 8;
const MAX_BYTES: u64 = 256 * 1024;

#[derive(Clone, Copy)]
enum Case {
    Settings,
    Summary,
    Clamp,
    CClamp,
    CFind,
    CSaturate,
}

impl Case {
    fn id(self) -> &'static str {
        match self {
            Self::Settings => "settings-port",
            Self::Summary => "csv-summary",
            Self::Clamp => "c-clamp-edit",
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
            Self::Settings => vec![(
                "settings.json",
                Expected::Json(json!({"api":{"host":"127.0.0.1","port":8443},"debug":false})),
            )],
            Self::Summary => vec![
                (
                    "measurements.csv",
                    Expected::Text("name,value\nalpha,7\nbeta,-3\ngamma,11\n"),
                ),
                ("summary.json", Expected::Json(json!({"count":3,"sum":15}))),
            ],
            Self::Clamp => vec![(
                "src/clamp.c",
                Expected::Text(
                    "int clamp(int value, int low, int high) {\n    if (value < low) return low;\n    if (value > high) return high;\n    return value;\n}\n",
                ),
            )],
            Self::CClamp | Self::CFind | Self::CSaturate => vec![],
        }
    }
}

enum Expected {
    Text(&'static str),
    Json(Value),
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
    /// Run the compiled-C suite in this explicit VM instead of the text suite.
    pub code_vm: Option<Arc<recode_tools::VmConfig>>,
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
}

impl Coded for EvalError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidLimits => "eval_limits",
            Self::Workspace(_) => "eval_workspace",
            Self::Budget(error) => error.code(),
            Self::Model => "eval_model",
            Self::Infrastructure => "eval_infrastructure",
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
    if crate::require_clean(&Value::String(options.model.clone())).is_err() {
        return Err(EvalError::Model);
    }
    let cases = if options.code_vm.is_some() {
        CODE_CASES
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
    RunBudget::new(limits)?;
    let temp = tempfile::Builder::new().prefix("recode-eval-").tempdir()?;
    let parent = temp.path().to_path_buf();
    if let Some(vm) = &options.code_vm {
        let vm = vm.clone();
        let root = parent.clone();
        let preflight = tokio::task::spawn_blocking(move || recode_tools::run_vm_check(&vm, &root,
            "printf 'int main(void){return 0;}\\n' > /tmp/smoke.c; command -v tcc >/dev/null && tcc -run /tmp/smoke.c", 120_000)).await.map_err(|_| EvalError::Infrastructure)?;
        if preflight.is_error {
            return Err(EvalError::Infrastructure);
        }
    }
    let mut results = Vec::new();
    for case in cases {
        for attempt in 1..=options.attempts {
            for arm in ["single", "swarm"] {
                update(case.id(), arm, attempt);
                let source = parent.join(format!("{}-{attempt}-{arm}", case.id()));
                let started = Instant::now();
                let budget = Arc::new(RunBudget::new(limits)?);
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
                results.push(EvalAttempt {
                    case: case.id(),
                    arm,
                    attempt,
                    outcome,
                    detail,
                    elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    usage: budget.usage()?,
                    cost_micro_usd: None,
                });
            }
        }
    }
    let report = EvalReport {
        format: if options.code_vm.is_some() {
            "recode-code-eval@v1"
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
    if !collect(root, root, 0, &mut entries, &mut files).map_err(|_| "fixture_read".to_string())? {
        return Ok(false);
    }
    let expected = case.initial();
    if files.len() != expected.len() || expected.iter().any(|(name, _)| !files.contains_key(*name))
    {
        return Ok(false);
    }
    let code = match case {
        Case::CClamp => {
            "#include \"/work/src/clamp.c\"\nint main(void){return !(clamp(-4,0,5)==0 && clamp(0,0,5)==0 && clamp(3,0,5)==3 && clamp(5,0,5)==5 && clamp(9,0,5)==5 && clamp(-9,-5,-2)==-5 && clamp(3,-5,-2)==-2);}"
        }
        Case::CFind => {
            "#include \"/work/src/find.c\"\nint main(void){int a[]={4,7,4,-2};return !(first_index(a,4,4)==0 && first_index(a,4,7)==1 && first_index(a,4,-2)==3 && first_index(a,4,3)==-1 && first_index(a,0,4)==-1);}"
        }
        Case::CSaturate => {
            "#include \"/work/src/add.c\"\nint main(void){int hi=2147483647,lo=(-2147483647-1);return !(saturated_add(1,2)==3 && saturated_add(-4,2)==-2 && saturated_add(hi,1)==hi && saturated_add(lo,-1)==lo && saturated_add(hi,-1)==hi-1 && saturated_add(lo,1)==lo+1);}"
        }
        _ => return Err("invalid_code_fixture".into()),
    };
    let command = format!(
        "cat > /tmp/recode-test.c <<'RECODE_TEST_EOF'\n{code}\nRECODE_TEST_EOF\ncommand -v tcc >/dev/null || exit 126\ntcc -run /tmp/recode-test.c"
    );
    let result = recode_tools::run_vm_check(vm, root, &command, 120_000);
    grade_code_exit(result.data.get("exit_code").and_then(Value::as_i64))
}

fn grade_code_exit(exit: Option<i64>) -> Result<bool, String> {
    match exit {
        Some(0) => Ok(true),
        Some(1..=125 | 128..=255) => Ok(false),
        _ => Err("vm_check_unknown".into()),
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;

    #[test]
    fn compiler_error_is_a_failed_solution_but_an_unknown_vm_result_is_not() {
        assert_eq!(grade_code_exit(Some(0)), Ok(true));
        assert_eq!(grade_code_exit(Some(1)), Ok(false));
        assert_eq!(grade_code_exit(Some(255)), Ok(false));
        assert!(grade_code_exit(Some(126)).is_err());
        assert!(grade_code_exit(None).is_err());
    }
}

fn create_fixture(case: Case, root: &Path) -> std::io::Result<()> {
    fs::create_dir(root)?;
    for (name, content) in case.initial() {
        let path = root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)?;
    }
    Ok(())
}

fn grade(case: Case, root: &Path) -> std::io::Result<bool> {
    let mut files = BTreeMap::new();
    let mut entries = 0;
    if !collect(root, root, 0, &mut entries, &mut files)? {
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
            Expected::Json(value) => serde_json::from_slice::<Value>(contents).ok() == Some(value),
        };
        if !matches {
            return Ok(false);
        }
    }
    Ok(true)
}

fn collect(
    root: &Path,
    dir: &Path,
    depth: usize,
    entries: &mut usize,
    files: &mut BTreeMap<String, Vec<u8>>,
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
        if ty.is_dir() {
            if !collect(root, &path, depth + 1, entries, files)? {
                return Ok(false);
            }
        } else if ty.is_file() {
            if files.len() >= MAX_FILES || entry.metadata()?.len() > MAX_BYTES {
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

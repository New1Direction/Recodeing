//! The pipeline itself: [`Gate::check`].
//!
//! Stages run in a fixed order and the first block wins:
//!
//! 1. **Workspace guard.** Writes outside the project roots and the temporary directories are
//!    asked about in `ask` and `workspace` modes, and allowed (and noted) in `free`.
//! 2. **Guarded files.** A write to a guarded file is blocked.
//! 3. **Command guard.** A catastrophic command is blocked. A destructive or outward-facing one
//!    is asked about in `ask` and `workspace` modes, and allowed (and noted) in `free`.
//! 4. **Mode.** `ask` asks about every tool that is not read-only. `workspace` asks about tools
//!    from outside (MCP, rack, pedals) that change things without saying what. `free` allows.
//! 5. **Rules.** The first matching rule from settings may allow (which waives any ask from
//!    stages 1, 3 and 4), ask, reject, or hand the decision to a program.
//! 6. **Hooks.** `PreToolUse` hooks may block, add context for the model, or change the input.
//!
//! Then, if anything still wants the person asked: a remembered approval may answer; otherwise
//! the result is a question, or, when nobody can be asked, a block.
//!
//! `bypass` mode skips stages 1 to 5 entirely. Hooks still run in `bypass`: they are the
//! person's own programs, not checks of ours.
//!
//! Blocks from stages 2 and 3 are the floor. Nothing later can lift them, because nothing later
//! runs: not a rule, not a remembered approval, not a hook.
//!
//! When a hook changes the input, stages 1 to 5 run again on the new input (hooks do not), so
//! the floor holds for what will actually run. That needs the tool's facts for the new input,
//! which the caller supplies through [`GateRequest::refacts`]. Without it a hook's change is
//! refused with a warning and the original input stands.
//!
//! Threads: the stages that touch the disk (path resolution: a few `lstat` and `readlink`
//! calls) run inside `tokio::task::spawn_blocking`, so `check` may be awaited from any async
//! task. Hooks and delegates are awaited without blocking. Dropping the future returned by
//! `check` stops any hook or delegate that is running.
//!
//! Limits: the gate rules on one call at a time and keeps no memory of earlier calls beyond the
//! approvals the person chose to remember. A gate cannot change mode in place; build another
//! with the same [`Approvals`]. A delegate gets a fixed [`DELEGATE_TIMEOUT`], with no setting
//! for it. Calls a pedal answers in place of a tool are not this crate's business; the agent
//! applies pedals itself.

use crate::approvals::{Approvals, CommandKey};
use crate::command::{
    CommandClass, CommandContext, CommandReport, command_operand_paths, inspect,
    is_safe_dev_command, report_contains_git_push,
};
use crate::error::{BlockCode, GateError};
use crate::guarded::{GuardDirs, GuardedSet};
use crate::hooks::{HookEvent, HookOutcome, HookRun, HookSet};
use crate::paths::{
    NormalPath, default_case_insensitive, is_within, normalize, probe_case_insensitive,
};
use crate::record::{GateRecord, RecordOutcome};
use crate::rules::{Caller, RuleMatch, RuleSet};
use crate::runner::{Invocation, ProgramRunner, RunRequest, TokioRunner};
use recode_core::config::{GateMode, GateSettings, RuleAction};
use recode_core::names::env_name;
use recode_core::paths::Dirs;
use recode_core::{
    Answer, CallFacts, Effect, GateVerdict, Question, TakeId, ToolCall, ToolOutput, ToolSource,
    ToolSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long a delegate program may take to decide.
pub const DELEGATE_TIMEOUT: Duration = Duration::from_secs(30);

/// The answer that runs the call this one time.
pub const OPTION_ALLOW_ONCE: &str = "Allow once";
/// The answer that also remembers the exact command.
pub const OPTION_ALLOW_COMMAND: &str = "Allow this exact command for the rest of the take";
/// The answer that refuses the call.
pub const OPTION_DENY: &str = "Deny";

/// The answer that also remembers the tool. The tool's name is part of the text.
pub fn option_allow_tool(tool: &str) -> String {
    format!("Allow {tool} for the rest of the take")
}

/// The name of a gate mode as written in settings.
pub fn mode_name(mode: GateMode) -> &'static str {
    match mode {
        GateMode::Ask => "ask",
        GateMode::Workspace => "workspace",
        GateMode::Free => "free",
        GateMode::Bypass => "bypass",
    }
}

// ---------------------------------------------------------------------------------------------
// Inputs
// ---------------------------------------------------------------------------------------------

/// Where the gate is standing: the directories it measures paths against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateEnv {
    /// Directories the agent may work in. The first is the project root.
    pub roots: Vec<PathBuf>,
    /// The person's home directory.
    pub home: PathBuf,
    /// Directories where writing is always ordinary. Defaults to the system temporary directory
    /// and `/tmp`. An entry that is not an absolute path, that is the filesystem root, or that
    /// holds the home directory is ignored when the gate is built (an empty `TMPDIR` would
    /// otherwise make every path "temporary"); [`Gate::posture`] says so.
    pub temp_dirs: Vec<PathBuf>,
    /// The product's own settings directory, guarded as `product_settings`.
    pub config_dir: Option<PathBuf>,
    /// The product's own data directory, guarded as `product_settings`.
    pub data_dir: Option<PathBuf>,
    /// Compare names without regard to letter case. `None` means find out by probing the first
    /// root (or the home directory) when the gate is built.
    pub case_insensitive: Option<bool>,
}

impl GateEnv {
    /// An environment with the default temporary directories and no product directories.
    pub fn new(roots: Vec<PathBuf>, home: impl Into<PathBuf>) -> GateEnv {
        let mut temp_dirs = vec![std::env::temp_dir()];
        let tmp = PathBuf::from("/tmp");
        if cfg!(unix) && !temp_dirs.contains(&tmp) {
            temp_dirs.push(tmp);
        }
        GateEnv {
            roots,
            home: home.into(),
            temp_dirs,
            config_dir: None,
            data_dir: None,
            case_insensitive: None,
        }
    }

    /// The usual environment: home, settings and data directories from [`Dirs`].
    pub fn from_dirs(roots: Vec<PathBuf>, dirs: &Dirs) -> GateEnv {
        GateEnv {
            config_dir: Some(dirs.config.clone()),
            data_dir: Some(dirs.data.clone()),
            ..GateEnv::new(roots, dirs.home.clone())
        }
    }

    /// Replace the temporary directories.
    pub fn with_temp_dirs(mut self, temp_dirs: Vec<PathBuf>) -> GateEnv {
        self.temp_dirs = temp_dirs;
        self
    }

    /// Say outright whether names are compared without regard to case, instead of probing.
    pub fn with_case_insensitive(mut self, case_insensitive: bool) -> GateEnv {
        self.case_insensitive = Some(case_insensitive);
        self
    }
}

/// One tool call, put to the gate.
#[derive(Clone, Copy)]
pub struct GateRequest<'a> {
    /// The call as the model made it.
    pub call: &'a ToolCall,
    /// The tool being called.
    pub spec: &'a ToolSpec,
    /// What the tool says this call will touch.
    pub facts: &'a CallFacts,
    /// The main agent or an overdub.
    pub caller: Caller,
    /// Whether a person can be asked right now. False for one-shot runs and for overdubs with
    /// nobody watching: a call that needs approval is then blocked instead.
    pub can_ask: bool,
    /// The turn's working directory. Relative paths in `facts` are read against it, and hooks
    /// are told about it.
    pub cwd: Option<&'a Path>,
    /// The take, for hooks and delegates that want to know.
    pub take: Option<&'a TakeId>,
    /// How to get the tool's facts for a different input. Needed only when a hook may change
    /// the input; usually `&|input| tool.facts(input, cwd)`.
    pub refacts: Option<&'a (dyn Fn(&Value) -> CallFacts + Send + Sync)>,
}

impl<'a> GateRequest<'a> {
    /// A request from the main agent, with a person available to answer.
    pub fn new(call: &'a ToolCall, spec: &'a ToolSpec, facts: &'a CallFacts) -> GateRequest<'a> {
        GateRequest {
            call,
            spec,
            facts,
            caller: Caller::Main,
            can_ask: true,
            cwd: None,
            take: None,
            refacts: None,
        }
    }

    /// Say who is calling.
    pub fn caller(mut self, caller: Caller) -> Self {
        self.caller = caller;
        self
    }

    /// Say whether a person can be asked.
    pub fn can_ask(mut self, can_ask: bool) -> Self {
        self.can_ask = can_ask;
        self
    }

    /// Give the turn's working directory.
    pub fn cwd(mut self, cwd: &'a Path) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// Give the take.
    pub fn take(mut self, take: &'a TakeId) -> Self {
        self.take = Some(take);
        self
    }

    /// Give the way to get facts for a changed input.
    pub fn refacts(mut self, refacts: &'a (dyn Fn(&Value) -> CallFacts + Send + Sync)) -> Self {
        self.refacts = Some(refacts);
        self
    }
}

/// Who and where, for hooks that are not about a tool call being gated.
#[derive(Clone, Copy, Debug)]
pub struct HookScene<'a> {
    /// The main agent or an overdub.
    pub caller: Caller,
    /// The turn's working directory.
    pub cwd: Option<&'a Path>,
    /// The take the hooks are running for.
    pub take: Option<&'a TakeId>,
}

impl HookScene<'_> {
    /// The main agent, with no working directory or take given.
    pub fn main() -> HookScene<'static> {
        HookScene {
            caller: Caller::Main,
            cwd: None,
            take: None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Outputs
// ---------------------------------------------------------------------------------------------

/// Which stage wants the person asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    /// Stage 1: a write outside the project.
    OutsideWorkspace,
    /// Stage 3: a destructive or outward-facing command.
    Command,
    /// Stage 4: the mode asks about this kind of tool.
    Mode,
    /// Stage 5: a rule says ask.
    Rule,
    /// Stage 5: a delegate program says ask.
    Delegate,
}

/// One reason the person is being asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskReason {
    /// Which stage is asking.
    pub kind: AskKind,
    /// The tape event of the stage that asked.
    pub event: String,
    /// The reason in plain words, finishing the sentence "you are being asked because ...".
    pub text: String,
}

/// A question for the person, and what to do with the answer. Pass it back to
/// [`Gate::resolve`] together with the [`Answer`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AskTicket {
    /// Ready to hand to `Host::ask`.
    pub question: Question,
    /// Every reason the person is being asked, in pipeline order.
    pub reasons: Vec<AskReason>,
    /// The tool's name.
    pub tool: String,
    /// The id of the call, as the model issued it.
    pub call_id: String,
    /// Set when a hook changed the input: this is what runs if the person agrees.
    pub input: Option<Value>,
    /// The hook that changed the input.
    pub modified_by: Option<String>,
    /// The exact command the person can choose to remember.
    pub command: Option<CommandKey>,
    /// Whether "allow this tool for the rest of the take" is among the options.
    pub offers_tool: bool,
}

/// The gate's ruling on one call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    /// Run the tool with the input the model gave.
    Allow,
    /// Run the tool with this input instead.
    AllowModified {
        /// The input to run the tool with.
        input: Value,
        /// Who changed it.
        by: String,
    },
    /// Ask the person, then call [`Gate::resolve`].
    Ask {
        /// The question, and what is needed to act on the answer.
        ticket: Box<AskTicket>,
    },
    /// Do not run the tool. `message` is written for the model.
    Block {
        /// The stable reason code.
        code: BlockCode,
        /// What happened and what to do next, for the model.
        message: String,
        /// The tape event of the stage that blocked.
        by: String,
    },
}

/// Everything [`Gate::check`] has to say about one call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateOutcome {
    /// What to do with the call.
    pub decision: Decision,
    /// The tape event of the stage that settled the decision, for example `edit_policy`,
    /// `rule.allow`, `command_guard.block` or `hook.PreToolUse`.
    pub decided_by: String,
    /// One record per stage that had something to say, in pipeline order. Write them to the tape.
    pub records: Vec<GateRecord>,
    /// Text from hooks for the caller to give the model alongside the tool result.
    pub context: Vec<String>,
    /// Problems that did not change the decision, for the person.
    pub warnings: Vec<String>,
    /// What the command guard made of the call's command, when it has one.
    pub command: Option<CommandReport>,
}

impl GateOutcome {
    /// The ruling in the shape front ends are shown.
    pub fn verdict(&self) -> GateVerdict {
        match &self.decision {
            Decision::Allow => GateVerdict::Allowed,
            Decision::AllowModified { by, .. } => GateVerdict::Modified { by: by.clone() },
            Decision::Ask { .. } => GateVerdict::Asking,
            Decision::Block { code, message, by } => GateVerdict::Blocked {
                code: code.as_str().to_string(),
                message: message.clone(),
                by: by.clone(),
            },
        }
    }

    /// Whether the tool may run now, without anything further.
    pub fn is_allowed(&self) -> bool {
        matches!(
            self.decision,
            Decision::Allow | Decision::AllowModified { .. }
        )
    }
}

/// What the person's answer comes to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resolution {
    /// `Allow`, `AllowModified` or `Block`. Never `Ask`.
    pub decision: Decision,
    /// For the tape.
    pub record: GateRecord,
}

/// What the rules alone say about a call. See [`Gate::test_rules`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum RuleVerdict {
    /// No rule matches. The mode decides.
    NoOpinion,
    /// A rule allows the call.
    Allow {
        /// Position of the rule in `gate.rules`.
        index: usize,
    },
    /// A rule says to ask the person.
    Ask {
        /// Position of the rule in `gate.rules`.
        index: usize,
    },
    /// A rule rejects the call.
    Reject {
        /// Position of the rule in `gate.rules`.
        index: usize,
        /// The rule's own message for the model, if it has one.
        message: Option<String>,
    },
    /// A program would be asked. It is not run by `test_rules`.
    Delegate {
        /// Position of the rule in `gate.rules`.
        index: usize,
        /// The program that would decide.
        to: String,
    },
}

// ---------------------------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------------------------

/// The directories of a [`GateEnv`], in every form they are known by.
struct World {
    /// Roots as given (made absolute), for messages.
    roots_shown: Vec<PathBuf>,
    /// Roots with symlinks followed. Containment is measured against these.
    roots_resolved: Vec<PathBuf>,
    /// Both forms of every root, for the command guard.
    root_forms: Vec<PathBuf>,
    home: PathBuf,
    temps_resolved: Vec<PathBuf>,
    temp_forms: Vec<PathBuf>,
    /// Temporary directories from the environment that were not believed, and why.
    temps_ignored: Vec<(PathBuf, &'static str)>,
    case_insensitive: bool,
}

impl World {
    fn inside(&self, path: &NormalPath) -> bool {
        let fold = self.case_insensitive;
        self.roots_resolved
            .iter()
            .chain(&self.temps_resolved)
            .any(|dir| is_within(&path.resolved, dir, fold))
    }
}

struct Inner {
    mode: GateMode,
    deny_secret_reads: bool,
    dev_allowlist: bool,
    block_git_push: bool,
    block_giant_dumps: bool,
    world: World,
    guarded: Arc<GuardedSet>,
    rules: RuleSet,
    hooks: HookSet,
    runner: Arc<dyn ProgramRunner>,
    approvals: Approvals,
}

/// The gate for one take. Cheap to clone; clones share everything.
///
/// A gate is fixed once built. To change the mode or the rules in the middle of a take, build a
/// new one and hand it the old one's [`Approvals`].
#[derive(Clone)]
pub struct Gate {
    inner: Arc<Inner>,
}

/// Builds a [`Gate`]. Start with [`Gate::builder`].
pub struct GateBuilder {
    settings: GateSettings,
    env: GateEnv,
    runner: Arc<dyn ProgramRunner>,
    approvals: Approvals,
}

impl GateBuilder {
    /// Use this runner for hooks and delegates instead of real child processes.
    pub fn runner(mut self, runner: Arc<dyn ProgramRunner>) -> GateBuilder {
        self.runner = runner;
        self
    }

    /// Share an existing list of remembered approvals.
    pub fn approvals(mut self, approvals: Approvals) -> GateBuilder {
        self.approvals = approvals;
        self
    }

    /// Compile the settings. Blocking: resolves the roots, the home directory and the temporary
    /// directories through symlinks and may probe the filesystem for case folding (a handful of
    /// `stat` calls). Call it once when a take starts, off the async threads if that matters.
    pub fn build(self) -> Result<Gate, GateError> {
        let slash = Path::new("/");
        let roots: Vec<NormalPath> = self
            .env
            .roots
            .iter()
            .map(|root| normalize(root, slash))
            .collect();
        let home = normalize(&self.env.home, slash);

        let case_insensitive = self.env.case_insensitive.unwrap_or_else(|| {
            roots
                .first()
                .and_then(|root| probe_case_insensitive(&root.resolved))
                .or_else(|| probe_case_insensitive(&home.resolved))
                .unwrap_or_else(default_case_insensitive)
        });

        // A temporary directory is a place where writing and deleting need no second look, so
        // one that takes in everything, or the home directory, is not believed.
        let mut temps: Vec<NormalPath> = Vec::new();
        let mut temps_ignored: Vec<(PathBuf, &'static str)> = Vec::new();
        for given in &self.env.temp_dirs {
            if !given.is_absolute() {
                temps_ignored.push((given.clone(), "it is not an absolute path"));
                continue;
            }
            let temp = normalize(given, slash);
            let holds = |dir: &NormalPath| {
                [&temp.lexical, &temp.resolved].iter().any(|form| {
                    is_within(&dir.lexical, form, case_insensitive)
                        || is_within(&dir.resolved, form, case_insensitive)
                })
            };
            if temp.lexical == slash || temp.resolved == slash {
                temps_ignored.push((given.clone(), "it is the whole filesystem"));
            } else if holds(&home) {
                temps_ignored.push((given.clone(), "it holds the home directory"));
            } else {
                temps.push(temp);
            }
        }

        let forms = |paths: &[NormalPath]| -> Vec<PathBuf> {
            let mut out: Vec<PathBuf> = Vec::new();
            for path in paths {
                for form in [&path.lexical, &path.resolved] {
                    if !out.contains(form) {
                        out.push(form.clone());
                    }
                }
            }
            out
        };
        let optional = |dir: &Option<PathBuf>| -> Vec<PathBuf> {
            dir.as_ref()
                .map(|dir| forms(&[normalize(dir, slash)]))
                .unwrap_or_default()
        };
        let guard_dirs = GuardDirs {
            home: forms(std::slice::from_ref(&home)),
            roots: forms(&roots),
            config: optional(&self.env.config_dir),
            data: optional(&self.env.data_dir),
        };

        let world = World {
            roots_shown: roots.iter().map(|root| root.lexical.clone()).collect(),
            roots_resolved: roots.iter().map(|root| root.resolved.clone()).collect(),
            root_forms: forms(&roots),
            home: home.lexical.clone(),
            temps_resolved: temps.iter().map(|temp| temp.resolved.clone()).collect(),
            temp_forms: forms(&temps),
            temps_ignored,
            case_insensitive,
        };

        Ok(Gate {
            inner: Arc::new(Inner {
                mode: self.settings.mode,
                deny_secret_reads: self.settings.deny_secret_reads,
                dev_allowlist: self.settings.dev_allowlist,
                block_git_push: self.settings.block_git_push,
                block_giant_dumps: self.settings.block_giant_dumps,
                guarded: Arc::new(
                    GuardedSet::new(&self.settings, &guard_dirs, case_insensitive)?
                        .letting_project_copies_change_their_files(&guard_dirs, case_insensitive)?,
                ),
                rules: RuleSet::new(&self.settings.rules)?,
                hooks: HookSet::new(&self.settings.hooks)?,
                world,
                runner: self.runner,
                approvals: self.approvals,
            }),
        })
    }
}

/// What the tool is, as far as the blocking stages need to know.
struct FloorInput {
    tool: String,
    effect: Effect,
    /// Set for tools that do not come with the product: a few words saying where from.
    outside_source: Option<String>,
    facts: CallFacts,
    cwd: Option<PathBuf>,
}

/// A refusal, before it is wrapped in an outcome.
struct Refusal {
    code: BlockCode,
    message: String,
    by: String,
}

/// The state of a call after stages 1 to 5.
#[derive(Default)]
struct Verdict {
    records: Vec<GateRecord>,
    asks: Vec<AskReason>,
    refusal: Option<Refusal>,
    command: Option<CommandReport>,
    /// The event of the stage that actively allowed the call, when one did.
    allowed_by: Option<String>,
}

impl Gate {
    /// A gate that runs hooks and delegates as real child processes. Blocking: see
    /// [`GateBuilder::build`].
    pub fn new(settings: &GateSettings, env: GateEnv) -> Result<Gate, GateError> {
        Gate::builder(settings, env).build()
    }

    /// Start building a gate.
    pub fn builder(settings: &GateSettings, env: GateEnv) -> GateBuilder {
        GateBuilder {
            settings: settings.clone(),
            env,
            runner: Arc::new(TokioRunner),
            approvals: Approvals::new(),
        }
    }

    /// The mode this gate was built with.
    pub fn mode(&self) -> GateMode {
        self.inner.mode
    }

    /// The compiled guarded-file matcher shared by this gate.
    pub fn guarded(&self) -> Arc<GuardedSet> {
        Arc::clone(&self.inner.guarded)
    }

    /// The paths a confined command may not read: the credential stores of
    /// [`GuardedSet::command_unreadable`] when `deny_secret_reads` is set, and none otherwise.
    pub fn command_unreadable(&self) -> Vec<std::path::PathBuf> {
        if !self.inner.deny_secret_reads {
            return Vec::new();
        }
        self.inner.guarded.command_unreadable()
    }

    /// The approvals remembered so far. The handle is shared with the gate.
    pub fn approvals(&self) -> &Approvals {
        &self.inner.approvals
    }

    /// Whether names are compared without regard to letter case.
    pub fn case_insensitive(&self) -> bool {
        self.inner.world.case_insensitive
    }

    /// Put one tool call through the whole pipeline.
    ///
    /// Never fails: if the gate itself breaks, the call is blocked with code `gate_failed`.
    /// Must be called from inside a tokio runtime.
    pub async fn check(&self, request: GateRequest<'_>) -> GateOutcome {
        let call = request.call;
        let mut verdict = self
            .before_hooks(&request, &call.input, request.facts)
            .await;
        let mut outcome = GateOutcome {
            decision: Decision::Allow,
            decided_by: String::new(),
            records: std::mem::take(&mut verdict.records),
            context: Vec::new(),
            warnings: Vec::new(),
            command: verdict.command.take(),
        };
        if let Some(refusal) = verdict.refusal.take() {
            return refused(outcome, refusal);
        }

        // Stage 6: hooks.
        let hooks = self.pre_tool_hooks(&request).await;
        outcome.records.extend(hooks.records);
        outcome.context.extend(hooks.context);
        outcome.warnings.extend(hooks.warnings);
        if let Some(block) = hooks.block {
            let message = format!(
                "Blocked by the person's PreToolUse hook `{}`. The tool did not run. The hook said: {}",
                block.command, block.reason
            );
            return refused(
                outcome,
                Refusal {
                    code: BlockCode::HookBlock,
                    message,
                    by: HookEvent::PreToolUse.record_name(),
                },
            );
        }

        let mut changed: Option<(Value, String, CallFacts)> = None;
        // Hooks only hand back changed input when `refacts` is there to re-check it.
        if let (Some(input), Some(by), Some(refacts)) =
            (hooks.updated_input, hooks.updated_by, request.refacts)
        {
            let facts = refacts(&input);
            let mut again = self.before_hooks(&request, &input, &facts).await;
            outcome.records.append(&mut again.records);
            outcome.command = again.command.take();
            if let Some(refusal) = again.refusal.take() {
                return refused(outcome, refusal);
            }
            verdict = again;
            changed = Some((input, by, facts));
        }

        self.settle(&request, verdict, changed, outcome)
    }

    /// Turn the person's answer to an [`AskTicket`] into a final decision, remembering an
    /// approval if they asked for that. Pure apart from the approvals list.
    pub fn resolve(&self, ticket: &AskTicket, answer: &Answer) -> Resolution {
        let allow = |choice: &str| -> Resolution {
            let decision = match (&ticket.input, &ticket.modified_by) {
                (Some(input), by) => Decision::AllowModified {
                    input: input.clone(),
                    by: by.clone().unwrap_or_else(|| "hook".to_string()),
                },
                (None, _) => Decision::Allow,
            };
            Resolution {
                decision,
                record: GateRecord::new(
                    "ask.allow",
                    RecordOutcome::Allow,
                    format!("the person allowed `{}` ({choice})", ticket.tool),
                    json!({"choice": choice}),
                ),
            }
        };
        let deny = |code: BlockCode, event: &str, message: String, note: &str| -> Resolution {
            Resolution {
                decision: Decision::Block {
                    code,
                    message,
                    by: event.to_string(),
                },
                record: GateRecord::block(event, code, note, Value::Null),
            }
        };

        match answer {
            Answer::Chose { value } => {
                let value = value.trim();
                let plain_yes = [
                    "allow once",
                    "allow",
                    "allow_once",
                    "approve",
                    "yes",
                    "y",
                    "ok",
                ]
                .iter()
                .any(|word| value.eq_ignore_ascii_case(word));
                if value == OPTION_ALLOW_ONCE || plain_yes {
                    allow("once")
                } else if value == OPTION_ALLOW_COMMAND && ticket.command.is_some() {
                    if let Some(key) = &ticket.command {
                        self.inner.approvals.allow_command(key.clone());
                    }
                    allow("this exact command for the rest of the take")
                } else if ticket.offers_tool && value == option_allow_tool(&ticket.tool) {
                    self.inner.approvals.allow_tool(&ticket.tool);
                    allow("this tool for the rest of the take")
                } else if value == OPTION_DENY || value.is_empty() {
                    deny(
                        BlockCode::Denied,
                        "ask.deny",
                        format!(
                            "The person was asked and said no. `{}` did not run. Do not try to get the same result another way; carry on without it or ask the person what they would like instead.",
                            ticket.tool
                        ),
                        "the person said no",
                    )
                } else {
                    deny(
                        BlockCode::Denied,
                        "ask.deny",
                        format!(
                            "The person was asked and did not allow `{}`; it did not run. They answered: {}",
                            ticket.tool, value
                        ),
                        "the person answered in their own words instead of allowing",
                    )
                }
            }
            Answer::Dismissed => deny(
                BlockCode::Denied,
                "ask.deny",
                format!(
                    "The person closed the question without answering, which counts as no. `{}` did not run. Do not retry it unasked.",
                    ticket.tool
                ),
                "the person closed the question",
            ),
            Answer::Unavailable => deny(
                BlockCode::ApprovalUnavailable,
                "ask.unavailable",
                format!(
                    "`{}` needs the person's approval and nobody can be asked right now, so it did not run. Do not retry it. Finish what you can without it and say plainly that this step needs approval.",
                    ticket.tool
                ),
                "nobody could be asked",
            ),
        }
    }

    /// What the rules alone say about a call, without running anything. For a "test my rules"
    /// command.
    pub fn test_rules(&self, tool: &str, input: &Value, caller: Caller) -> RuleVerdict {
        match self.inner.rules.first_match(tool, input, caller) {
            None => RuleVerdict::NoOpinion,
            Some(found) => match found.action {
                RuleAction::Allow => RuleVerdict::Allow { index: found.index },
                RuleAction::Ask => RuleVerdict::Ask { index: found.index },
                RuleAction::Reject => RuleVerdict::Reject {
                    index: found.index,
                    message: found.message,
                },
                RuleAction::Delegate => RuleVerdict::Delegate {
                    index: found.index,
                    to: found.to.unwrap_or_default(),
                },
            },
        }
    }

    /// Run the `UserPromptSubmit` hooks for a message from the person.
    pub async fn user_prompt_submit(&self, prompt: &str, scene: &HookScene<'_>) -> HookOutcome {
        let mut payload = self.scene_payload(scene);
        payload.insert("prompt".to_string(), Value::String(prompt.to_string()));
        self.run_hooks(HookEvent::UserPromptSubmit, None, payload, scene, false)
            .await
    }

    /// Run the `PostToolUse` hooks for a tool that has finished.
    pub async fn post_tool_use(
        &self,
        call: &ToolCall,
        output: &ToolOutput,
        scene: &HookScene<'_>,
    ) -> HookOutcome {
        let mut payload = self.scene_payload(scene);
        payload.insert("tool_name".to_string(), Value::String(call.name.clone()));
        payload.insert("tool_input".to_string(), call.input.clone());
        payload.insert("tool_call_id".to_string(), Value::String(call.id.clone()));
        payload.insert(
            "tool_response".to_string(),
            json!({
                "is_error": output.is_error,
                "text": clip(&output.text(), 64 * 1024),
                "data": output.data,
            }),
        );
        self.run_hooks(
            HookEvent::PostToolUse,
            Some(&call.name),
            payload,
            scene,
            false,
        )
        .await
    }

    /// Run the `Stop` hooks when the agent is about to end its turn.
    pub async fn stop(&self, scene: &HookScene<'_>) -> HookOutcome {
        let payload = self.scene_payload(scene);
        self.run_hooks(HookEvent::Stop, None, payload, scene, false)
            .await
    }

    /// The gate's current posture in plain words, one statement per line, for a doctor command.
    pub fn posture(&self) -> Posture {
        let inner = &self.inner;
        let world = &inner.world;
        let mode = inner.mode;
        let mut lines: Vec<String> = Vec::new();
        let show = |paths: &[PathBuf]| -> String {
            if paths.is_empty() {
                "(none)".to_string()
            } else {
                paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        let asking = matches!(mode, GateMode::Ask | GateMode::Workspace);

        lines.push(
            match mode {
                GateMode::Ask => {
                    "Gate mode: ask. Tools that change something and all outside tools are asked about first."
                }
                GateMode::Workspace => {
                    "Gate mode: workspace. The agent works freely inside the project roots. It asks before writing outside them, before destructive or outward-facing commands, and before outside tools whose effects cannot be verified."
                }
                GateMode::Free => {
                    "Gate mode: free. The agent acts without asking. Guarded files and catastrophic commands are still blocked."
                }
                GateMode::Bypass => {
                    "Gate mode: bypass. Nothing is checked: no workspace guard, no guarded files, no command guard, no rules. Hooks still run."
                }
            }
            .to_string(),
        );
        lines.push(format!("Project roots: {}", show(&world.roots_shown)));
        if world.roots_shown.is_empty() {
            lines.push(
                "With no project root, every write counts as outside the project.".to_string(),
            );
        }
        lines.push(format!(
            "Temporary directories (writing here is never 'outside'): {}",
            show(&world.temp_forms)
        ));
        for (path, why) in &world.temps_ignored {
            lines.push(format!(
                "  Ignored as a temporary directory: `{}`, because {why}.",
                path.display()
            ));
        }
        lines.push(
            if world.case_insensitive {
                "File names are compared without regard to letter case, as this filesystem does."
            } else {
                "File names are compared exactly; letter case matters on this filesystem."
            }
            .to_string(),
        );

        if mode == GateMode::Bypass {
            lines.push("Guarded files: not enforced in bypass mode.".to_string());
            lines.push("Command guard: off in bypass mode.".to_string());
            lines.push("Rules: not consulted in bypass mode.".to_string());
        } else {
            lines.push(
                if asking {
                    "Writes outside the project roots: asked about."
                } else {
                    "Writes outside the project roots: allowed, and noted on the tape."
                }
                .to_string(),
            );
            lines.push("Guarded files: writes are blocked, and no rule or approval can allow them. To lift a guard, add a glob or a category name to `gate.unguarded_files`.".to_string());
            for line in inner.guarded.describe() {
                lines.push(format!("  {line}"));
            }
            lines.push(
                if asking {
                    "Command guard: catastrophic commands are blocked. Destructive and outward-facing commands are asked about."
                } else {
                    "Command guard: catastrophic commands are blocked. Destructive and outward-facing commands are allowed, and noted on the tape."
                }
                .to_string(),
            );
            if inner.deny_secret_reads {
                lines.push(
                    "Secret reads: hard-blocked across credential, key, and `.env` categories."
                        .to_string(),
                );
            }
            if inner.block_git_push {
                lines.push("Git push: hard-blocked at the floor (`--no-push`).".to_string());
            }
            if inner.block_giant_dumps {
                lines.push(
                    "Giant shell dumps: blocked before execution (`--block-giant-dumps`)."
                        .to_string(),
                );
            }
            if inner.dev_allowlist && mode == GateMode::Workspace {
                lines.push(
                    "Dev command allowlist: auto-approves recognized read-only/lint/test commands and asks for unrecognized commands."
                        .to_string(),
                );
            }
            if inner.rules.is_empty() {
                lines.push("Rules: none.".to_string());
            } else {
                lines.push("Rules (the first match decides; an allow rule waives an ask but never a block):".to_string());
                for line in inner.rules.describe() {
                    lines.push(format!("  {line}"));
                }
            }
        }

        if inner.hooks.is_empty() {
            lines.push("Hooks: none.".to_string());
        } else {
            lines.push(
                "Hooks (run in this order; only exit status 2 or a block decision blocks):"
                    .to_string(),
            );
            for line in inner.hooks.describe() {
                lines.push(format!("  {line}"));
            }
        }

        let tools = inner.approvals.tools();
        let commands = inner.approvals.commands();
        if tools.is_empty() && commands.is_empty() {
            lines.push("Remembered approvals: none.".to_string());
        } else {
            lines.push(format!(
                "Remembered approvals for this take: {} exact command(s); tools: {}.",
                commands.len(),
                if tools.is_empty() {
                    "none".to_string()
                } else {
                    tools.join(", ")
                }
            ));
        }
        lines.push("When nobody can answer (an overdub with no one watching, or a one-shot run), a call that needs approval is blocked with code `approval_unavailable`. It is never allowed by default.".to_string());
        lines.push("The gate is a floor against accidents, not a sandbox: it reads what a call says it will do and cannot see what a program does once it runs. Confinement is the booth's job.".to_string());

        Posture { mode, lines }
    }

    // -- stages 1 to 5 -------------------------------------------------------------------------

    async fn before_hooks(
        &self,
        request: &GateRequest<'_>,
        input: &Value,
        facts: &CallFacts,
    ) -> Verdict {
        if self.inner.mode == GateMode::Bypass {
            return Verdict {
                records: vec![GateRecord::new(
                    "edit_policy",
                    RecordOutcome::Allow,
                    "bypass mode: nothing is checked",
                    json!({"mode": "bypass", "action": "allow"}),
                )],
                allowed_by: Some("edit_policy".to_string()),
                ..Verdict::default()
            };
        }

        let floor_input = FloorInput {
            tool: request.call.name.clone(),
            effect: request.spec.effect,
            outside_source: match &request.spec.source {
                ToolSource::Builtin => None,
                ToolSource::Mcp { server } => Some(format!("the MCP server `{server}`")),
                ToolSource::Rack { .. } => Some("the rack".to_string()),
                ToolSource::Pedal { pedal } => Some(format!("the pedal `{pedal}`")),
            },
            facts: facts.clone(),
            cwd: request.cwd.map(Path::to_path_buf),
        };
        let inner = Arc::clone(&self.inner);
        let joined = tokio::task::spawn_blocking(move || inner.floor(&floor_input)).await;
        let mut verdict = match joined {
            Ok(verdict) => verdict,
            Err(error) => {
                // The checks did not finish. Refuse rather than wave the call through.
                let message = "The gate could not finish checking this call, so it was not run. This is a fault in the gate, not in the call. Tell the person.".to_string();
                return Verdict {
                    records: vec![GateRecord::block(
                        "gate.error",
                        BlockCode::GateFailed,
                        format!("the blocking checks did not finish: {error}"),
                        Value::Null,
                    )],
                    refusal: Some(Refusal {
                        code: BlockCode::GateFailed,
                        message,
                        by: "gate.error".to_string(),
                    }),
                    ..Verdict::default()
                };
            }
        };
        if verdict.refusal.is_some() {
            return verdict;
        }

        // Stage 5: rules.
        if let Some(found) = self
            .inner
            .rules
            .first_match(&request.call.name, input, request.caller)
        {
            self.apply_rule(request, input, found, &mut verdict).await;
        }
        verdict
    }

    async fn apply_rule(
        &self,
        request: &GateRequest<'_>,
        input: &Value,
        found: RuleMatch,
        verdict: &mut Verdict,
    ) {
        let tool = &request.call.name;
        let index = found.index;

        match found.action {
            RuleAction::Allow => waive(
                verdict,
                "rule.allow",
                format!("rule {index} allows `{tool}`"),
                json!({"index": index}),
            ),
            RuleAction::Ask => {
                verdict.records.push(GateRecord::new(
                    "rule.ask",
                    RecordOutcome::Ask,
                    format!("rule {index} says to ask about `{tool}`"),
                    json!({"index": index}),
                ));
                verdict.asks.push(AskReason {
                    kind: AskKind::Rule,
                    event: "rule.ask".to_string(),
                    text: format!("rule {index} in your settings says to ask about this"),
                });
            }
            RuleAction::Reject => {
                let message = match &found.message {
                    Some(message) => format!(
                        "Blocked by a rule in the person's settings. `{tool}` did not run. {message}"
                    ),
                    None => format!(
                        "Blocked by a rule in the person's settings (gate.rules[{index}]). `{tool}` did not run. Do not retry it or work around the rule; choose another approach or ask the person."
                    ),
                };
                verdict.records.push(GateRecord::block(
                    "rule.reject",
                    BlockCode::RuleReject,
                    format!("rule {index} rejects `{tool}`"),
                    json!({"index": index}),
                ));
                verdict.refusal = Some(Refusal {
                    code: BlockCode::RuleReject,
                    message,
                    by: "rule.reject".to_string(),
                });
            }
            RuleAction::Delegate => {
                let to = found.to.unwrap_or_default();
                let result = self
                    .inner
                    .runner
                    .run(self.delegate_request(request, input, &to))
                    .await;
                let exit_code = result.as_ref().ok().and_then(|output| output.exit_code);
                let data = json!({"index": index, "to": to, "exit_code": exit_code});
                match result {
                    Ok(output) if output.exit_code == Some(0) => waive(
                        verdict,
                        "rule.delegate",
                        format!("`{to}` (rule {index}) allows `{tool}`"),
                        data,
                    ),
                    Ok(output) if output.exit_code == Some(1) => {
                        verdict.records.push(GateRecord::new(
                            "rule.delegate",
                            RecordOutcome::Ask,
                            format!("`{to}` (rule {index}) says to ask about `{tool}`"),
                            data,
                        ));
                        verdict.asks.push(AskReason {
                            kind: AskKind::Delegate,
                            event: "rule.delegate".to_string(),
                            text: format!("your permission program `{to}` says to ask about this"),
                        });
                    }
                    Ok(output) => {
                        // Status 2 or more rejects. A program ended by a signal gave no answer,
                        // and no answer is not permission.
                        let (code, why) = match output.exit_code {
                            Some(status) => (
                                BlockCode::DelegateReject,
                                format!("rejected this call (exit status {status})"),
                            ),
                            None => (
                                BlockCode::DelegateFailed,
                                "was ended by a signal before it answered".to_string(),
                            ),
                        };
                        let said = output.stderr.trim();
                        let said = if said.is_empty() {
                            "It gave no reason.".to_string()
                        } else {
                            format!("It said: {}", clip(said, 4000))
                        };
                        verdict.records.push(GateRecord::block(
                            "rule.delegate",
                            code,
                            format!("`{to}` (rule {index}) {why}"),
                            data,
                        ));
                        verdict.refusal = Some(Refusal {
                            code,
                            message: format!(
                                "Blocked: the person's permission program `{to}` {why}. `{tool}` did not run. {said}"
                            ),
                            by: "rule.delegate".to_string(),
                        });
                    }
                    Err(error) => {
                        verdict.records.push(GateRecord::block(
                            "rule.delegate",
                            BlockCode::DelegateFailed,
                            format!("rule {index}: {error}"),
                            data,
                        ));
                        verdict.refusal = Some(Refusal {
                            code: BlockCode::DelegateFailed,
                            message: format!(
                                "Blocked: the person's settings hand this decision to the program `{to}`, and it could not be asked ({error}). Without its answer `{tool}` may not run. Tell the person their permission program is not working."
                            ),
                            by: "rule.delegate".to_string(),
                        });
                    }
                }
            }
        }
    }

    fn delegate_request(&self, request: &GateRequest<'_>, input: &Value, to: &str) -> RunRequest {
        let program = match to.strip_prefix("~/") {
            Some(rest) => self
                .inner
                .world
                .home
                .join(rest)
                .to_string_lossy()
                .into_owned(),
            None => to.to_string(),
        };
        let mut env = vec![
            (env_name("TOOL_NAME"), request.call.name.clone()),
            // The names other agents' permission helpers already read.
            ("AGENT_TOOL_NAME".to_string(), request.call.name.clone()),
            ("AGENT".to_string(), recode_core::names::BIN.to_string()),
            (
                env_name("GATE_CONTEXT"),
                request.caller.as_str().to_string(),
            ),
        ];
        if let Some(take) = request.take {
            env.push((env_name("TAKE_ID"), take.to_string()));
        }
        if let Some(root) = self.inner.world.roots_shown.first() {
            env.push((env_name("PROJECT_DIR"), root.to_string_lossy().into_owned()));
        }
        RunRequest {
            invocation: Invocation::Program {
                program,
                args: Vec::new(),
            },
            env,
            stdin: input.to_string().into_bytes(),
            cwd: self.hook_cwd(request.cwd),
            timeout: DELEGATE_TIMEOUT,
        }
    }

    // -- stage 6 -------------------------------------------------------------------------------

    fn hook_cwd(&self, cwd: Option<&Path>) -> Option<PathBuf> {
        self.inner
            .world
            .roots_shown
            .first()
            .cloned()
            .or_else(|| cwd.map(Path::to_path_buf))
    }

    fn scene_payload(&self, scene: &HookScene<'_>) -> Map<String, Value> {
        let mut payload = Map::new();
        if let Some(cwd) = scene.cwd {
            payload.insert(
                "cwd".to_string(),
                Value::String(cwd.to_string_lossy().into_owned()),
            );
        }
        payload.insert(
            "context".to_string(),
            Value::String(scene.caller.as_str().to_string()),
        );
        if let Some(take) = scene.take {
            payload.insert("take".to_string(), Value::String(take.to_string()));
        }
        payload
    }

    async fn run_hooks(
        &self,
        event: HookEvent,
        tool: Option<&str>,
        payload: Map<String, Value>,
        scene: &HookScene<'_>,
        accept_updates: bool,
    ) -> HookOutcome {
        if self.inner.hooks.count(event, tool) == 0 {
            return HookOutcome::default();
        }
        let mut env = vec![(env_name("GATE_CONTEXT"), scene.caller.as_str().to_string())];
        if let Some(tool) = tool {
            env.push((env_name("TOOL_NAME"), tool.to_string()));
        }
        if let Some(root) = self.inner.world.roots_shown.first() {
            env.push((env_name("PROJECT_DIR"), root.to_string_lossy().into_owned()));
        }
        self.inner
            .hooks
            .run(
                self.inner.runner.as_ref(),
                HookRun {
                    event,
                    tool,
                    payload,
                    env: &env,
                    cwd: self.hook_cwd(scene.cwd),
                    accept_updates,
                },
            )
            .await
    }

    async fn pre_tool_hooks(&self, request: &GateRequest<'_>) -> HookOutcome {
        let scene = HookScene {
            caller: request.caller,
            cwd: request.cwd,
            take: request.take,
        };
        let mut payload = self.scene_payload(&scene);
        let call = request.call;
        payload.insert("tool_name".to_string(), Value::String(call.name.clone()));
        payload.insert("tool_input".to_string(), call.input.clone());
        payload.insert("tool_call_id".to_string(), Value::String(call.id.clone()));
        self.run_hooks(
            HookEvent::PreToolUse,
            Some(&call.name),
            payload,
            &scene,
            request.refacts.is_some(),
        )
        .await
    }

    // -- the ending ----------------------------------------------------------------------------

    fn settle(
        &self,
        request: &GateRequest<'_>,
        mut verdict: Verdict,
        changed: Option<(Value, String, CallFacts)>,
        mut outcome: GateOutcome,
    ) -> GateOutcome {
        let tool = &request.call.name;
        // Reasons quote paths and commands the model wrote. Each stays on its own line, so
        // nothing in them can pass for a line of the gate's.
        for reason in &mut verdict.asks {
            reason.text = one_line(&reason.text);
        }
        let (changed_input, facts): (Option<(Value, String)>, CallFacts) = match changed {
            Some((input, by, facts)) => (Some((input, by)), facts),
            None => (None, request.facts.clone()),
        };
        let allow = |changed: Option<(Value, String)>| match changed {
            Some((input, by)) => Decision::AllowModified { input, by },
            None => Decision::Allow,
        };

        if verdict.asks.is_empty() {
            outcome.decided_by = match (&changed_input, verdict.allowed_by) {
                (Some(_), _) => HookEvent::PreToolUse.record_name(),
                (None, Some(event)) => event,
                (None, None) => "edit_policy".to_string(),
            };
            outcome.decision = allow(changed_input);
            return outcome;
        }

        // Something wants the person asked. A remembered approval may answer for them.
        let asked_by: Vec<&str> = verdict.asks.iter().map(|r| r.event.as_str()).collect();
        let key = facts.command.as_ref().map(|command| CommandKey {
            tool: tool.clone(),
            command: command.clone(),
            cwd: facts
                .command_cwd
                .clone()
                .or_else(|| request.cwd.map(Path::to_path_buf)),
        });
        let approvals = &self.inner.approvals;
        if key.as_ref().is_some_and(|key| approvals.has_command(key)) {
            outcome.records.push(GateRecord::new(
                "approval.command",
                RecordOutcome::Allow,
                "the person already allowed this exact command for the rest of the take",
                json!({"waived": asked_by}),
            ));
            outcome.decided_by = "approval.command".to_string();
            outcome.decision = allow(changed_input);
            return outcome;
        }
        let only_mode = verdict
            .asks
            .iter()
            .all(|reason| reason.kind == AskKind::Mode);
        if only_mode && approvals.has_tool(tool) {
            outcome.records.push(GateRecord::new(
                "approval.tool",
                RecordOutcome::Allow,
                format!("the person already allowed `{tool}` for the rest of the take"),
                json!({"waived": asked_by}),
            ));
            outcome.decided_by = "approval.tool".to_string();
            outcome.decision = allow(changed_input);
            return outcome;
        }

        if !request.can_ask {
            let why: Vec<&str> = verdict.asks.iter().map(|r| r.text.as_str()).collect();
            let (who, next) = match request.caller {
                Caller::Overdub => (
                    "This is an overdub and nobody is watching it, so the question cannot be put to the person.",
                    "Do not retry it. Finish what you can without it, and say in your report that this step needs the person's approval.",
                ),
                Caller::Main => (
                    "Nobody can be asked in this session (it is not interactive).",
                    "Do not retry it. Carry on without it, or stop and say that this step needs approval: the person can run interactively, add a gate rule that allows it, or change `gate.mode`.",
                ),
            };
            let message = format!(
                "`{tool}` did not run. It needs the person's approval because {}. {who} {next}",
                why.join("; and because ")
            );
            outcome.records.push(GateRecord::block(
                "ask.unavailable",
                BlockCode::ApprovalUnavailable,
                "the call needs approval and nobody can be asked",
                json!({"context": request.caller.as_str(), "asked_by": asked_by}),
            ));
            outcome.decided_by = "ask.unavailable".to_string();
            outcome.decision = Decision::Block {
                code: BlockCode::ApprovalUnavailable,
                message,
                by: "ask.unavailable".to_string(),
            };
            return outcome;
        }

        outcome.decided_by = verdict
            .asks
            .first()
            .map(|reason| reason.event.clone())
            .unwrap_or_else(|| "edit_policy".to_string());
        let (input, modified_by) = match changed_input {
            Some((input, by)) => (Some(input), Some(by)),
            None => (None, None),
        };
        let shown_input = input.as_ref().unwrap_or(&request.call.input);
        let question = build_question(
            tool,
            shown_input,
            &facts,
            key.as_ref(),
            &verdict.asks,
            only_mode,
            modified_by.as_deref(),
        );
        outcome.decision = Decision::Ask {
            ticket: Box::new(AskTicket {
                question,
                reasons: verdict.asks,
                tool: tool.clone(),
                call_id: request.call.id.clone(),
                input,
                modified_by,
                command: key,
                offers_tool: only_mode,
            }),
        };
        outcome
    }
}

impl Inner {
    /// Stages 1 to 4. Blocking: resolves paths on disk.
    fn floor(&self, input: &FloorInput) -> Verdict {
        let mut verdict = Verdict::default();
        let mode = self.mode;
        let asking = matches!(mode, GateMode::Ask | GateMode::Workspace);
        let world = &self.world;
        let slash = Path::new("/");
        let base = input.cwd.as_deref().unwrap_or(slash);
        let tool = &input.tool;

        // Read the command once; three stages use what it says.
        let command_cwd = input.facts.command_cwd.as_deref().or(input.cwd.as_deref());
        let report = input.facts.command.as_deref().map(|command| {
            let exists = |path: &Path| path.symlink_metadata().is_ok();
            let resolve = |path: &Path| normalize(path, slash).resolved;
            let guarded = |path: &Path| self.guarded.is_guarded(path);
            inspect(
                command,
                &CommandContext {
                    cwd: command_cwd,
                    home: &world.home,
                    roots: &world.root_forms,
                    temp_dirs: &world.temp_forms,
                    case_insensitive: world.case_insensitive,
                    exists: &exists,
                    resolve: &resolve,
                    guarded: &guarded,
                },
            )
        });

        let mut writes: Vec<NormalPath> = Vec::new();
        let mut seen: HashSet<NormalPath> = HashSet::new();
        let reported = input.facts.writes.iter();
        let visible = report.iter().flat_map(|report| report.writes.iter());
        for path in reported.chain(visible) {
            let path = normalize(path, base);
            if seen.insert(path.clone()) {
                writes.push(path);
            }
        }

        // Stage 1: workspace guard.
        let outside: Vec<String> = writes
            .iter()
            .filter(|path| !world.inside(path))
            .map(|path| path.lexical.display().to_string())
            .collect();
        if !outside.is_empty() {
            let shown = list(&outside, 4);
            let data = json!({"paths": outside, "mode": mode_name(mode)});
            if asking {
                verdict.records.push(GateRecord::new(
                    "workspace.guard",
                    RecordOutcome::Ask,
                    format!("`{tool}` would write outside the project: {shown}"),
                    data,
                ));
                verdict.asks.push(AskReason {
                    kind: AskKind::OutsideWorkspace,
                    event: "workspace.guard".to_string(),
                    text: format!("it writes outside the project: {shown}"),
                });
            } else {
                verdict.records.push(GateRecord::new(
                    "workspace.guard",
                    RecordOutcome::Note,
                    format!("`{tool}` writes outside the project ({shown}); free mode allows it"),
                    data,
                ));
            }
        }

        // Stage 2: guarded files.
        if let Some(hit) = writes.iter().find_map(|path| self.guarded.check(path)) {
            let path = hit.path.display().to_string();
            let lift = if hit.category == "settings" {
                format!(
                    "They listed it themselves under `gate.guarded_files` (`{}`) and can take it off that list.",
                    hit.pattern
                )
            } else {
                format!(
                    "They can lift the guard by adding `{path}` (or the category name `{}`) to `gate.unguarded_files` in settings.",
                    hit.category
                )
            };
            verdict.records.push(GateRecord::block(
                "guardrail.block",
                BlockCode::GuardedFile,
                format!("`{tool}` would write the guarded file `{path}`"),
                json!({"path": path, "category": hit.category, "pattern": hit.pattern}),
            ));
            verdict.refusal = Some(Refusal {
                code: BlockCode::GuardedFile,
                message: format!(
                    "Blocked: `{tool}` would write `{path}`, which is a guarded file ({}). Nothing was written. Do not try to change this file another way. If the change is needed, tell the person exactly what to change: they can make the edit themselves. {lift}",
                    hit.what
                ),
                by: "guardrail.block".to_string(),
            });
            verdict.command = report;
            return verdict;
        }
        if self.deny_secret_reads {
            let mut read_paths: Vec<NormalPath> = Vec::new();
            let mut seen_reads: HashSet<NormalPath> = HashSet::new();
            for path in &input.facts.reads {
                let normal = normalize(path, base);
                if seen_reads.insert(normal.clone()) {
                    read_paths.push(normal);
                }
            }
            if let Some(command) = input.facts.command.as_deref() {
                for operand in command_operand_paths(command, &world.home) {
                    let normal = normalize(Path::new(&operand), base);
                    if seen_reads.insert(normal.clone()) {
                        read_paths.push(normal);
                    }
                }
            }
            if let Some(hit) = read_paths
                .iter()
                .find_map(|path| self.guarded.check_secret_read(path))
            {
                let path = hit.path.display().to_string();
                verdict.records.push(GateRecord::block(
                    "guardrail.block",
                    BlockCode::GuardedFile,
                    format!("`{tool}` would read the guarded secret file `{path}`"),
                    json!({"path": path, "category": hit.category, "pattern": hit.pattern, "access": "read"}),
                ));
                verdict.refusal = Some(Refusal {
                    code: BlockCode::GuardedFile,
                    message: format!(
                        "Blocked: `{tool}` would read `{path}`, which is a guarded secret file ({}). Nothing was read. Do not inspect this file or try to read it another way.",
                        hit.what
                    ),
                    by: "guardrail.block".to_string(),
                });
                verdict.command = report;
                return verdict;
            }
        }

        // Stage 3: command guard.
        if let Some(report) = &report {
            let worst = report
                .findings
                .iter()
                .find(|finding| finding.class == report.class);
            let findings: Vec<Value> = report
                .findings
                .iter()
                .map(|f| json!({"class": f.class.as_str(), "category": f.category, "reason": f.reason}))
                .collect();
            let data = json!({
                "class": report.class.as_str(),
                "findings": findings,
                "uncertain": report.uncertain,
            });
            if self.block_git_push && report_contains_git_push(report) {
                verdict.records.push(GateRecord::block(
                    "command_guard.block",
                    BlockCode::OutwardCommandBlocked,
                    "git push is blocked by policy (--no-push / --full-auto)",
                    data,
                ));
                verdict.refusal = Some(Refusal {
                    code: BlockCode::OutwardCommandBlocked,
                    message: "Blocked: `git push` is disabled by `--no-push` / `--full-auto`. Commit locally and let the person push when ready.".to_string(),
                    by: "command_guard.block".to_string(),
                });
                verdict.command = Some(report.clone());
                return verdict;
            }
            if self.block_giant_dumps
                && let Some(command_line) = input.facts.command.as_deref()
                && let Some(finding) = crate::dump_guard::inspect_for_giant_dump(command_line, base)
            {
                verdict.records.push(GateRecord::block(
                    "command_guard.block",
                    BlockCode::GiantDumpBlocked,
                    format!("{} — {}", finding.reason, finding.hint),
                    json!({
                        "command": finding.command,
                        "hint": finding.hint,
                    }),
                ));
                verdict.refusal = Some(Refusal {
                    code: BlockCode::GiantDumpBlocked,
                    message: format!(
                        "Blocked: {} (`{}`). {}.",
                        finding.reason, finding.command, finding.hint
                    ),
                    by: "command_guard.block".to_string(),
                });
                verdict.command = Some(report.clone());
                return verdict;
            }
            match (report.class, worst) {
                (CommandClass::Catastrophic, Some(finding)) => {
                    verdict.records.push(GateRecord::block(
                        "command_guard.block",
                        BlockCode::CatastrophicCommand,
                        format!("catastrophic command: {}", finding.reason),
                        data,
                    ));
                    verdict.refusal = Some(Refusal {
                        code: BlockCode::CatastrophicCommand,
                        message: format!(
                            "Blocked: the command was not run, because {} (`{}`). This is refused in every gate mode except bypass, and no rule or approval can allow it. Do not try to get the same result another way. If you meant something smaller, name the exact paths. If the person really wants this, they can run it themselves.",
                            finding.reason, finding.command
                        ),
                        by: "command_guard.block".to_string(),
                    });
                    verdict.command = Some(report.clone());
                    return verdict;
                }
                (CommandClass::Destructive | CommandClass::Outward, Some(_)) => {
                    let reasons: Vec<String> = report
                        .findings
                        .iter()
                        .map(|finding| format!("{} (`{}`)", finding.reason, finding.command))
                        .collect();
                    if asking {
                        verdict.records.push(GateRecord::new(
                            "command_guard.ask",
                            RecordOutcome::Ask,
                            format!("{} command: {}", report.class.as_str(), reasons.join("; ")),
                            data,
                        ));
                        for reason in reasons {
                            verdict.asks.push(AskReason {
                                kind: AskKind::Command,
                                event: "command_guard.ask".to_string(),
                                text: reason,
                            });
                        }
                    } else {
                        verdict.records.push(GateRecord::new(
                            "command_guard.flag",
                            RecordOutcome::Note,
                            format!(
                                "{} command, allowed in free mode: {}",
                                report.class.as_str(),
                                reasons.join("; ")
                            ),
                            data,
                        ));
                    }
                }
                _ => {}
            }
        }

        // Stage 4: mode.
        // Outside tools can claim to be read-only or report harmless paths, but those claims do
        // not establish what they will do. Only builtin tools can attest their own effect.
        let changes_things = input.effect != Effect::ReadOnly || input.outside_source.is_some();
        let ask = match mode {
            GateMode::Ask if changes_things && input.outside_source.is_some() => {
                input.outside_source.as_ref().map(|source| {
                    format!("`{tool}` comes from {source}; its effects cannot be verified")
                })
            }
            GateMode::Ask if changes_things => Some(format!(
                "ask mode asks about every tool that changes something, and `{tool}` does"
            )),
            GateMode::Workspace if input.outside_source.is_some() => {
                input.outside_source.as_ref().map(|source| {
                    format!(
                        "`{tool}` comes from {source}; its effects cannot be verified to stay inside the project"
                    )
                })
            }
            GateMode::Workspace
                if self.dev_allowlist
                    && !verdict.asks.iter().any(|a| a.kind == AskKind::Command)
                    && input
                        .facts
                        .command
                        .as_deref()
                        .is_some_and(|cmd| !is_safe_dev_command(cmd)) =>
            {
                Some(format!(
                    "`{tool}` runs a shell command outside the safe dev allowlist"
                ))
            }
            _ => None,
        };
        let data = |action: &str| json!({"mode": mode_name(mode), "action": action});
        match ask {
            Some(text) => {
                verdict.records.push(GateRecord::new(
                    "edit_policy",
                    RecordOutcome::Ask,
                    format!("{} mode asks about `{tool}`", mode_name(mode)),
                    data("ask"),
                ));
                verdict.asks.push(AskReason {
                    kind: AskKind::Mode,
                    event: "edit_policy".to_string(),
                    text,
                });
            }
            None => verdict.records.push(GateRecord::new(
                "edit_policy",
                RecordOutcome::Allow,
                format!("{} mode allows `{tool}`", mode_name(mode)),
                data("allow"),
            )),
        }

        verdict.command = report;
        verdict
    }
}

/// The gate's posture, one statement per line. `Display` joins the lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posture {
    /// The gate's mode.
    pub mode: GateMode,
    /// The statements, in reading order. Lines that start with two spaces belong to the line
    /// above them.
    pub lines: Vec<String>,
}

impl std::fmt::Display for Posture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.lines.join("\n"))
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// A stage allows the call outright: every ask raised so far is dropped.
fn waive(verdict: &mut Verdict, event: &str, message: String, mut data: Value) {
    let waived: Vec<String> = verdict
        .asks
        .iter()
        .map(|reason| reason.event.clone())
        .collect();
    if let Some(map) = data.as_object_mut() {
        map.insert("waived".to_string(), json!(waived));
    }
    verdict.asks.clear();
    verdict
        .records
        .push(GateRecord::new(event, RecordOutcome::Allow, message, data));
    verdict.allowed_by = Some(event.to_string());
}

fn refused(mut outcome: GateOutcome, refusal: Refusal) -> GateOutcome {
    outcome.decided_by = refusal.by.clone();
    outcome.decision = Decision::Block {
        code: refusal.code,
        message: refusal.message,
        by: refusal.by,
    };
    outcome
}

fn build_question(
    tool: &str,
    input: &Value,
    facts: &CallFacts,
    key: Option<&CommandKey>,
    reasons: &[AskReason],
    offers_tool: bool,
    modified_by: Option<&str>,
) -> Question {
    let mut detail = String::new();
    let title = match key {
        Some(key) => {
            let shown = clip(&key.command, 4000);
            let fence = fence_for(&shown);
            detail.push_str(&format!("{fence}sh\n{shown}\n{fence}\n"));
            if let Some(cwd) = &key.cwd {
                detail.push_str(&format!("in {}\n", code_span(&cwd.display().to_string())));
            }
            "Run this command?".to_string()
        }
        None => {
            if facts.writes.is_empty() {
                let shown =
                    serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
                let shown = clip(&shown, 1200);
                let fence = fence_for(&shown);
                detail.push_str(&format!("{fence}json\n{shown}\n{fence}\n"));
            } else {
                detail.push_str("It would write:\n");
                for path in facts.writes.iter().take(8) {
                    detail.push_str(&format!("- {}\n", code_span(&path.display().to_string())));
                }
                if facts.writes.len() > 8 {
                    detail.push_str(&format!("- and {} more\n", facts.writes.len() - 8));
                }
            }
            format!("Allow {}?", one_line(tool))
        }
    };
    detail.push_str("\nWhy you are being asked:\n");
    for reason in reasons {
        detail.push_str(&format!("- {}\n", one_line(&reason.text)));
    }
    if let Some(by) = modified_by {
        detail.push_str(&format!(
            "\nYour hook {} changed the input. What is shown here is what will run.\n",
            code_span(by)
        ));
    }

    let mut options = vec![OPTION_ALLOW_ONCE.to_string()];
    if key.is_some() {
        options.push(OPTION_ALLOW_COMMAND.to_string());
    }
    if offers_tool {
        options.push(option_allow_tool(tool));
    }
    options.push(OPTION_DENY.to_string());
    Question {
        kind: recode_core::QuestionKind::Permission,
        title,
        detail: Some(detail),
        options,
        // Anything typed instead of an option is taken as a "no" and passed to the model, so the
        // person can say what they want done differently.
        allow_other: true,
    }
}

/// `text` with every line break and other control character written out (`\n`, `\u{1b}`), so
/// that it stays on one line wherever it is shown.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{85}') {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` as one Markdown code span: on one line, inside a run of backticks longer than any
/// run in the text itself, so nothing in it can end the span early.
fn code_span(text: &str) -> String {
    let text = one_line(text);
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let ticks = "`".repeat(longest + 1);
    // A span that starts or ends with a backtick needs a space to keep the two runs apart.
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{ticks}{pad}{text}{pad}{ticks}")
}

/// A Markdown code fence longer than any run of backticks in `text`.
fn fence_for(text: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(longest.max(2) + 1)
}

fn list(items: &[String], max: usize) -> String {
    let mut shown: Vec<String> = items.iter().take(max).map(|item| code_span(item)).collect();
    if items.len() > max {
        shown.push(format!("and {} more", items.len() - max));
    }
    shown.join(", ")
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fences_outgrow_the_backticks_inside() {
        assert_eq!(fence_for("ls"), "```");
        assert_eq!(fence_for("echo `date`"), "```");
        assert_eq!(fence_for("cat <<EOF\n```\nEOF"), "````");
        assert_eq!(fence_for("````` five"), "``````");
    }

    #[test]
    fn lists_are_capped() {
        let items: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        assert_eq!(list(&items, 5), "`a`, `b`, `c`");
        assert_eq!(list(&items, 2), "`a`, `b`, and 1 more");
    }

    #[test]
    fn option_text_is_stable() {
        assert_eq!(OPTION_ALLOW_ONCE, "Allow once");
        assert_eq!(
            OPTION_ALLOW_COMMAND,
            "Allow this exact command for the rest of the take"
        );
        assert_eq!(
            option_allow_tool("edit_file"),
            "Allow edit_file for the rest of the take"
        );
        assert_eq!(mode_name(GateMode::Workspace), "workspace");
    }

    #[test]
    fn default_environment_has_temporary_directories() {
        let env = GateEnv::new(vec![PathBuf::from("/w/app")], "/home/ada");
        assert!(!env.temp_dirs.is_empty());
        assert_eq!(env.case_insensitive, None);
        let dirs = Dirs::resolve(|name| (name == "RECODE_HOME").then(|| "/r".to_string())).unwrap();
        let env = GateEnv::from_dirs(vec![], &dirs).with_case_insensitive(true);
        assert_eq!(env.config_dir, Some(PathBuf::from("/r/config")));
        assert_eq!(env.data_dir, Some(PathBuf::from("/r/data")));
        assert_eq!(env.case_insensitive, Some(true));
    }
}

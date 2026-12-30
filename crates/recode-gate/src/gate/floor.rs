//! Stages 1 to 4 of the pipeline: what a call would touch, and whether that is refused or asked about.
//!
//! Blocking: paths are resolved on disk.

use super::{AskKind, AskReason, FloorInput, Inner, Refusal, Verdict, mode_name};
use crate::command::{
    CommandClass, CommandContext, CommandReport, Finding, command_operand_paths, inspect,
    is_safe_dev_command, report_contains_git_push,
};
use crate::error::BlockCode;
use crate::paths::{NormalPath, is_within, normalize};
use crate::question::list;
use crate::record::{GateRecord, RecordOutcome};
use recode_core::Effect;
use recode_core::config::GateMode;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Where a project keeps its own commands (skills). `recode_ext::riffs` looks in the same places.
const COMMAND_FOLDERS: [[&str; 2]; 4] = [
    [".recode", "riffs"],
    [".recode", "skills"],
    [".agents", "skills"],
    [".claude", "skills"],
];
/// How many paths a question names.
const PATHS_SHOWN: usize = 4;

impl Inner {
    /// Whether `path` is in the project or a temporary folder. Of the home folder a part is not, even when the project
    /// holds it (see `home_folder`).
    pub(super) fn inside(&self, path: &NormalPath) -> bool {
        let world = &self.world;
        let within = |dir: &PathBuf| is_within(&path.resolved, dir, world.case_insensitive);
        let home = self.guarded.home_folder();
        let kept = home.filter(|home| home.keeps(&path.resolved));
        let is_project = |root: &PathBuf| within(root) && kept.is_none_or(|home| !home.is_in(root));
        world.roots_resolved.iter().any(is_project) || world.temps_resolved.iter().any(within)
    }
}

/// Why a stage refuses a call.
struct Block {
    by: &'static str,
    code: BlockCode,
    /// For the record.
    reason: String,
    data: Value,
    /// For the model.
    message: String,
}

impl Verdict {
    fn block(&mut self, block: Block) {
        self.records.push(GateRecord::block(
            block.by,
            block.code,
            block.reason,
            block.data,
        ));
        self.refusal = Some(Refusal {
            code: block.code,
            message: block.message,
            by: block.by.to_string(),
        });
    }

    fn note(&mut self, event: &str, outcome: RecordOutcome, reason: String, data: Value) {
        self.records
            .push(GateRecord::new(event, outcome, reason, data));
    }

    fn ask(&mut self, kind: AskKind, event: &str, text: String) {
        self.asks.push(AskReason {
            kind,
            event: event.to_string(),
            text,
        });
    }
}

/// Paths in the order they came, each once.
fn each_once<'a>(paths: impl Iterator<Item = &'a Path>, base: &Path) -> Vec<NormalPath> {
    let mut seen: HashSet<NormalPath> = HashSet::new();
    paths
        .map(|path| normalize(path, base))
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

impl Inner {
    /// Stages 1 to 4.
    pub(super) fn floor(&self, input: &FloorInput) -> Verdict {
        let base = input.cwd.as_deref().unwrap_or(Path::new("/"));
        let report = self.read_command(input);
        let mut verdict = Verdict::default();
        let blocked = self.first_block(input, base, report.as_ref(), &mut verdict);
        match blocked {
            Some(block) => verdict.block(block),
            None => self.mode_stage(input, &mut verdict),
        }
        verdict.command = report;
        verdict
    }

    /// Stages 1 to 3. What they ask or note goes into `verdict`; the first block ends them.
    fn first_block(
        &self,
        input: &FloorInput,
        base: &Path,
        report: Option<&CommandReport>,
        verdict: &mut Verdict,
    ) -> Option<Block> {
        let visible = report.iter().flat_map(|report| report.writes.iter());
        let written = input.facts.writes.iter().chain(visible);
        let writes = each_once(written.map(|path| path.as_path()), base);
        self.workspace_stage(&input.tool, &writes, verdict);
        self.own_command_stage(&input.tool, &writes, verdict);
        self.guarded_write(input, base, &writes)
            .or_else(|| self.guarded_read(input, base))
            .or_else(|| self.command_stage(input, base, report?, verdict))
    }

    /// What the command says it does. More than one stage uses that.
    fn read_command(&self, input: &FloorInput) -> Option<CommandReport> {
        let command = input.facts.command.as_deref()?;
        let world = &self.world;
        let exists = |path: &Path| path.symlink_metadata().is_ok();
        let resolve = |path: &Path| normalize(path, Path::new("/")).resolved;
        let kept = |path: &Path| {
            let home = self.guarded.home_folder();
            home.is_some_and(|home| home.keeps(path))
        };
        let guarded = |path: &Path| self.guarded.is_guarded(path) || kept(path);
        let context = CommandContext {
            cwd: input.facts.command_cwd.as_deref().or(input.cwd.as_deref()),
            home: &world.home,
            roots: &world.root_forms,
            temp_dirs: &world.temp_forms,
            case_insensitive: world.case_insensitive,
            exists: &exists,
            resolve: &resolve,
            guarded: &guarded,
        };
        Some(inspect(command, &context))
    }

    /// Whether the person is asked about what `free` mode only notes.
    fn asks(&self) -> bool {
        matches!(self.mode, GateMode::Ask | GateMode::Workspace)
    }

    /// Stage 1: writes outside the project.
    fn workspace_stage(&self, tool: &str, writes: &[NormalPath], verdict: &mut Verdict) {
        const EVENT: &str = "workspace.guard";
        let outside: Vec<String> = writes
            .iter()
            .filter(|path| !self.inside(path))
            .map(|path| path.lexical.display().to_string())
            .collect();
        if outside.is_empty() {
            return;
        }
        let shown = list(&outside, PATHS_SHOWN);
        let data = json!({"paths": outside, "mode": mode_name(self.mode)});
        if self.asks() {
            let said = format!("`{tool}` would write outside the project: {shown}");
            verdict.note(EVENT, RecordOutcome::Ask, said, data);
            let text = format!("it writes outside the project: {shown}");
            verdict.ask(AskKind::OutsideWorkspace, EVENT, text);
        } else {
            let said =
                format!("`{tool}` writes outside the project ({shown}); free mode allows it");
            verdict.note(EVENT, RecordOutcome::Note, said, data);
        }
    }

    /// Stage 2, for what is not blocked: the project's own commands.
    fn own_command_stage(&self, tool: &str, writes: &[NormalPath], verdict: &mut Verdict) {
        const EVENT: &str = "own_command.guard";
        let inside = writes.iter().filter(|path| self.inside(path));
        let changed: Vec<String> = inside
            .filter(|path| {
                self.is_own_command(&path.lexical) || self.is_own_command(&path.resolved)
            })
            .map(|path| path.lexical.display().to_string())
            .collect();
        if changed.is_empty() {
            return;
        }
        let shown = list(&changed, PATHS_SHOWN);
        let data = json!({"paths": changed, "mode": mode_name(self.mode)});
        if self.asks() {
            let said = format!("`{tool}` would change a command of the project: {shown}");
            verdict.note(EVENT, RecordOutcome::Ask, said, data);
            let text = format!(
                "it changes a command (skill) of this project, so what runs when you type it later: {shown}"
            );
            verdict.ask(AskKind::OwnCommand, EVENT, text);
        } else {
            let said =
                format!("`{tool}` changes a command of the project ({shown}); free mode allows it");
            verdict.note(EVENT, RecordOutcome::Note, said, data);
        }
    }

    fn is_own_command(&self, path: &Path) -> bool {
        let same = |a: &str, b: &str| match self.world.case_insensitive {
            true => a.eq_ignore_ascii_case(b),
            false => a == b,
        };
        let parts: Vec<_> = path.iter().filter_map(|part| part.to_str()).collect();
        parts.windows(2).any(|pair| {
            let is = |folder: &[&str; 2]| same(pair[0], folder[0]) && same(pair[1], folder[1]);
            COMMAND_FOLDERS.iter().any(is)
        })
    }

    /// Stage 2: guarded files. Of a command, only what it says it writes is known.
    fn guarded_write(
        &self,
        input: &FloorInput,
        base: &Path,
        writes: &[NormalPath],
    ) -> Option<Block> {
        let by_tool = input.facts.writes.iter().map(|path| path.as_path());
        let by_tool = each_once(by_tool, base);
        let by_tool = by_tool
            .iter()
            .find_map(|path| self.guarded.check_for_file_tool(path));
        let hit = by_tool.or_else(|| {
            let mut named = writes.iter();
            named.find_map(|path| self.guarded.check_named_by_command(path))
        })?;
        let (tool, path) = (&input.tool, hit.path.display().to_string());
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
        Some(Block {
            by: "guardrail.block",
            code: BlockCode::GuardedFile,
            reason: format!("`{tool}` would write the guarded file `{path}`"),
            data: json!({"path": path, "category": hit.category, "pattern": hit.pattern}),
            message: format!(
                "Blocked: `{tool}` would write `{path}`, which is a guarded file ({}). Nothing was written. Do not try to change this file another way. If the change is needed, tell the person exactly what to change: they can make the edit themselves. {lift}",
                hit.what
            ),
        })
    }

    /// Stage 2, for reading: only when the person asked for it.
    fn guarded_read(&self, input: &FloorInput, base: &Path) -> Option<Block> {
        if !self.deny_secret_reads {
            return None;
        }
        let command = input.facts.command.as_deref();
        let operands = command.map(|command| command_operand_paths(command, &self.world.home));
        let operands = operands.unwrap_or_default();
        let reported = input.facts.reads.iter().map(|path| path.as_path());
        let reads = each_once(reported.chain(operands.iter().map(Path::new)), base);
        let hit = reads
            .iter()
            .find_map(|path| self.guarded.check_secret_read(path))?;
        let (tool, path) = (&input.tool, hit.path.display().to_string());
        Some(Block {
            by: "guardrail.block",
            code: BlockCode::GuardedFile,
            reason: format!("`{tool}` would read the guarded secret file `{path}`"),
            data: json!({"path": path, "category": hit.category, "pattern": hit.pattern, "access": "read"}),
            message: format!(
                "Blocked: `{tool}` would read `{path}`, which is a guarded secret file ({}). Nothing was read. Do not inspect this file or try to read it another way.",
                hit.what
            ),
        })
    }

    /// Stage 3: what the command does.
    fn command_stage(
        &self,
        input: &FloorInput,
        base: &Path,
        report: &CommandReport,
        verdict: &mut Verdict,
    ) -> Option<Block> {
        let data = seen_in(report);
        if self.block_git_push && report_contains_git_push(report) {
            return Some(Block {
                by: "command_guard.block",
                code: BlockCode::OutwardCommandBlocked,
                reason: "git push is blocked by policy (--no-push / --full-auto)".to_string(),
                data,
                message: "Blocked: `git push` is disabled by `--no-push` / `--full-auto`. Commit locally and let the person push when ready.".to_string(),
            });
        }
        if let Some(block) = self.giant_dump(input, base) {
            return Some(block);
        }
        let worst = report
            .findings
            .iter()
            .find(|finding| finding.class == report.class)?;
        match report.class {
            CommandClass::Catastrophic => Some(catastrophic(worst, data)),
            CommandClass::Destructive | CommandClass::Outward => {
                self.risky_command(report, data, verdict);
                None
            }
            CommandClass::Unknown => None,
        }
    }

    fn giant_dump(&self, input: &FloorInput, base: &Path) -> Option<Block> {
        let command = input.facts.command.as_deref();
        let command = command.filter(|_| self.block_giant_dumps)?;
        let finding = crate::dump_guard::inspect_for_giant_dump(command, base)?;
        Some(Block {
            by: "command_guard.block",
            code: BlockCode::GiantDumpBlocked,
            reason: format!("{} — {}", finding.reason, finding.hint),
            data: json!({"command": finding.command, "hint": finding.hint}),
            message: format!(
                "Blocked: {} (`{}`). {}.",
                finding.reason, finding.command, finding.hint
            ),
        })
    }

    /// A command that loses work or acts outside this machine.
    fn risky_command(&self, report: &CommandReport, data: Value, verdict: &mut Verdict) {
        const EVENT: &str = "command_guard.ask";
        let class = report.class.as_str();
        let findings = report.findings.iter();
        let reasons: Vec<String> = findings
            .map(|finding| format!("{} (`{}`)", finding.reason, finding.command))
            .collect();
        let all = reasons.join("; ");
        if !self.asks() {
            let said = format!("{class} command, allowed in free mode: {all}");
            verdict.note("command_guard.flag", RecordOutcome::Note, said, data);
            return;
        }
        let said = format!("{class} command: {all}");
        verdict.note(EVENT, RecordOutcome::Ask, said, data);
        for reason in reasons {
            verdict.ask(AskKind::Command, EVENT, reason);
        }
    }

    /// Stage 4: the mode.
    fn mode_stage(&self, input: &FloorInput, verdict: &mut Verdict) {
        const EVENT: &str = "edit_policy";
        let (tool, mode) = (&input.tool, mode_name(self.mode));
        let data = |action: &str| json!({"mode": mode, "action": action});
        match self.asked_by_mode(input, verdict) {
            Some(text) => {
                let said = format!("{mode} mode asks about `{tool}`");
                verdict.note(EVENT, RecordOutcome::Ask, said, data("ask"));
                verdict.ask(AskKind::Mode, EVENT, text);
            }
            None => {
                let said = format!("{mode} mode allows `{tool}`");
                verdict.note(EVENT, RecordOutcome::Allow, said, data("allow"));
            }
        }
    }

    /// Why the mode asks about this call, if it does.
    fn asked_by_mode(&self, input: &FloorInput, verdict: &Verdict) -> Option<String> {
        let tool = &input.tool;
        // Outside tools can claim to be read-only or report harmless paths, but those claims do not establish what they
        // will do. Only builtin tools can attest their own effect.
        match (self.mode, &input.outside_source) {
            (GateMode::Ask, Some(source)) => Some(format!(
                "`{tool}` comes from {source}; its effects cannot be verified"
            )),
            (GateMode::Ask, None) if input.effect != Effect::ReadOnly => Some(format!(
                "ask mode asks about every tool that changes something, and `{tool}` does"
            )),
            (GateMode::Workspace, Some(source)) => Some(format!(
                "`{tool}` comes from {source}; its effects cannot be verified to stay inside the project"
            )),
            (GateMode::Workspace, None) if self.dev_allowlist => {
                let command = input.facts.command.as_deref()?;
                let is_asked = verdict.asks.iter().any(|ask| ask.kind == AskKind::Command);
                (!is_asked && !is_safe_dev_command(command)).then(|| {
                    format!("`{tool}` runs a shell command outside the safe dev allowlist")
                })
            }
            _ => None,
        }
    }
}

/// What the record of a command says about it.
fn seen_in(report: &CommandReport) -> Value {
    let findings = report.findings.iter();
    let findings: Vec<Value> = findings
        .map(|f| json!({"class": f.class.as_str(), "category": f.category, "reason": f.reason}))
        .collect();
    json!({
        "class": report.class.as_str(),
        "findings": findings,
        "uncertain": report.uncertain,
    })
}

fn catastrophic(finding: &Finding, data: Value) -> Block {
    Block {
        by: "command_guard.block",
        code: BlockCode::CatastrophicCommand,
        reason: format!("catastrophic command: {}", finding.reason),
        data,
        message: format!(
            "Blocked: the command was not run, because {} (`{}`). This is refused in every gate mode except bypass, and no rule or approval can allow it. Do not try to get the same result another way. If you meant something smaller, name the exact paths. If the person really wants this, they can run it themselves.",
            finding.reason, finding.command
        ),
    }
}

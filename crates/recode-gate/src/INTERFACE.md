# recode-gate: interface

The gate decides what happens to a tool call before it runs. It does not run tools, write the
tape, or talk to the person. You give it a call; it gives back a decision and records.

Depends on `recode-core` only. Everything below is re-exported from the crate root unless a
module path is shown.

## The usual flow

```rust
// Once per take. Blocking (a few stat calls): do it at take start.
let gate = Gate::new(&settings.gate, GateEnv::from_dirs(roots, &dirs))?;

// Per tool call.
let facts = tool.facts(&call.input, &cwd);
let refacts = |input: &Value| tool.facts(input, &cwd);
let request = GateRequest::new(&call, &spec, &facts)
    .caller(Caller::Main)        // or Caller::Overdub
    .can_ask(true)               // false: one-shot, or an overdub nobody watches
    .cwd(&cwd)
    .take(&take_id)
    .refacts(&refacts);          // lets a hook change the input
let outcome = gate.check(request).await;

for record in &outcome.records { /* append to the tape under record.event */ }
// outcome.context: text from hooks to give the model with the tool result
// outcome.warnings: show to the person

match outcome.decision {
    Decision::Allow => { /* run with call.input */ }
    Decision::AllowModified { input, by } => { /* run with `input` */ }
    Decision::Ask { ticket } => {
        let answer = host.ask(ticket.question.clone()).await;
        let resolution = gate.resolve(&ticket, &answer);   // Allow, AllowModified or Block
        /* tape: resolution.record */
    }
    Decision::Block { code, message, by } => { /* tool result: is_error, text = message */ }
}
```

`outcome.verdict()` gives the `recode_core::GateVerdict` for `AgentEvent::Gate`.
`outcome.decided_by` is the tape event of the stage that settled it.

## Building a gate

| Item | What it is |
| --- | --- |
| `GateEnv { roots, home, temp_dirs, config_dir, data_dir, case_insensitive }` | Where the gate stands. `GateEnv::new(roots, home)` uses the system temp dir and `/tmp`. `GateEnv::from_dirs(roots, &Dirs)` also sets the product's settings and data directories, which are then guarded. `.with_temp_dirs(..)`, `.with_case_insensitive(bool)`. `case_insensitive: None` probes the first root. A temp dir that is not absolute, is `/`, or holds the home directory is ignored (an empty `TMPDIR` would otherwise make every path "temporary"); `posture()` lists what was ignored. |
| `Gate::new(&GateSettings, GateEnv) -> Result<Gate, GateError>` | Real child processes for hooks and delegates. |
| `Gate::builder(&settings, env).runner(Arc<dyn ProgramRunner>).approvals(Approvals).build()` | Inject a runner (tests) or share approvals. |
| `GateError` | `BadRule { index, reason }` (`bad_gate_rule`), `BadHook { index, reason }` (`bad_gate_hook`), `BadGlob { pattern, reason }` (`bad_guarded_glob`). The gate refuses to build rather than skip a rule. |

`Gate` is `Clone` (shared `Arc`), `Send + Sync`, and fixed once built. To change mode or rules
mid-take, build a new one with `.approvals(old.approvals().clone())`.

## Checking a call

`Gate::check(GateRequest) -> GateOutcome` (async, never fails, needs a tokio runtime).

`GateOutcome { decision, decided_by, records, context, warnings, command }`

| `Decision` | Meaning |
| --- | --- |
| `Allow` | Run it. |
| `AllowModified { input, by }` | A `PreToolUse` hook changed the input and the new input passed stages 1 to 5 again. |
| `Ask { ticket: Box<AskTicket> }` | Show `ticket.question` (`recode_core::Question`), then call `resolve`. |
| `Block { code: BlockCode, message, by }` | Do not run. `message` is written for the model. |

`BlockCode` (stable strings via `as_str()` / `Coded::code()`): `guarded_file`,
`catastrophic_command`, `rule_reject`, `delegate_reject`, `delegate_failed`, `hook_block`,
`denied`, `approval_unavailable`, `gate_failed`.

Stage order, first block wins: workspace guard, guarded files, command guard, mode, rules,
hooks; then a request to leave the sandbox; then remembered approvals; then ask or (when
`can_ask` is false) block.

`CallFacts::outside_sandbox` says the call asks to run outside the sandbox. The gate does not
know whether a sandbox is on: the caller sets the fact only when the call would otherwise run
confined. Such a call is put to the person in every mode, `free` and `bypass` included, and no
rule waives it, unless every program on its command line is covered by an "always allow" answer
(`Approvals::allow_outside_sandbox_program`). An `Allow` for such a call means it may run
unconfined. When nobody can be asked the call is blocked (`approval_unavailable`) with a message
that tells the model to send it again without the request.

`GateRequest::offers_network(true)` adds "allow the network in this folder" to that question. Only
the caller knows whether the network is off and whether such an answer would count, so the gate
offers it only when told to. `Gate::may_leave_sandbox(tool, facts, root)` says whether the person
already let this command out, so a caller can keep any other command inside without a question.

| Mode | Behavior |
| --- | --- |
| `ask` | Asks about every tool whose effect is not `read_only`, every non-builtin tool, plus everything `workspace` asks about. |
| `workspace` | Asks about writes outside roots and temp dirs, destructive and outward commands, and all non-builtin tools because their effects cannot be verified. |
| `free` | Allows all of that and notes it. Guarded files and catastrophic commands are still blocked. |
| `bypass` | Stages 1 to 5 are skipped. Hooks still run. |

Records (`GateRecord { event, outcome, code, message, data }`, serde): `workspace.guard`,
`guardrail.block`, `command_guard.block|ask|flag`, `edit_policy`, `rule.allow|ask|reject`,
`rule.delegate`, `hook.PreToolUse|PostToolUse|UserPromptSubmit|Stop`, `sandbox.leave`,
`approval.command|tool|outside_sandbox`, `ask.allow|deny|unavailable`, `gate.error`.

## Asking and remembering

`AskTicket { question, reasons: Vec<AskReason>, tool, call_id, input, modified_by, command, offers_tool, outside_sandbox_program, offers_network }`

Options in the question, in order: `OPTION_ALLOW_ONCE`; `OPTION_ALLOW_NETWORK` (only for a call
that asks to leave the sandbox, when the caller offers it); `OPTION_ALLOW_COMMAND` (only when the
call has a command); `option_allow_tool(tool)` (only when the mode is the sole reason);
`option_allow_outside_sandbox(program)` (only for a call that asks to leave the sandbox and
names one plain program; `outside_sandbox_option_program` reads the program back);
`OPTION_DENY`. `allow_other` is true: typed text counts as "no" and is passed to the model.

`question.detail` is Markdown. The command is shown whole inside a code fence. Everything else
that quotes the model (paths, the pieces of a command a reason is about) is kept on one line:
line breaks and other control characters are written out as `\n`, `\u{1b}`, and paths sit in
code spans that their own backticks cannot close. `AskReason.text` is one line too. A file name
or an argument cannot add lines of its own to the question.

`Gate::resolve(&AskTicket, &Answer) -> Resolution { decision, record, remembered_outside_sandbox, network_in_folder }`.
Sync. `remembered_outside_sandbox` names the program the person chose to always allow outside
the sandbox, for the caller to save; the gate keeps it for its own lifetime only.
`network_in_folder` means that the call runs in the sandbox with the network on, although the
decision is `Allow` and the call asked to leave; running it there and keeping the answer is the
caller's job, and the gate remembers nothing. Accepts the
option text or `yes/y/ok/allow/approve`. `Dismissed` is `denied`; `Unavailable` is
`approval_unavailable`.

`Approvals` (clone = shared handle): `allow_command(CommandKey { tool, command, cwd })`,
`allow_tool(&str)`, `has_command`, `has_tool`, `commands()`, `tools()`, `clear()`.
An exact-command approval waives every ask for that command. A tool approval waives only the
mode's ask. Neither touches a block. Approvals for a call that leaves the sandbox are kept
apart (`allow_outside_sandbox_command`, `has_outside_sandbox_command`,
`allow_outside_sandbox_program`, `outside_sandbox_programs`): a command allowed inside the
sandbox is asked about again when it asks to leave, and a tool approval never covers leaving.
A remembered program covers a command line only when every program on it is plainly named and
is either remembered or harmless alongside (`cd`, `echo`, `pwd`, `true`, and after a pipe a few
filters with count or letter arguments only), and the shell opens no file for the line; see
`outside_sandbox.rs`. "Always" is offered for the first program on the line that is not allowed
yet. Shells, interpreters, wrappers, launchers and shell builtins are never offered and never
count as allowed (`outside_sandbox::may_always_leave`).

## Rules

Read from `GateSettings.rules`. `Gate::test_rules(tool, &input, caller) -> RuleVerdict`
(`NoOpinion | Allow { index } | Ask { index } | Reject { index, message } | Delegate { index, to }`)
evaluates rules alone and runs nothing.

Delegate protocol: program `to` (no shell, `~/` expanded), tool input as JSON on stdin, env
`RECODE_TOOL_NAME`, `AGENT_TOOL_NAME`, `AGENT=recode`, `RECODE_GATE_CONTEXT=main|overdub`,
`RECODE_TAKE_ID`, `RECODE_PROJECT_DIR`. Exit 0 allow, 1 ask, 2+ reject (stderr is the message).
Cannot run, times out (`DELEGATE_TIMEOUT`, 30 s) or dies by signal: `delegate_failed`.

Lower level: `rules::RuleSet::new(&[GateRule])`, `.first_match(..) -> Option<RuleMatch>`,
`rules::wildcard(pattern, text)`.

## Hooks

`check` runs `PreToolUse` hooks itself. The agent calls the others:

| Call | Returns |
| --- | --- |
| `gate.user_prompt_submit(prompt, &HookScene)` | `HookOutcome` |
| `gate.post_tool_use(&call, &output, &HookScene)` | `HookOutcome` |
| `gate.stop(again, &HookScene)` | `HookOutcome`. `again`: the agent only went on because of such a hook; hooks see it as `stop_hook_active` |

`HookScene { caller, cwd, take }`, or `HookScene::main()`.
`HookOutcome { block: Option<HookBlock { reason, command }>, context, updated_input, updated_by, warnings, records }`.
What a block means is the caller's to apply: do not send the prompt; give the reason to the
model; keep the turn going.

Hook stdin is a JSON object: `hook_event_name`, `context`, and when known `cwd`, `take`,
`tool_name`, `tool_input`, `tool_call_id`, `tool_response { is_error, text, data }`, `prompt`.
Env: `RECODE_HOOK_EVENT`, `RECODE_TOOL_NAME`, `RECODE_GATE_CONTEXT`, `RECODE_PROJECT_DIR`.
Hooks run with `sh -c` in the first root. `hooks::interpret(&Result<RunOutput, RunError>) ->
HookReply` is the protocol on its own.

## Running programs

```rust
#[async_trait]
pub trait ProgramRunner: Send + Sync {
    async fn run(&self, request: RunRequest) -> Result<RunOutput, RunError>;
}
```

`RunRequest { invocation: Invocation::Program { program, args } | Invocation::Shell { command }, env, stdin, cwd, timeout }`,
`RunOutput { exit_code: Option<i32>, stdout, stderr }`,
`RunError::{Spawn, Timeout, Io}` (`program_spawn_failed`, `program_timeout`, `program_io`).
`TokioRunner` is the default. A fake needs only to map `invocation.label()` to a reply.

## Pieces you can use on their own

| Function | Returns | Blocking? |
| --- | --- | --- |
| `paths::normalize(path, cwd)` | `NormalPath { lexical, resolved }` | yes: `lstat` per existing component |
| `paths::lexical_absolute(path, cwd)` | `PathBuf` | no |
| `paths::is_within(path, dir, fold)`, `paths::same_path(a, b, fold)` | `bool` | no |
| `paths::probe_case_insensitive(dir)` | `Option<bool>` | yes: two `stat` calls |
| `command::inspect(command, &CommandContext)` | `CommandReport { class, findings, writes, uncertain }`. At most `command::MAX_FINDINGS` (128) findings, the worst always kept. `writes` are absolute, each once; an operand with a pattern in it (`~/.ssh/*`) is reported as the directory holding the pattern | only through the callbacks in the context |
| `shell::parse(source)` | `shell::Script` (pipelines of simple commands, quoting removed) | no |
| `guarded::GuardedSet::new(&settings, &GuardDirs, fold)`, `.check(&NormalPath)` | `Option<GuardHit { path, category, what, pattern }>` | no |
| `guarded::category_ids()` | names accepted in `gate.unguarded_files` | no |
| `gate.posture()` | `Posture { mode, lines }`, `Display` joins lines | no |

`CommandClass`: `Unknown < Outward < Destructive < Catastrophic`. There is no "safe".

## Threads and blocking

- `Gate::builder(..).build()` and `Gate::new` block briefly (path resolution). Call at take start.
- `Gate::check` runs its disk work inside `spawn_blocking`; await it from any task.
- `resolve`, `test_rules`, `posture` are sync and do no I/O.
- Dropping a `check` future stops a running hook or delegate.

## Not done

- No egress check on outgoing data, no plan mode, no model-judged (`auto`) mode.
- Hooks cannot approve a call (`permissionDecision: allow` is ignored); they block, add context
  or change input.
- No `policy_hash` on hook records.
- No text form of rules and no built-in default rule list; modes and the command guard do that job.
- Reads are not guarded, only writes.
- Writes are seen only where a tool reports them or a command line shows them (redirects, `rm`,
  `cp`, `mv`, `tee`, `touch`, `mkdir`, `ln`, `install`, `dd of=`, `truncate`, `shred`,
  `curl -o`, `wget -O`). `sed -i`, `tar -C`, `git config`, and anything a program does once
  running are not seen.
- A pattern is guarded by its directory only: `rm ~/.ssh/*` is blocked, `rm .env*` in the
  project root is not, because the root itself is not guarded.
- Only the guarded path itself is protected, not the directories above it: `rm -rf` or `mv` of
  a directory that holds a guarded file is a destructive command, not a guarded write.
- The command guard does not follow: variables set by `for`, `read` or another program;
  positional parameters (`sh -c '"$@"' _ rm -rf /`); text a substitution computes rather than
  prints plainly; aliases; scripts on disk; code given to `python -c` and the like. Such lines
  are `unknown`, most of them marked `uncertain`.
- Shells differ about a single quote inside `"${VAR:-..}"`. It is read as current bash and zsh
  read it; bash 3 (macOS `/bin/sh`) reads it as a quote.
- The delegate timeout is fixed at 30 s; there is no setting for it.
- A timed-out hook or delegate is killed alone; processes it started may live on.
- Unix only in practice: hooks run through `sh -c`, and Windows path forms are not handled.
- Pedal verdicts (`synthesize`) are the agent's job, not the gate's.
- Publish and deploy tables cover common tools, not all of them.

//! Building an agent and setting it up before its first turn, and attaching it to a saved take.

use crate::*;

impl Agent {
    /// Create an in-memory conversation. The gate starts in `free` mode, whatever the settings
    /// default is: the agent's own helpers (search subagents, read-only helpers in copies, the
    /// built-in evaluation) rely on it. A front end that runs on the person's project sets the
    /// mode it resolved with [`Agent::set_gate_settings`] before the first turn.
    pub fn new(
        provider: Arc<dyn Provider>,
        model: impl Into<String>,
        root: &Path,
        home: &Path,
    ) -> Result<Self, AgentError> {
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err(AgentError::Project(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "project is not a directory",
            )));
        }
        let settings = GateSettings {
            mode: GateMode::Free,
            ..GateSettings::default()
        };
        let gate = Gate::new(&settings, gate_env(&root, home))?;
        let guarded = gate.guarded();
        let pinned_checkout = recode_tape::checkout::Checkout::open_self_worktree(&root)
            .ok()
            .flatten()
            .map(Arc::new);
        Ok(Self {
            provider,
            model: model.into(),
            root,
            pinned_checkout,
            home: home.to_path_buf(),
            gate,
            guarded,
            ask_first: super::AskFirst::new(settings),
            messages: Vec::new(),
            checked: crate::checked_history::CheckedHistory::default(),
            failed: false,
            reopened_notice: None,
            call_notes: std::sync::Mutex::default(),
            limits: super::TurnLimits::default(),
            tool_choice: super::ToolChoice::default(),
            stop_blocks: 0,
            pending_hook_context: None,
            overdubs_counted: None,
            takes_left: HashMap::new(),
            cancelled_cleanly: false,
            withheld_replies: 0,
            execution: recode_tools::ExecutionOptions::default(),
            outside_sandbox: crate::outside_sandbox::OutsideSandbox::default(),
            session: None,
            history_store: None,
            history_read_enabled: false,
            show_thinking: false,
            stream_deltas: false,
            redact_prose: false,
            offer_choices: true,
            model_stop: None,
            bounce: recode_core::config::BounceSettings {
                enabled: false,
                threshold_percent: 90,
                mode: recode_core::config::BounceMode::Deterministic,
            },
            ultraspeed: false,
            chat_visuals: std::env::var_os(CHAT_VISUALS_ENV).is_some_and(|value| value == "1"),
            max_parallel_tools: 8,
            server_tools: Vec::new(),
            search_is_off: false,
            chart_book: None,
            chart_omitted_reported: 0,
            read_files: std::sync::Mutex::new(std::collections::HashSet::new()),
            read_file_hashes: std::sync::Mutex::new(HashMap::new()),
            read_dedup: std::sync::Mutex::new(read_dedup::ReadSliceCache::default()),
            dedup_unchanged_reads: true,
            allow_followup_effort_shift: false,
            previewed_reviews: std::sync::Mutex::new(std::collections::HashSet::new()),
            notes: std::sync::Mutex::new(String::new()),
            checkpoints: std::sync::Mutex::new(checkpoint::CheckpointStore::default()),
            verify_before_done: false,
            lock_tests: false,
            keep_rolling: None,
            on_refusal: None,
            last_dedicated_tool_failure: std::sync::Mutex::new(None),
            guidance_checked: false,
            pending_guidance: None,
            undo_dir: None,
            riff_commands: None,
            riff_engine: None,
            research_scope: None,
            profile: AgentProfile::Normal,
            normal_turn_request_limit: MAX_REQUESTS_PER_TURN,
            request_cap: None,
            turn_requests_started: 0,
            swarm_write_scope: None,
            budget: None,
            worker_dirs: None,
            delegate_dirs: None,
            edit_delegate_dirs: None,
            parallel_edit_delegation: false,
            background_helpers: false,
            background: std::sync::Mutex::default(),
            delegate_backend: None,
            needle: None,
            request_effort: None,
            request_output_cap: None,
            second_ear_backend: None,
            delegate_verification: None,
            external_cli_worker: None,
            delegate_calls: AtomicUsize::new(0),
            mcp: None,
            mcp_off: Default::default(),
            skills: skills::Skills::default(),
            memory_dir: None,
            pressings: None,
            pressings_server: None,
            checklist_path: None,
            memory_index_snippet: None,
            memory_take: TakeId::new(),
            spend_take: None,
            unplugged: None,
            pause_rx: None,
        })
    }

    /// Anchor host Git reads (`@diff`, `@git`, Second Ear) to `project`'s worktree admin directory
    /// so `<worktree>/.git` is never trusted even if altered before this agent was opened.
    pub fn pin_worktree_in(&mut self, project: &Path) {
        if let Ok(checkout) = recode_tape::checkout::Checkout::open_worktree(project, &self.root) {
            self.pinned_checkout = Some(Arc::new(checkout));
        }
    }

    /// Attach a watch channel that pauses the agent cleanly between steps and tool calls while
    /// `*rx.borrow()` is `true`, without cancelling the active turn.
    pub fn set_pause_receiver(&mut self, rx: tokio::sync::watch::Receiver<bool>) {
        self.pause_rx = Some(rx);
    }

    /// Suspends cleanly while the pause gate is active, waking on resume or cancellation.
    pub(super) async fn wait_if_paused(
        &self,
        cancel: &CancellationToken,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<(), AgentError> {
        let Some(rx) = self.pause_rx.as_ref() else {
            return Ok(());
        };
        let mut rx = rx.clone();
        if !*rx.borrow_and_update() {
            return Ok(());
        }
        on_update(Update::Notice("Agent paused; waiting for resume."));
        loop {
            if !*rx.borrow() {
                on_update(Update::Notice("Agent resumed."));
                return Ok(());
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(crate::check_run::interrupted());
                }
                changed = rx.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Enable opt-in batched reads on local snapshots, using these protected user directories.
    pub fn enable_local_workers(&mut self, dirs: Dirs) {
        self.worker_dirs = Some(dirs);
    }

    /// Enable bounded read-only helpers. A shared request budget is required when they run.
    pub fn enable_readonly_delegation(&mut self, dirs: Dirs) {
        self.delegate_dirs = Some(dirs);
    }

    /// Enable bounded editable helpers that return a diff from a temporary project copy.
    /// A shared request budget is required. No helper change is applied to the source project.
    pub fn enable_edit_delegation(&mut self, dirs: Dirs) {
        self.edit_delegate_dirs = Some(dirs);
    }

    /// Offer `background` on `delegate_investigation` and `delegate_edit`: the helper runs while
    /// the agent keeps working, and its report is delivered before the turn ends. Refused under a
    /// spend ceiling.
    pub fn enable_background_helpers(&mut self) {
        self.background_helpers = true;
    }

    /// Also allow batches of two or three isolated editable helper proposals.
    /// Editable delegation must already be enabled; a shared request budget is required to run.
    pub fn enable_parallel_edit_delegation(&mut self) -> Result<(), AgentError> {
        if self.edit_delegate_dirs.is_none() {
            return Err(AgentError::Session(
                "parallel editable helpers require editable delegation".into(),
            ));
        }
        self.parallel_edit_delegation = true;
        Ok(())
    }

    /// Select up to eight project-relative SKILL.md files before starting a new conversation.
    /// Their redacted snapshots remain fixed for this process; no directory scan or execution is
    /// performed. This does not reselect skills when a saved conversation is resumed.
    pub async fn select_skills(&mut self, paths: Vec<PathBuf>) -> Result<(), AgentError> {
        self.select_skills_inner(paths, None).await
    }

    /// Select the snapshots only when they match an offline review ID for this project.
    pub async fn select_skills_reviewed(
        &mut self,
        paths: Vec<PathBuf>,
        review_id: &str,
    ) -> Result<(), AgentError> {
        if !skills::valid_review_id(review_id) {
            return Err(AgentError::Skill("invalid skill review ID".into()));
        }
        self.select_skills_inner(paths, Some(review_id.to_owned()))
            .await
    }

    async fn select_skills_inner(
        &mut self,
        paths: Vec<PathBuf>,
        expected_review: Option<String>,
    ) -> Result<(), AgentError> {
        if self.session.is_some()
            || !self.messages.is_empty()
            || self.guidance_checked
            || !self.skills.is_empty()
            || !matches!(self.profile, AgentProfile::Normal)
        {
            return Err(AgentError::Skill(
                "select skills once, before starting a new conversation".into(),
            ));
        }
        let root = self.root.clone();
        let skills = tokio::task::spawn_blocking(move || {
            let selected = skills::Skills::select(&root, &paths)?;
            if let Some(expected) = expected_review {
                let report = selected.review(&root)?;
                if report.get("review_id").and_then(Value::as_str) != Some(expected.as_str()) {
                    return Err(
                        "the skill review ID is stale or does not match this project and selection"
                            .into(),
                    );
                }
            }
            Ok(selected)
        })
        .await
        .map_err(|_| AgentError::Skill("the skill reader stopped unexpectedly".into()))?
        .map_err(AgentError::Skill)?;
        self.skills = skills;
        Ok(())
    }

    /// Attach an already-started hub using this agent's exact canonical project root. Its caller
    /// owns its lifecycle. Matching the stored path also keeps project approval keys aligned.
    /// The agent never starts servers, and only its normal profile may use MCP tools.
    pub fn attach_mcp(&mut self, hub: recode_mcp::Hub) -> Result<(), AgentError> {
        if hub.project_root().as_os_str() != self.root.as_os_str() {
            return Err(AgentError::Session(
                "the MCP hub must use the agent's exact canonical project root".into(),
            ));
        }
        self.mcp = Some(hub);
        Ok(())
    }

    /// Set the command confinement to use for this conversation.
    pub fn set_execution_options(&mut self, options: recode_tools::ExecutionOptions) {
        self.execution = options;
    }

    /// Save "always allow this program outside the sandbox" answers in `file`, per project, and
    /// allow what is already saved there for this project. Without it such an answer lasts for
    /// this conversation only.
    pub fn set_outside_sandbox_file(&mut self, file: PathBuf) {
        self.outside_sandbox.set_file(file);
        self.allow_saved_outside_sandbox();
    }

    /// Tell the gate which programs the person already allowed outside the sandbox. A new gate
    /// starts with none, so this follows every gate that is built.
    pub(super) fn allow_saved_outside_sandbox(&self) {
        for program in self.outside_sandbox.allowed(&self.root) {
            self.gate
                .approvals()
                .allow_outside_sandbox_program(&program);
        }
    }

    /// Enable or disable requesting readable thinking/reasoning summaries from providers.
    pub fn set_show_thinking(&mut self, show: bool) {
        self.show_thinking = show;
    }

    /// Enable incremental redacted text/thinking deltas and tool-call drafts during streaming.
    pub fn set_stream_deltas(&mut self, stream: bool) {
        self.stream_deltas = stream;
    }

    /// Enable automatic redaction of recognized credentials inside model text/thinking blocks
    /// even when incremental delta streaming is off (such as `--live-input` and REPL).
    pub fn set_redact_prose(&mut self, redact: bool) {
        self.redact_prose = redact;
    }

    /// Offer the `ask_choice` tool (the default) or not. Front ends that cannot show the person
    /// a multiple-choice question turn it off, and the model then asks in plain text.
    pub fn set_offer_choices(&mut self, offer: bool) {
        self.offer_choices = offer;
    }

    /// Why the model's own reply ended the last turn early: its output limit, a refusal, or a
    /// reason this build does not act on. `None` when the last turn ended any other way,
    /// including when it finished normally, was cancelled or failed before a reply.
    pub fn model_stop(&self) -> Option<&StopReason> {
        self.model_stop.as_ref()
    }

    /// Configure automatic context compaction threshold behavior.
    pub fn set_bounce(&mut self, settings: recode_core::config::BounceSettings) {
        self.bounce = settings;
    }

    /// Enable Bitter-Lesson deterministic memory projection and `recall_search` / `recall_read`
    /// over `<dir>/projects/<slug>/` (plus loading a small static recent `INDEX.md` snippet).
    pub fn set_memory_dir(&mut self, dir: PathBuf) {
        let root_str = self.root.to_string_lossy().into_owned();
        self.memory_index_snippet = recode_tape::memory::recent_index_snippet(&dir, &root_str, 24);
        self.memory_dir = Some(dir);
    }

    /// Offer the Pressings tools, publishing into `press`. Versions the agent makes name the model
    /// as their author.
    pub fn set_pressings(&mut self, press: Arc<recode_press::Press>) {
        self.pressings = Some(Arc::new(pressings::Source::Open(press)));
    }

    /// Offer the Pressings tools, publishing into `<data>/pressings`. The folder is opened, and
    /// made if needed, only when a Pressings tool first runs.
    pub fn set_pressings_folder(&mut self, data: PathBuf) {
        self.pressings = Some(Arc::new(pressings::Source::folder(data)));
    }

    /// Start the Pressings server, if it is not running, before each Pressings call that can
    /// return a link. If it cannot start, the call still runs and its result says so.
    pub fn set_pressings_server(&mut self, start: pressings::StartServer) {
        self.pressings_server = Some(start);
    }

    /// Attach or detach a Markdown Visual QA / Testing Checklist so the agent gets
    /// `checklist_read` and `checklist_update` tools backed by that file. A link on the way to it is followed now, and
    /// none that is made later.
    pub fn set_checklist_path(&mut self, path: Option<PathBuf>) {
        self.checklist_path = path.map(|path| path.canonicalize().unwrap_or(path));
    }

    /// Enable or disable UltraSpeed mode: adds a terse parallel-execution directive to the
    /// static system prefix and raises tool parallelism for read-only batches.
    pub fn set_ultraspeed(&mut self, enabled: bool) {
        self.ultraspeed = enabled;
        if enabled {
            self.max_parallel_tools = self.max_parallel_tools.max(16);
        }
    }

    /// Whether the front end draws ```chart, ```mermaid and ```timeline blocks, so the model is
    /// told about them. Starts from [`CHAT_VISUALS_ENV`], which the dashboard sets.
    pub fn set_chat_visuals(&mut self, enabled: bool) {
        self.chat_visuals = enabled;
    }

    /// Unplugged mode: the model gets a short description of where it runs, `execute_command`
    /// as its only built-in tool, a meter line after each step and its context as a file it may
    /// edit. Everything else stays: the gate, the booth, the run budget, redaction and the
    /// append-only take. The model's effort is not lowered after routine steps, the turn may make
    /// up to 400 requests, and the context is bounced only as a last resort near a full window.
    /// See `docs/UNPLUGGED.md`.
    pub fn set_unplugged(&mut self, enabled: bool) {
        if !enabled {
            self.unplugged = None;
            return;
        }
        if self.unplugged.is_none() {
            self.unplugged = Some(Box::new(unplugged::State::new()));
        }
        self.normal_turn_request_limit = self
            .normal_turn_request_limit
            .max(unplugged::TURN_REQUEST_LIMIT);
    }

    /// Whether unplugged mode is on.
    pub fn is_unplugged(&self) -> bool {
        self.unplugged.is_some()
    }

    /// Require at least one passing verification command after any file edits before the agent
    /// may conclude a turn (nudges at most once per turn with exact modified files).
    pub fn set_verify_before_done(&mut self, enabled: bool) {
        self.verify_before_done = enabled;
    }

    /// Snapshot SHA-256 digests of existing test/verifier files at turn start; automatically
    /// restore tampered test files and reject newly added skip markers before ending a turn.
    pub fn set_lock_tests(&mut self, enabled: bool) {
        self.lock_tests = enabled;
    }

    /// Keep each of this agent's own turns going until a check passes. `None` turns it off.
    /// Helpers never keep rolling.
    pub fn set_keep_rolling(&mut self, keep_rolling: Option<KeepRolling>) {
        self.keep_rolling = keep_rolling;
    }

    /// Route delegated helpers / sub-agents to a separate provider and model while keeping the
    /// orchestrator on its own model.
    pub fn set_delegate_backend(&mut self, provider: Arc<dyn Provider>, model: impl Into<String>) {
        self.delegate_backend = Some((provider, model.into()));
    }

    /// The model helpers use when no helper model was set with
    /// [`Agent::set_delegate_backend`]. Automatic compaction does not use it.
    pub fn set_needle(&mut self, needle: Needle) {
        self.needle = Some(needle);
    }

    /// The model a helper runs on: the chosen helper model, else Needle, else this agent's own.
    pub(crate) fn helper_model(&self) -> needle::HelperModel {
        needle::helper_model(
            self.delegate_backend.as_ref(),
            self.needle.as_ref(),
            (&self.provider, &self.model),
        )
    }

    /// `output`, lowered to this agent's output cap when it has one.
    pub(crate) fn capped_output(&self, output: u32) -> u32 {
        self.request_output_cap
            .map_or(output, |cap| output.min(cap))
    }

    /// Build a helper agent on `helper`, asking with its effort and output cap.
    pub(crate) fn helper_agent(
        &self,
        helper: needle::HelperModel,
        root: &Path,
    ) -> Result<Agent, AgentError> {
        let mut agent = Agent::new_helper(helper, root, &self.home, self.spend_target())?;
        agent.tool_choice = self.tool_choice.clone();
        Ok(agent)
    }

    /// A helper agent on `helper` rooted at `root`, whose requests count against `spend`.
    pub(crate) fn new_helper(
        helper: needle::HelperModel,
        root: &Path,
        home: &Path,
        spend: Option<budget::SpendTarget>,
    ) -> Result<Agent, AgentError> {
        let mut agent = Agent::new(helper.provider, helper.model, root, home)?;
        agent.request_effort = helper.effort;
        agent.request_output_cap = helper.max_output_tokens;
        agent.spend_take = spend;
        // A helper reports to the agent that started it, not to the chat.
        agent.chat_visuals = false;
        Ok(agent)
    }

    /// The saved take this agent's requests count against in the store: its own, or for a helper,
    /// the take of the agent that started it. `None` without a saved take.
    pub(crate) fn spend_target(&self) -> Option<budget::SpendTarget> {
        match &self.session {
            Some(session) => Some(budget::SpendTarget {
                store: session.store.clone(),
                take: session.take.clone(),
            }),
            None => self.spend_take.clone(),
        }
    }

    /// Route automatic end-of-turn adversarial diff review (`Second Ear`, `pr-brief` contract)
    /// to a separate partner provider and model whenever files are modified.
    pub fn set_second_ear_backend(
        &mut self,
        provider: Arc<dyn Provider>,
        model: impl Into<String>,
    ) {
        self.second_ear_backend = Some((provider, model.into()));
    }

    /// Enable verified post-condition checks (with optional model escalation on failure) for
    /// editable delegated sub-agents.
    pub fn set_delegate_verification(&mut self, config: DelegateVerificationConfig) {
        self.delegate_verification = Some(config);
    }

    /// Route delegated sub-agents to an installed external CLI worker (`claude` / `codex`)
    /// inside isolated snapshot directories.
    pub fn set_external_cli_worker(&mut self, config: cli_worker::ExternalCliWorkerConfig) {
        self.external_cli_worker = Some(config);
    }

    /// Recover from a turn that stopped solely due to user cancellation, allowing follow-up
    /// turns without resetting unknown-outcome or redaction safety stops.
    pub fn recover_cancelled_turn(&mut self) -> bool {
        if self.failed && self.cancelled_cleanly {
            self.failed = false;
            self.cancelled_cleanly = false;
            true
        } else {
            false
        }
    }

    /// The active conversation's take ID (persisted take ID or in-memory take ID).
    pub fn current_take_id(&self) -> TakeId {
        self.session
            .as_ref()
            .map(|session| session.take.clone())
            .unwrap_or_else(|| self.memory_take.clone())
    }

    /// Set the upper bound for concurrent `ReadOnly` built-in tool executions per batch.
    pub fn set_max_parallel_tools(&mut self, max: usize) {
        self.max_parallel_tools = max.max(1);
    }

    /// Configure provider-executed server tools (such as web search) sent with each model request.
    pub fn set_server_tools(&mut self, tools: Vec<recode_core::ServerTool>) {
        self.server_tools = tools;
    }

    /// Share a model request budget with this agent and, optionally, other agents.
    pub fn set_budget(&mut self, budget: Arc<budget::RunBudget>) {
        self.budget = Some(budget);
    }

    /// Raise the normal agent's per-turn request ceiling. This does not change a shared budget
    /// or the fixed swarm-role limits. Callers should set a budget for their intended total.
    pub(crate) fn turn_request_limit(&self) -> usize {
        let mut limit = self.profile.request_limit(self.normal_turn_request_limit);
        // A keep-rolling turn ends on its time limit; this keeps it finite all the same.
        if self.keep_rolling.is_some() && matches!(self.profile, AgentProfile::Normal) {
            limit = limit.max(super::finish::KEEP_ROLLING_REQUEST_LIMIT);
        }
        // What the person set stands, whatever raised or lowered the built-in limit.
        if let (AgentProfile::Normal, Some(max)) = (self.profile, self.limits.max_requests) {
            limit = max;
        }
        self.request_cap.map_or(limit, |cap| cap.min(limit))
    }

    /// Limit the next turn to the requests the last turn left, so a helper's correction counts
    /// against the same limit as its first report. Returns how many are left.
    pub(crate) fn cap_next_turn_to_what_is_left(&mut self) -> usize {
        let left = self
            .turn_request_limit()
            .saturating_sub(self.turn_requests_started);
        self.request_cap = Some(left);
        left
    }

    /// Raise the built-in limit of a turn to `limit`, if there is one. `limits.max_steps` in the
    /// settings still holds.
    pub fn raise_turn_request_limit(&mut self, limit: Option<u32>) {
        let limit = limit.map_or(0, |limit| limit as usize);
        self.normal_turn_request_limit = self.normal_turn_request_limit.max(limit);
    }

    /// Select the permission mode before starting a turn.
    pub fn set_gate_mode(&mut self, mode: GateMode) -> Result<(), AgentError> {
        let settings = GateSettings {
            mode,
            ..GateSettings::default()
        };
        self.set_gate_settings(settings)
    }

    /// Apply full permission gate settings (mode, secret-read deny, dev allowlist, git-push
    /// block, rules, guarded files, hooks) before starting a turn.
    pub fn set_gate_settings(&mut self, settings: GateSettings) -> Result<(), AgentError> {
        self.gate = Gate::new(&settings, gate_env(&self.root, &self.home))?;
        self.guarded = self.gate.guarded();
        self.ask_first = super::AskFirst::new(settings);
        self.allow_saved_outside_sandbox();
        Ok(())
    }

    /// Create a saved take or resume one. Call before sending any prompts. A take whose process
    /// was killed in the middle of a turn opens too: [`Agent::take_reopened_notice`] says what is
    /// not known of that turn, and nothing of it is run or sent again.
    pub async fn attach_store(
        &mut self,
        store: Arc<Store>,
        resume: Option<String>,
    ) -> Result<TakeId, AgentError> {
        if resume.is_some() && !self.skills.is_empty() {
            return Err(AgentError::Skill(
                "skills cannot be selected when resuming a conversation".into(),
            ));
        }
        if !self.messages.is_empty() || self.session.is_some() || self.guidance_checked {
            return Err(AgentError::Session(
                "attach storage before loading guidance or starting the conversation".into(),
            ));
        }
        let model = ModelRef::new(self.provider.connection(), &self.model);
        // A fresh take has spent nothing yet, so every overdub of it is counted in full.
        let fresh = resume.is_none();
        let session::Attached {
            session,
            messages,
            ends,
            notice,
        } = session::attach(store, &self.root, model, resume).await?;
        self.reopened_notice = notice;
        if fresh {
            self.overdubs_counted = Some(recode_store::Totals::default());
        }
        let take = session.take.clone();
        let seen = extract_successful_read_paths(&messages, &ends, &self.root);
        self.record_read_paths(seen);
        self.messages = messages;
        self.session = Some(session);
        if !fresh {
            self.load_mcp_off().await?;
        }
        Ok(take)
    }

    /// What the person should know about the conversation just reopened, when a crash cut its last
    /// turn off. Taking it is a promise to show it; left alone, the next turn says it.
    pub fn take_reopened_notice(&mut self) -> Option<String> {
        self.reopened_notice.take()
    }

    /// Control cache-safe insertion-time deduplication of unchanged `read_file` slices (default on).
    pub fn set_dedup_unchanged_reads(&mut self, on: bool) {
        self.dedup_unchanged_reads = on;
    }

    /// The effort every request of this agent's own turns asks for. `None` leaves it to the
    /// connection's default; the person chooses it with `--effort`.
    pub fn set_effort(&mut self, effort: Option<recode_core::Effort>) {
        self.request_effort = effort;
    }

    /// Currently configured request effort override, if any.
    pub fn current_effort(&self) -> Option<recode_core::Effort> {
        self.request_effort
    }

    /// Currently configured Keep Rolling check rule, if any.
    pub fn current_keep_rolling(&self) -> Option<&KeepRolling> {
        self.keep_rolling.as_ref()
    }

    /// List recent saved conversations (`Takes`) belonging to this project root.
    pub async fn list_project_takes(
        &self,
        limit: usize,
    ) -> Result<Vec<crate::SavedTakeSummary>, AgentError> {
        let Some(sess) = &self.session else {
            return Ok(Vec::new());
        };
        session::list_project_takes(Arc::clone(&sess.store), &self.root, limit).await
    }

    /// Switch the live agent session onto another saved conversation (`Take`) in the same project.
    pub async fn resume_saved_take(
        &mut self,
        take_id: &str,
    ) -> Result<(TakeId, Vec<Message>), AgentError> {
        let Some(existing) = &self.session else {
            return Err(AgentError::Session(
                "conversation store is not attached in this session".into(),
            ));
        };
        let store = Arc::clone(&existing.store);
        let left = existing.take.clone();
        let counted = self.count_before_leaving().await?;
        let model = ModelRef::new(self.provider.connection(), &self.model);
        let session::Attached {
            session: new_session,
            messages,
            ends,
            notice,
        } = session::attach(store, &self.root, model, Some(take_id.to_owned())).await?;
        self.reopened_notice = notice;
        let id = new_session.take.clone();
        self.forget_reads();
        let seen = extract_successful_read_paths(&messages, &ends, &self.root);
        self.record_read_paths(seen);
        self.messages = messages.clone();
        self.session = Some(new_session);
        self.overdubs_counted = None;
        self.takes_left
            .extend(counted.map(|counted| (left, counted)));
        self.failed = false;
        self.cancelled_cleanly = false;
        self.load_mcp_off().await?;
        Ok((id, messages))
    }

    /// Control per-step mechanical follow-up `effort` shifts (default off to keep prompt caches warm).
    pub fn set_allow_followup_effort_shift(&mut self, on: bool) {
        self.allow_followup_effort_shift = on;
    }
}

#[cfg(test)]
mod pause_tests {
    use super::*;
    use recode_llm::MockProvider;
    use tokio::sync::watch;

    #[tokio::test]
    async fn wait_if_paused_suspends_until_resumed_and_respects_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::with_steps("mock", vec![]));
        let mut agent = Agent::new(provider, "mock-model", dir.path(), home.path()).unwrap();
        let (tx, rx) = watch::channel(true);
        agent.set_pause_receiver(rx);

        // Resume wakes the waiter cleanly.
        let cancel = CancellationToken::new();
        let resumer = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            tx.send_replace(false);
            tx
        });
        let mut notices = Vec::new();
        agent
            .wait_if_paused(&cancel, &mut |u| {
                if let Update::Notice(t) = u {
                    notices.push(t.to_owned());
                }
            })
            .await
            .unwrap();
        let tx = resumer.await.unwrap();
        assert!(notices.iter().any(|n| n.contains("paused")));
        assert!(notices.iter().any(|n| n.contains("resumed")));

        // Cancel interrupts a paused waiter immediately.
        tx.send_replace(true);
        let cancel2 = CancellationToken::new();
        cancel2.cancel();
        let err = agent
            .wait_if_paused(&cancel2, &mut |_| {})
            .await
            .unwrap_err();
        assert_eq!(err.code(), "turn_incomplete");
    }
}

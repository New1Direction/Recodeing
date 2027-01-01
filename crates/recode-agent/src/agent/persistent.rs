//! The persistent mode of a model: the person gives a task, and the model decides itself how long it works on it, for
//! up to a day.
//!
//! It is chosen like an effort ([`Effort::Persistent`]) and only some models have it. Each request of such a turn
//! offers the provider's clock and has room for as long a reply as the model can give, a turn has room for many
//! requests, and while it runs the Mac does not go to sleep by itself.
//!
//! # Limits
//!
//! - A reply whose connection breaks off ends the turn, as ever: nobody knows how far it came, so it is not asked for
//!   again. The next message goes on from there.
//! - The Mac sleeps all the same when its lid is closed or its battery is empty. On Linux nothing keeps the computer
//!   awake.
//! - A helper has an effort of its own and does not take over this one.
//! - Under a spending limit a reply is only as long as there is room for, and each may look at the clock once.

use crate::budget::RunBudget;
use crate::*;
use recode_core::{Effort, ModelCaps, ServerTool};
use recode_llm::worst_case::{USUAL_OUTPUT, worst_case_cost_micro_usd};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

/// The most model requests in a turn. Its time is over long before.
pub(super) const MOST_REQUESTS: usize = 10_000;

/// How long a reply may be when there is no room for the longest, longest first.
const SHORTER: [u32; 4] = [64_000, 32_000, 16_000, USUAL_OUTPUT];

pub(super) const TIME_IS_OVER: &str = "the 24 hours that one message may take are over. What was done so far stays. Send a message to go on";

pub(crate) struct Persistent {
    /// How long a turn may go on.
    pub(crate) day: Duration,
    /// When that is over for this turn. `None` in every other mode.
    until: Option<SystemTime>,
    /// The person was told that replies have to stay short.
    is_told: bool,
}

impl Default for Persistent {
    fn default() -> Self {
        Self {
            day: Duration::from_secs(24 * 60 * 60),
            until: None,
            is_told: false,
        }
    }
}

pub(super) fn is_clock(tool: &ServerTool) -> bool {
    matches!(tool, ServerTool::Clock { .. })
}

impl Agent {
    /// Whether the person chose the persistent mode.
    pub(crate) fn is_persistent(&self) -> bool {
        self.request_effort == Some(Effort::Persistent)
    }

    /// Whether the model in use has a persistent mode.
    pub fn has_persistent_mode(&self) -> bool {
        let caps = self.provider.caps(&self.model);
        caps.efforts.contains(&Effort::Persistent)
    }

    /// Before a turn, when nothing of it is saved or sent: nothing takes the place of the mode.
    pub(super) fn check_persistent(&self) -> Result<(), AgentError> {
        if !self.is_persistent() || self.has_persistent_mode() {
            return Ok(());
        }
        Err(AgentError::Session(format!(
            "{} has no persistent mode, so nothing was sent. Choose another effort, or a model that has the mode, such as gpt-6.3-astra",
            self.model
        )))
    }

    /// At the beginning of a turn. What this returns has to live as long as the turn.
    pub(super) fn begin_persistent(
        &mut self,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<Option<Awake>, AgentError> {
        self.persistent.until = None;
        if !self.is_persistent() {
            return Ok(None);
        }
        self.persistent.until = SystemTime::now().checked_add(self.persistent.day);
        let short = match &self.budget {
            Some(budget) => budget.short_replies()?,
            None => None,
        };
        let short = short.filter(|_| !self.provider.caps(&self.model).ignores_output_cap);
        if let Some(most) = short.filter(|_| !self.persistent.is_told) {
            self.persistent.is_told = true;
            on_update(Update::Notice(&format!(
                "Replies are no longer than {most} tokens here, what the model thinks included, because this run has limits. Start Recodeing with `--effort persistent` to give them more room."
            )));
        }
        Ok(Awake::begin())
    }

    /// Whether the turn may send its request number `index`. The first one always goes.
    pub(super) fn check_time(&self, index: usize) -> Result<(), AgentError> {
        let over = self.persistent.until.filter(|_| index > 0);
        match over {
            Some(until) if SystemTime::now() >= until => Err(AgentError::Stop(TIME_IS_OVER.into())),
            _ => Ok(()),
        }
    }

    /// The longest reply that a request asks for.
    pub(super) fn longest_reply(&self) -> Result<u32, AgentError> {
        let most = match &self.budget {
            Some(budget) => budget.output_per_request(self.is_persistent())?,
            None if self.is_persistent() => u32::MAX,
            None => self.unbudgeted_output(),
        };
        let most = match self.is_persistent() {
            true => {
                let caps = self.provider.caps(&self.model);
                most.min(caps.max_output_tokens.unwrap_or(USUAL_OUTPUT))
            }
            false => most,
        };
        Ok(self.capped_output(most))
    }

    /// Makes the reply of `request` as short as it has to be to fit under the spending limit, beside one look at the
    /// clock. What fits not even then is refused when it is admitted.
    pub(super) fn fit_reply(
        &self,
        budget: &RunBudget,
        request: &mut ModelRequest,
        caps: &ModelCaps,
    ) -> Result<(), AgentError> {
        let most = request.max_output_tokens;
        let shorter = SHORTER.into_iter().filter(|output| *output < most);
        for output in std::iter::once(most).chain(shorter) {
            request.max_output_tokens = output;
            match worst_case_cost_micro_usd(&request.model, caps, request) {
                Some(cost) if !budget.has_room(cost)? => {}
                _ => break,
            }
        }
        Ok(())
    }

    /// After a change of the model: it goes on with its usual effort when it does not have the mode. Returns what the
    /// person is to be told then.
    pub(super) fn leave_persistent(&mut self) -> Option<String> {
        self.check_persistent().err()?;
        self.request_effort = None;
        Some(format!(
            "{} has no persistent mode. It goes on with its usual effort.",
            self.model
        ))
    }
}

/// Keeps the Mac from going to sleep by itself until this is dropped.
pub(super) struct Awake(Child);

impl Awake {
    fn begin() -> Option<Self> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        // It ends by itself too when this program does.
        let program = Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        program.ok().map(Self)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // It fails only when the program has ended already.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

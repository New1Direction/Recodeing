//! The persistent mode of a model: the person gives a task, and the model decides itself how long it works on it, for
//! up to a day.
//!
//! It is chosen like an effort ([`Effort::Persistent`]) and only some models have it. Each request of such a turn
//! offers the provider's clock and has room for as long a reply as the model can give, a turn has room for many
//! requests, and while it runs the Mac does not go to sleep by itself.
//!
//! The person is away, so the turn waits when the provider cannot be reached or takes no requests, and then goes on. It
//! does that only when it is certain that the provider did nothing with the request ([`may_pass`]).
//!
//! # Limits
//!
//! - A reply whose connection breaks off ends the turn, as ever: nobody knows how far it came, so it is not asked for
//!   again. The next message goes on from there.
//! - Nothing waits before the first answer in a turn. A wrong address fails like a lost connection, and the person is
//!   still there to see it.
//! - The Mac sleeps all the same when its lid is closed or its battery is empty. On Linux nothing keeps the computer
//!   awake.
//! - A helper has an effort of its own and does not take over this one.
//! - Under a spending limit a reply is only as long as there is room for, and each may look at the clock once.
//! - With a ChatGPT plan the Codex program asks again by itself when a reply breaks off. Such a reply says so, and its
//!   cost is unknown. The model has no clock there and no web search.
//! - With an API key OpenAI keeps the time too. When the conversation was made shorter in the middle of a turn, it counts
//!   its 24 hours anew and tells the model so. The turn still ends after its own.

use crate::budget::RunBudget;
use crate::*;
use recode_core::{Effort, ModelCaps, ServerTool};
use recode_llm::caps::PERSISTENT_IS_AT;
use recode_llm::worst_case::{USUAL_OUTPUT, worst_case_cost_micro_usd};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The longest pause before a request is sent again, when the provider names no time.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// How long a reply may be when there is no room for the longest, longest first.
const SHORTER: [u32; 4] = [64_000, 32_000, 16_000, USUAL_OUTPUT];

pub(super) const TIME_IS_OVER: &str = "the 24 hours that one message may take are over. What was done so far stays. Send a message to go on";

pub(crate) struct Persistent {
    /// How long a turn may go on.
    pub(crate) day: Duration,
    /// How long the first pause of a wait for the provider is.
    pub(crate) pause: Duration,
    /// When that is over for this turn. `None` in every other mode.
    until: Option<SystemTime>,
    /// The person was told that replies have to stay short.
    is_told: bool,
    /// And that the model cannot search the web.
    is_told_of_search: bool,
    /// Whether the model has answered in this turn.
    is_answered: bool,
    pub(super) wait: Option<Wait>,
}

/// Since when a turn waits for the provider, and how often it has asked again.
pub(super) type Wait = (SystemTime, u32);

impl Default for Persistent {
    fn default() -> Self {
        Self {
            day: Duration::from_secs(24 * 60 * 60),
            pause: Duration::from_secs(2),
            until: None,
            is_told: false,
            is_told_of_search: false,
            is_answered: false,
            wait: None,
        }
    }
}

impl Persistent {
    /// When this turn has to be over, for a provider that keeps the time as well.
    pub(super) fn until_ms(&self) -> Option<u64> {
        let until = self.until?.duration_since(UNIX_EPOCH).ok()?;
        u64::try_from(until.as_millis()).ok()
    }
}

/// Whether the provider certainly did nothing with the request that failed with `error`, for a reason that may pass by
/// itself. Returns the time that has to go by first. A server's error arrives as one of these only when it came in
/// place of a reply.
fn may_pass(error: &LlmError) -> Option<Duration> {
    match error {
        LlmError::NotConnected { .. } | LlmError::Overloaded { .. } => Some(Duration::ZERO),
        LlmError::Server { status, .. } if *status >= 500 => Some(Duration::ZERO),
        // Without a time it can be a balance that is used up, which stays so.
        LlmError::RateLimited { retry_after_ms, .. } => retry_after_ms.map(Duration::from_millis),
        _ => None,
    }
}

/// Words from outside, for a line that the person sees.
pub(super) fn clean(text: &str) -> String {
    let text = clean_text(&clipped_first_line(text, 300));
    text.unwrap_or_else(|_| "details withheld".into())
}

fn waits_because_of(error: &LlmError) -> String {
    match error {
        LlmError::NotConnected {
            connection,
            message,
        } => {
            // The last part is what the system said. For a name, as without any network, that helps nobody.
            let reason = if message.contains("dns error") {
                "its address cannot be looked up".into()
            } else {
                clean(message.rsplit(": ").next().unwrap_or(message))
            };
            format!(
                "No connection to {connection}: {reason}. The agent waits and goes on by itself when it is back."
            )
        }
        _ => format!(
            "The model cannot answer now: {}. The agent waits and asks again.",
            clean(&error.to_string())
        ),
    }
}

/// Said when the model answers after the turn stood still since `since`.
pub(super) fn answers_again(since: SystemTime) -> String {
    answers_after(since.elapsed().unwrap_or_default())
}

fn answers_after(wait: Duration) -> String {
    let (count, unit) = match wait.as_secs() {
        seconds @ 0..120 => (seconds.max(1), "second"),
        seconds @ 120..7200 => (seconds / 60, "minute"),
        seconds => (seconds / 3600, "hour"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("The model answers again after {count} {unit}{plural}.")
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

    /// For a person who asks for the mode when the model in use does not have it.
    pub fn lacks_persistent_mode(&self) -> String {
        let model = &self.model;
        format!("{model} has no persistent mode here. {PERSISTENT_IS_AT}")
    }

    /// Before a turn, when nothing of it is saved or sent: nothing takes the place of the mode.
    pub(super) fn check_persistent(&self) -> Result<(), AgentError> {
        if !self.is_persistent() || self.has_persistent_mode() {
            return Ok(());
        }
        Err(AgentError::Session(format!(
            "{} has no persistent mode here, so nothing was sent. Choose another effort. {PERSISTENT_IS_AT}",
            self.model
        )))
    }

    /// At the beginning of a turn. What this returns has to live as long as the turn.
    pub(super) fn begin_persistent(
        &mut self,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<Option<Awake>, AgentError> {
        self.persistent.until = None;
        self.persistent.is_answered = false;
        self.persistent.wait = None;
        if !self.is_persistent() {
            return Ok(None);
        }
        self.persistent.until = SystemTime::now().checked_add(self.persistent.day);
        if !self.persistent.is_told_of_search && self.searches_only_in_other_modes() {
            self.persistent.is_told_of_search = true;
            on_update(Update::Notice(
                "The model cannot search the web in persistent mode here. With any other effort it can.",
            ));
        }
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

    /// After a reply. It says so when the turn had to wait for it, and that was not said when the reply began.
    pub(super) fn note_answer(&mut self, on_update: &mut impl FnMut(Update<'_>)) {
        self.persistent.is_answered = true;
        if let Some((since, _)) = self.persistent.wait.take() {
            on_update(Update::Notice(&answers_again(since)));
        }
    }

    /// After a request that failed with `error` and cost `cost`: waits when that may pass by itself. Returns whether
    /// the turn goes on, which it does too when it was stopped or its time is over, and then ends for that reason.
    pub(super) async fn waited(
        &mut self,
        error: &LlmError,
        cost: Option<u64>,
        on_update: &mut impl FnMut(Update<'_>),
        cancel: &CancellationToken,
    ) -> Result<bool, AgentError> {
        let until = self.persistent.until;
        let (Some(until), Some(least)) = (until, may_pass(error)) else {
            return Ok(false);
        };
        // Under a spending limit no request may follow one whose cost is unknown.
        let has_ceiling = match &self.budget {
            Some(budget) => budget.spend_ceiling()?.is_some(),
            None => false,
        };
        let left = until.duration_since(SystemTime::now());
        let left = left.unwrap_or_default();
        if !self.persistent.is_answered || least > left || (has_ceiling && cost.is_none()) {
            return Ok(false);
        }
        // A failed request counts too. Do not promise another try, or sleep through a Retry-After,
        // when the turn or the shared run has no requests left.
        let limit = self.turn_request_limit();
        if self.turn_requests_started >= limit {
            return Err(AgentError::Limit(limit));
        }
        if let Some(budget) = &self.budget {
            budget.check_request_left()?;
        }
        if self.persistent.wait.is_none() {
            on_update(Update::Warning(&waits_because_of(error)));
        }
        let (_, tries) = self
            .persistent
            .wait
            .get_or_insert_with(|| (SystemTime::now(), 0));
        let pause = self.persistent.pause * 2u32.pow(*tries);
        *tries = tries.saturating_add(1).min(5);
        tokio::select! {
            () = cancel.cancelled() => {}
            () = tokio::time::sleep(pause.min(LONGEST_PAUSE).max(least).min(left)) => {}
        }
        Ok(true)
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
            "{} has no persistent mode here. It goes on with its usual effort.",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_network_the_reason_is_in_plain_words() {
        let told = |message: &str| {
            waits_because_of(&LlmError::NotConnected {
                connection: "chatgpt".into(),
                message: message.into(),
            })
        };
        let begins = "error sending request for url (the provider): client error (Connect): ";
        for (message, reason) in [
            (
                "dns error: error resolving DNS: failed to lookup address information: nodename nor servname provided, or not known",
                "its address cannot be looked up",
            ),
            (
                "tcp connect error: No route to host (os error 65)",
                "No route to host (os error 65)",
            ),
        ] {
            let words = format!(
                "No connection to chatgpt: {reason}. The agent waits and goes on by itself when it is back."
            );
            assert_eq!(told(&format!("{begins}{message}")), words);
        }
    }

    #[test]
    fn a_wait_is_told_in_the_unit_that_fits() {
        let told = |seconds| answers_after(Duration::from_secs(seconds));
        for (seconds, words) in [
            (0, "1 second."),
            (119, "119 seconds."),
            (120, "2 minutes."),
            (7199, "119 minutes."),
            (7200, "2 hours."),
        ] {
            assert!(told(seconds).ends_with(words), "{}", told(seconds));
        }
    }
}

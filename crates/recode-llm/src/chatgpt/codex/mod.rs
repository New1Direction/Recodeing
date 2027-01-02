//! The persistent mode of a ChatGPT plan, through OpenAI's own Codex program.
//!
//! OpenAI refuses that mode to other programs that use a plan (see [`crate::caps::PERSISTENT_IS_AT`]), and has it in Codex,
//! whose app server it describes for use in other apps (`developers.openai.com/siwc/token-sharing-open-source`, "Codex app
//! server"). So requests with that effort go through the `codex` program that the person installed, with its own sign-in.
//! Everything else goes to OpenAI as before.
//!
//! Codex is the line to the model here and no agent: its thread has Recodeing's instructions, conversation and tools, and
//! nothing of its own. Every call comes back to Recodeing, which asks, checks and runs it as always.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | [`find`] | Where the program is |
//! | `process` | The running program and its lines of JSON |
//! | `run` | A conversation that it holds, from one request to the next |
//! | `items` | That conversation in the form that Codex takes, and its answers in the one that is saved |
//! | `reply` | What it tells during one reply |
//! | `failure` | What a failure is called here |
//!
//! One reply of OpenAI is one reply here. So the cost of each is known by itself, and a limit on spending holds between
//! two of them as it does elsewhere.
//!
//! # Limits
//!
//! - Written for Codex 0.180.0, on 2027-01-01. The exact counts of a reply and its items come from events that OpenAI calls
//!   internal. When a later version has none, a reply ends in an error that says so.
//! - Codex asks OpenAI again by itself when a line breaks off. What the lost part of a reply used is not told, so the
//!   cost of such a reply is unknown.
//! - For the first time in a request, and after a call, only Codex's log says that a line broke off. In a version without
//!   that log the break is noticed by what began and did not end, and a call is run after half a minute without a word.
//! - When Codex goes on by itself and the turn ends right then, for a limit or a stop, what it had sent is recorded nowhere.
//! - One program is kept. A second chat on the same connection, whose turns go on while this one waits for a tool, begins
//!   anew with each request.
//! - Recodeing knows the e-mail of the account that it is signed in to, and not the workspace. Codex uses its own.
//! - A chat with a PDF in it cannot go this way. OpenAI's web search is not offered.
//! - The text that the model wrote of an answer that it declined is not passed on by Codex.
//! - The program runs on between the messages of a chat, and takes about 100 MB of memory.

mod failure;
mod find;
mod items;
mod process;
mod reply;
mod run;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

pub use find::{EXECUTABLE_ENV, find};

use super::CONNECTION;
use recode_core::{CancellationToken, Channel, Coded, EventStream, LlmError, ModelRequest, TakeId};
use run::Run;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long Codex may say nothing after a call before it counts as waiting for the result. A count that would still have
/// come is lost then, and with it the cost of the reply.
const SILENCE: Duration = Duration::from_secs(30);

/// Why the Codex program could not do its part.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CodexError {
    #[error("the Codex program could not be started: {message}")]
    NotStarted { message: String },
    #[error("the Codex program did not answer within {seconds} seconds")]
    NoAnswer { seconds: u64 },
    #[error("the Codex program refused `{method}`: {message}")]
    Refused { method: String, message: String },
    #[error("the Codex program ended{}", if words.is_empty() { String::new() } else { format!(": {words}") })]
    Ended { words: String },
    #[error("the Codex program cannot reach OpenAI: {message}")]
    NotConnected { message: String },
    #[error(
        "persistent mode with a ChatGPT plan goes through the Codex program, which is not signed in. Run `codex login`"
    )]
    NotSignedIn,
    #[error(
        "persistent mode with a ChatGPT plan goes through the Codex program, which is signed in with an API key and not with the plan. Run `codex logout` and then `codex login`"
    )]
    NoPlan,
    #[error(
        "persistent mode with a ChatGPT plan goes through the Codex program, whose sign-in no longer holds ({message}). Run `codex login`"
    )]
    SignInOver { message: String },
    #[error(
        "the Codex program is signed in to another ChatGPT account than Recodeing. Sign in to the same one in both: run `codex login`, or `recode setup`"
    )]
    OtherAccount,
    #[error(
        "this version of the Codex program has no persistent mode for {model}. Run `codex update`"
    )]
    NoMode { model: String },
    #[error("the Codex program brought something that Recodeing did not ask for: {what}")]
    NotAlone { what: String },
    #[error(
        "this version of the Codex program does not tell what OpenAI sent, which Recodeing needs"
    )]
    NoItems,
}

impl Coded for CodexError {
    fn code(&self) -> &'static str {
        match self {
            Self::NotStarted { .. } => "codex_not_started",
            Self::NoAnswer { .. } => "codex_no_answer",
            Self::Refused { .. } => "codex_refused",
            Self::Ended { .. } => "codex_ended",
            Self::NotConnected { .. } => "codex_not_connected",
            Self::NotSignedIn | Self::NoPlan | Self::SignInOver { .. } => "codex_not_signed_in",
            Self::OtherAccount => "codex_other_account",
            Self::NoMode { .. } => "codex_no_persistent_mode",
            Self::NotAlone { .. } => "codex_not_alone",
            Self::NoItems => "codex_no_items",
        }
    }
}

impl CodexError {
    /// The failure of a request that OpenAI has seen nothing of.
    fn into_unsent(self) -> LlmError {
        let connection = CONNECTION.to_string();
        let message = format!("{self}. Nothing was sent to the model");
        match self {
            Self::NotSignedIn | Self::NoPlan | Self::SignInOver { .. } | Self::OtherAccount => {
                LlmError::NoCredentials {
                    connection,
                    hint: self.to_string(),
                }
            }
            Self::NotConnected { message } => LlmError::NotConnected {
                connection,
                message,
            },
            _ => LlmError::Plan {
                connection,
                code: self.code().into(),
                message,
            },
        }
    }

    /// The failure of a request that OpenAI may have worked on.
    fn into_llm_error(self) -> LlmError {
        LlmError::Stream {
            message: self.to_string(),
        }
    }
}

/// The program that waits for the next request of `chat`.
#[derive(Debug)]
struct Kept {
    chat: Option<TakeId>,
    run: Run,
}

type Place = Arc<Mutex<Option<Kept>>>;

/// Keeps `run` for the next request of `chat`, unless another chat is in the middle of a turn there. Then it ends here.
fn keep(place: &Place, chat: Option<TakeId>, run: Run) {
    let Ok(mut kept) = place.lock() else { return };
    let is_free = |kept: &Kept| kept.chat == chat || kept.run.turn.is_none();
    if kept.as_ref().is_none_or(is_free) {
        *kept = Some(Kept { chat, run });
    }
}

/// The way to the model through the Codex program.
#[derive(Debug)]
pub(super) struct Codex {
    program: PathBuf,
    place: Place,
    silence: Duration,
}

impl Codex {
    pub(super) fn new(program: PathBuf) -> Self {
        Self {
            program,
            place: Arc::default(),
            silence: SILENCE,
        }
    }

    #[cfg(any(test, feature = "testkit"))]
    pub(super) fn with_silence(self, silence: Duration) -> Self {
        Self { silence, ..self }
    }

    /// Ends the program that `chat` has, if any. What it knows is in the chat as well.
    pub(super) fn forget(&self, chat: Option<&TakeId>) {
        self.take(chat);
    }

    fn take(&self, chat: Option<&TakeId>) -> Option<Run> {
        let mut kept = self.place.lock().ok()?;
        let kept = kept.take_if(|kept| kept.chat.as_ref() == chat)?;
        Some(kept.run)
    }

    /// The reply to `request`. `account` is who is signed in to Recodeing.
    pub(super) async fn stream(
        &self,
        request: ModelRequest,
        account: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let is_main = matches!(request.channel, Channel::Main);
        let kept = is_main.then(|| self.take(request.take.as_ref())).flatten();
        let run = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(LlmError::Cancelled),
            run = run_for(&self.program, kept, &request, account) => run?,
        };
        let place = is_main.then(|| Arc::clone(&self.place));
        Ok(reply::stream(run, request, cancel, self.silence, place))
    }
}

/// The run that has `request` and lets the model answer: the one before, when the chat only went on, or a new one.
async fn run_for(
    program: &Path,
    kept: Option<Run>,
    request: &ModelRequest,
    account: Option<&str>,
) -> Result<Run, LlmError> {
    if let Some(kept) = kept
        && let Some(run) = kept.go_on(request).await?
    {
        return Ok(run);
    }
    Run::begin(program, request, account).await
}

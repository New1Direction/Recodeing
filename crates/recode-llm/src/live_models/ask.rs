//! Asking one connection for its models.

use super::listed::{self, MAX_MODELS, Page, Shape};
use super::saved::{self, ProviderList};
use crate::caps::now_unix;
use crate::chatgpt::{ChatGptAuth, ChatGptError};
use crate::claude_agent::{self, ClaudeAgentConfig, ClaudeAgentError};
use crate::connect::{self, Choice, ConnectError, Lookups};
use crate::gemini_agent::{self, GeminiAgentConfig, GeminiAgentError};
use crate::http::{HttpOptions, Transport};
use crate::plan_list::Refreshed;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_core::{CancellationToken, Coded, LlmError};
use reqwest::header::HeaderMap;
use serde_json::Value;
use std::time::{Duration, SystemTime};

/// The longest a provider may take for its whole list. A plan's program has thirty seconds of its own.
pub const ASK_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ANSWER: usize = 8 * 1024 * 1024;
const MAX_PAGES: usize = 10;

/// Set to `1` to have nothing asked in the background. Asking by hand still works.
pub const OFF_ENV: &str = "RECODE_NO_MODEL_CHECK";

/// Whether the person turned off asking in the background, with [`OFF_ENV`].
pub fn background_is_off() -> bool {
    std::env::var(OFF_ENV).is_ok_and(|raw| {
        let raw = raw.trim();
        !raw.is_empty() && raw != "0" && !raw.eq_ignore_ascii_case("false")
    })
}

/// How old the last round of asks is when the next one is due.
const DUE_AFTER: Duration = Duration::from_secs(10 * 60);

/// Whether the accounts are to be asked again at `now`, when they were last asked at `last`. It goes by the
/// clock on the wall, so the time that a laptop sleeps counts. One that was set back makes it due.
pub fn is_due(last: Option<SystemTime>, now: SystemTime) -> bool {
    let age = last.and_then(|last| now.duration_since(last).ok());
    age.is_none_or(|age| age >= DUE_AFTER)
}

/// Why a connection did not say which models it has.
#[derive(Debug, thiserror::Error)]
pub enum AskError {
    /// The connection cannot be built as it is set up.
    #[error(transparent)]
    Connect(#[from] ConnectError),
    /// The provider refused, failed or did not answer in time.
    #[error(transparent)]
    Provider(#[from] LlmError),
    #[error("{0} answered with something that is not a list of models")]
    NotAList(&'static str),
    #[error(transparent)]
    Claude(#[from] ClaudeAgentError),
    #[error(transparent)]
    Gemini(#[from] GeminiAgentError),
    #[error(transparent)]
    ChatGpt(#[from] ChatGptError),
    #[error("cannot save the list of models: {0}")]
    Save(#[from] std::io::Error),
}

impl Coded for AskError {
    fn code(&self) -> &'static str {
        match self {
            Self::Connect(error) => error.code(),
            Self::Provider(error) => error.code(),
            Self::NotAList(_) => "models_not_a_list",
            Self::Claude(error) => error.code(),
            Self::Gemini(error) => error.code(),
            Self::ChatGpt(error) => error.code(),
            Self::Save(_) => "models_not_saved",
        }
    }
}

/// One connection that can be asked, with the key and the address it had when this was made.
pub struct Question {
    connection: Choice,
    how: How,
    /// Where the answer is kept.
    dirs: Dirs,
    /// The longest a provider may take, [`ASK_TIMEOUT`] outside tests.
    within: Duration,
}

enum How {
    Provider {
        shape: Shape,
        address: String,
        headers: HeaderMap,
        transport: Transport,
    },
    Claude(ClaudeAgentConfig),
    Gemini(GeminiAgentConfig),
    ChatGpt(ChatGptAuth),
}

/// Every connection that is set up here and can be asked, or why it cannot. A connection without a
/// key, a sign-in or its program is not set up and is left out.
pub fn questions(
    settings: &Settings,
    lookups: &Lookups<'_>,
    dirs: &Dirs,
) -> Vec<(Choice, Result<Question, AskError>)> {
    let all = Choice::ALL.into_iter();
    all.filter_map(|connection| {
        let question = Question::about(connection, settings, lookups, dirs).transpose()?;
        Some((connection, question))
    })
    .collect()
}

impl Question {
    /// The question for `connection`. `None` when it is not set up.
    pub fn about(
        connection: Choice,
        settings: &Settings,
        lookups: &Lookups<'_>,
        dirs: &Dirs,
    ) -> Result<Option<Self>, AskError> {
        let how = match connection {
            Choice::ClaudeAgent => claude_agent::StateStore::new(dirs.claude_agent_state_file())
                .load()?
                .enabled
                .then(|| {
                    How::Claude(ClaudeAgentConfig {
                        cwd: lookups.cwd.clone(),
                        ..ClaudeAgentConfig::default()
                    })
                }),
            Choice::GeminiAgent => gemini_agent::StateStore::new(dirs.gemini_agent_state_file())
                .load()?
                .enabled
                .then(|| {
                    How::Gemini(GeminiAgentConfig {
                        cwd: lookups.cwd.clone(),
                        work_dir: Some(dirs.work_dir()),
                        ..GeminiAgentConfig::default()
                    })
                }),
            Choice::Chatgpt => match connect::chatgpt_auth(settings, lookups, &options()) {
                Err(ConnectError::NotSignedIn(_)) => None,
                auth => Some(How::ChatGpt(auth?)),
            },
            Choice::Local if !connect::local_is_set_up(settings, lookups) => None,
            _ => match provider(connection, settings, lookups) {
                Err(ConnectError::NoCredentials(_)) => None,
                how => Some(how?),
            },
        };
        Ok(how.map(|how| Self {
            connection,
            how,
            dirs: dirs.clone(),
            within: ASK_TIMEOUT,
        }))
    }

    pub fn connection(&self) -> Choice {
        self.connection
    }

    /// The question with less patience, for tests.
    #[cfg(any(test, feature = "testkit"))]
    pub fn within(self, within: Duration) -> Self {
        Self { within, ..self }
    }

    /// The question put to the `claude` or `gemini` at another place. No other connection runs one.
    pub fn to_program(mut self, program: &std::path::Path) -> Self {
        match &mut self.how {
            How::Claude(config) => config.executable = Some(program.to_path_buf()),
            How::Gemini(config) => config.executable = Some(program.to_path_buf()),
            How::Provider { .. } | How::ChatGpt(_) => {}
        }
        self
    }

    /// Asks, and saves what was said. A failed ask leaves what was saved before.
    pub async fn ask_and_save(self) -> Result<Refreshed, AskError> {
        let changed = match &self.how {
            How::Claude(config) => {
                let store = claude_agent::StateStore::new(self.dirs.claude_agent_state_file());
                return Ok(claude_agent::refresh(&store, config).await?);
            }
            How::Gemini(config) => {
                let store = gemini_agent::StateStore::new(self.dirs.gemini_agent_state_file());
                return Ok(gemini_agent::refresh(&store, config).await?);
            }
            How::ChatGpt(auth) => {
                let models = self.in_time(async { Ok(auth.models().await?) }).await?;
                let named = models
                    .iter()
                    .map(|m| (m.slug.as_str(), m.display_name.as_str()));
                saved::save_chatgpt_plan(&self.dirs, &auth.endpoints().api_base_url, named)?
            }
            How::Provider { address, .. } => {
                let said = self.in_time(self.pages()).await?;
                let list = ProviderList {
                    base_url: address.clone(),
                    asked_at: now_unix(),
                    models: listed::without_doubles(said.models),
                    retired: said.retired,
                };
                saved::save(&self.dirs, self.connection, list)?
            }
        };
        Ok(if changed {
            Refreshed::Changed
        } else {
            Refreshed::Unchanged
        })
    }

    async fn in_time<T>(
        &self,
        ask: impl Future<Output = Result<T, AskError>>,
    ) -> Result<T, AskError> {
        match tokio::time::timeout(self.within, ask).await {
            Ok(answer) => answer,
            Err(_) => Err(AskError::Provider(LlmError::Timeout {
                connection: self.connection.as_str().to_owned(),
                idle_ms: u64::try_from(self.within.as_millis()).unwrap_or(u64::MAX),
            })),
        }
    }

    /// Every page of a provider's list.
    async fn pages(&self) -> Result<Page, AskError> {
        let How::Provider {
            shape,
            address,
            headers,
            transport,
        } = &self.how
        else {
            return Ok(Page::default());
        };
        let not_a_list = || AskError::NotAList(self.connection.as_str());
        let cancel = CancellationToken::new();
        let mut all = Page::default();
        let mut left = MAX_ANSWER;
        for _ in 0..MAX_PAGES {
            let url = page_url(*shape, address, all.next.as_deref()).ok_or_else(not_a_list)?;
            let body = transport.get(&url, headers, &cancel).await?;
            let answer = body.collect(left, &cancel).await?;
            left -= answer.len();
            let answer: Value = serde_json::from_slice(&answer).map_err(|_| not_a_list())?;
            let page = listed::page(*shape, &answer).ok_or_else(not_a_list)?;
            all.models.extend(page.models);
            all.retired.extend(page.retired);
            all.next = page.next;
            if all.next.is_none() || all.models.len() >= MAX_MODELS {
                break;
            }
        }
        Ok(all)
    }
}

fn options() -> HttpOptions {
    HttpOptions {
        connect_timeout: ASK_TIMEOUT,
        idle_timeout: ASK_TIMEOUT,
        ..HttpOptions::default()
    }
}

/// The question for a connection with a key: its requests' address, key and headers.
fn provider(
    connection: Choice,
    settings: &Settings,
    lookups: &Lookups<'_>,
) -> Result<How, ConnectError> {
    let (spec, headers) = connect::list_request(connection, settings, lookups)?;
    Ok(How::Provider {
        shape: match connection {
            Choice::Anthropic => Shape::Anthropic,
            Choice::Openai => Shape::Openai,
            Choice::Gemini => Shape::Gemini,
            Choice::Openrouter => Shape::Openrouter,
            _ => Shape::Plain,
        },
        transport: Transport::new(connection.as_str(), &spec.base_url, &options())?,
        address: spec.base_url,
        headers,
    })
}

/// The address of a page: the version is added as the requests add it.
fn page_url(shape: Shape, address: &str, after: Option<&str>) -> Option<String> {
    let version = match shape {
        Shape::Gemini => "/v1beta",
        _ => "/v1",
    };
    let base = address.trim_end_matches('/');
    let version = if base.ends_with(version) { "" } else { version };
    let mut url = url::Url::parse(&format!("{base}{version}/models")).ok()?;
    let (most, next) = match shape {
        Shape::Anthropic => (Some(("limit", "1000")), "after_id"),
        Shape::Gemini => (Some(("pageSize", "1000")), "pageToken"),
        _ => (None, ""),
    };
    if let Some((name, value)) = most {
        url.query_pairs_mut().append_pair(name, value);
        if let Some(after) = after {
            url.query_pairs_mut().append_pair(next, after);
        }
    }
    Some(url.into())
}

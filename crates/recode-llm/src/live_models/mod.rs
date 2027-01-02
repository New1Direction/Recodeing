//! The models each connection has now: what its provider lists when it is asked with the person's own
//! key, what a plan's program names, and the rows of [`offers`](crate::offers) where neither said.
//!
//! | Part | What it does |
//! | --- | --- |
//! | [`questions`] | The connections that can be asked, each with its key looked up |
//! | [`Question::ask_and_save`] | Asks one and saves what it said |
//! | [`Menus`] | The rows of a menu, for the dashboard and for the terminal |
//! | [`listed_models`] | What a provider's list says about its models, for their limits |
//!
//! What is asked, once each time and with no retry:
//!
//! | Connection | Asked |
//! | --- | --- |
//! | Anthropic, OpenAI, DeepSeek, OpenRouter, a local server | `GET /v1/models` at the address its requests go to |
//! | Gemini | `GET /v1beta/models` there |
//! | ChatGPT plan | its list, with the plan's sign-in |
//! | Claude plan, Gemini plan | the person's own `claude` or `gemini`, without a message to a model |
//!
//! The address, the key and the extra headers are the ones that [`connect`](crate::connect) builds
//! requests with, so a gateway is asked for its own list and no other host ever is. Nothing about the
//! person or the project is sent.
//!
//! [`OFF_ENV`] turns off what is asked in the background.
//!
//! # Limits
//!
//! - An answer of more than 8 MB, 2,000 models or 10 pages is cut or refused, and one that takes
//!   longer than ten seconds is given up.
//! - The lists are in the cache folder. What is in the file is checked like an answer, but a program
//!   that runs as the same person can change it, and with it a price that OpenRouter listed, as it can
//!   change the settings.
//! - A price is only read from OpenRouter's list, and only for a model that the price table does not
//!   have. It is the highest that is listed for the model, so a cost that is shown can be above the bill.
//! - OpenAI, DeepSeek and most local servers name only ids: what such a model can do stays unknown when
//!   the table does not have it.
//! - Two programs that save at the same moment keep one of the two lists. The other is asked for again
//!   ten minutes later.

mod ask;
mod listed;
mod price;
mod rows;
mod saved;

pub use ask::{ASK_TIMEOUT, AskError, OFF_ENV, Question, background_is_off, is_due, questions};
pub use listed::ListedModel;
pub(crate) use listed::seconds_of;
pub use rows::{Menus, Row};
pub use saved::{FORMAT, listed_models, save_chatgpt_plan};

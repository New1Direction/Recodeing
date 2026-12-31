//! The kinds of events, and what each says.

use crate::sort::Sort;
use recode_core::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;

/// A text that is borrowed when it is written and owned when it is read.
pub type Text<'a> = Cow<'a, str>;

/// How something ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Done,
    Failed,
    /// A rule or the person said no, so it did not begin.
    Refused,
    /// The person or a limit ended it.
    Stopped,
    /// Nobody knows what it did.
    Unknown,
}

/// What had to happen before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The person took too much time, closed the question or was not there.
    NoAnswer,
    Person,
}

/// A message that a request carries and the one before it did not: its digest, its id, how long its JSON is, what it is,
/// and where its text begins among the [`crate::bodies`]. The last is left out for a message that the conversation
/// itself has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added<'a>(
    pub Text<'a>,
    pub Text<'a>,
    pub u64,
    pub Sort,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub Option<u64>,
);

/// A text among the [`crate::bodies`]: its digest, how long it is, and where it begins, when it could be kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept<'a>(
    pub Text<'a>,
    pub u64,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub Option<u64>,
);

/// A request without its messages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rest<'a> {
    /// The digest of its JSON, as it goes into the hash of the request.
    pub digest: Text<'a>,
    /// The instructions and the tool list. All three are left out when this actor's last request had the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<Kept<'a>>,
    /// What each part of the instructions is about, in a word.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Text<'a>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Kept<'a>>,
    /// What is left of it: the model, the limits and the other settings, by the names that a request has for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
}

/// What was in a file at one moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Held<'a> {
    /// There is a copy among the [`crate::contents`].
    Copy(Kept<'a>),
    /// Git has it, under this id.
    Git(Text<'a>),
    /// Nobody has it. How long the file was and when it was written, in nanoseconds since the Unix epoch, tell whether
    /// one that is there is still the same.
    Without {
        why: Why,
        bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time: Option<i64>,
        /// The text without the credentials in it, for reading. It is not what was in the file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shown: Option<Kept<'a>>,
    },
    /// There was no such file.
    Gone,
}

/// Why there is no copy of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// By its name it can hold credentials.
    Private,
    /// Something in it looks like a credential.
    Secret,
    Large,
    /// There was no room left for one.
    Many,
    /// It could not be read, or somebody wrote to it at that moment.
    Unread,
}

/// A file: its name in the project, what was in it, and its permission bits. A link has the bits `0o120000` as well, and
/// where it leads is what is in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct At<'a>(pub Text<'a>, pub Held<'a>, pub Option<u32>);

/// A file that changed: its name in the project, what was in it before and what is in it now, and its permission bits
/// before and now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change<'a>(
    pub Text<'a>,
    pub Held<'a>,
    pub Held<'a>,
    pub Option<u32>,
    pub Option<u32>,
);

/// What happened. An `id` names the same thing in every line about it, and in every version of the file:
/// a request is `<run>.<step>`, or `<run>.<step>@<actor>` when a helper sent it, and a call is `<run>/<call id>`,
/// with the helper in the same way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What<'a> {
    /// A process begins to record.
    Open {
        pid: u32,
        /// The version of Recodeing.
        app: Text<'a>,
        root: Text<'a>,
    },

    Turn {
        run: Text<'a>,
        /// The person's message that began it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Text<'a>>,
        label: Text<'a>,
    },
    TurnEnd {
        run: Text<'a>,
        state: End,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<Text<'a>>,
    },
    /// A message that came in the middle of a turn: from the person, a helper or Recodeing itself.
    Message {
        id: Text<'a>,
        kind: Text<'a>,
        label: Text<'a>,
    },

    /// A request leaves.
    Request {
        id: Text<'a>,
        run: Text<'a>,
        step: u32,
        model: Text<'a>,
        /// The hash that the journal has for it.
        hash: Text<'a>,
        rest: Rest<'a>,
        /// How many messages it has at its start in common with this actor's last request.
        same: u32,
        /// The messages after those.
        added: Vec<Added<'a>>,
        /// How many tokens the model can take in.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<u64>,
        /// How many tokens it can count as at most. A spending limit is held against that before the request is sent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        most: Option<u64>,
    },
    /// Its reply begins to arrive.
    FirstToken {
        id: Text<'a>,
    },
    /// The reply is whole.
    Reply {
        id: Text<'a>,
        usage: Usage,
        /// In micro-dollars, by the price list. `None` when nobody knows it.
        cost: Option<u64>,
        stop: Text<'a>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Text<'a>>,
        /// How its text begins: mostly what the model has decided to do next.
        #[serde(default, skip_serializing_if = "str::is_empty")]
        label: Text<'a>,
    },
    RequestFailed {
        id: Text<'a>,
        code: Text<'a>,
        cost: Option<u64>,
    },

    /// The model asked for a tool.
    Tool {
        id: Text<'a>,
        /// The request whose reply asks for it.
        request: Text<'a>,
        name: Text<'a>,
        label: Text<'a>,
        /// `read_only`, `idempotent_effect` or `non_idempotent_effect`, as in the journal.
        effect: Text<'a>,
        /// The digest of its input, the same for the same call.
        input: Text<'a>,
    },
    /// Somebody has to say yes to it first.
    Asked {
        id: Text<'a>,
        about: Text<'a>,
    },
    Answered {
        id: Text<'a>,
        yes: bool,
        by: Cause,
    },
    /// A process of it ended.
    Command {
        id: Text<'a>,
        /// `sandbox`, `online` for one in it that could reach the network, or `outside`.
        place: Text<'a>,
        /// What it was for, when no call says that.
        #[serde(default, skip_serializing_if = "str::is_empty")]
        about: Text<'a>,
        since: u64,
        /// When it ended, if that was before this line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<i32>,
        /// Processor time in microseconds and the most memory in bytes, of it and what it waited for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cpu_us: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peak: Option<u64>,
    },
    ToolEnd {
        id: Text<'a>,
        state: End,
        /// Why, for one that did not end well.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<Text<'a>>,
        /// How much the model is shown of it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bytes: Option<u64>,
        /// Whether that is only a part, because the whole was too long.
        #[serde(default, skip_serializing_if = "is_false")]
        cut: bool,
        /// When it began to run, for one that waited until others were done.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
        /// When it ended, if that was before this line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },

    /// A helper begins. The line is by the helper.
    Helper {
        /// The call that asked for it.
        call: Text<'a>,
        kind: Text<'a>,
        model: Text<'a>,
        label: Text<'a>,
    },
    HelperEnd {
        state: End,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<Text<'a>>,
    },

    /// How the project was before a turn changed anything.
    Start {
        run: Text<'a>,
        /// The commit that is checked out. `None` without a repository.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<Text<'a>>,
        /// Folders of the project with a `/` at the end, or nothing for all of it, each with what Git calls the tree
        /// whose files are there. `files` comes before them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        trees: Vec<(Text<'a>, Text<'a>)>,
        /// Lists of files ([`At`]) as JSON, among the [`crate::contents`]. Files that Git ignores are not in them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<Kept<'a>>,
        /// Folders with a `/` at the end of which nobody knows what is in them. `./` is the project.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        doubt: Vec<Text<'a>>,
        /// How many files there are that are not told.
        #[serde(default, skip_serializing_if = "is_zero")]
        more: u64,
    },
    /// A look at the project after a call. What differs from the look before, or from the start.
    Files {
        run: Text<'a>,
        /// The call. `None` at the end of the turn, and after a check that Recodeing ran by itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Text<'a>>,
        /// The commit that is checked out, when it is another one now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<Text<'a>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changed: Vec<Change<'a>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        doubt: Vec<Text<'a>>,
    },

    /// Older parts of the conversation were left out or made shorter.
    Cut {
        how: Text<'a>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
    },
    Paused,
    Resumed,

    /// This many events before this one could not be written.
    Lost {
        count: u64,
    },
    /// The file is full. Nothing more is recorded.
    Full,
}

fn is_zero(number: &u64) -> bool {
    *number == 0
}

fn is_false(it: &bool) -> bool {
    !it
}

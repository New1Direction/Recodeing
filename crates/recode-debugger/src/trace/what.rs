//! The kinds of events, and what each says.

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

/// A message that a request carries and the one before it did not: its digest, its id, how long its JSON is, and where
/// that begins among the [`crate::bodies`]. The last is left out for a message that the conversation itself has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added<'a>(
    pub Text<'a>,
    pub Text<'a>,
    pub u64,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Kept<'a>>,
    /// What is left of it: the model, the limits and the other settings, by the names that a request has for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
}

/// One file that differs: its name in the project, the digests of what was in it before and is in it now, and its
/// permissions. No digest means that the file was not there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change<'a>(
    pub Text<'a>,
    pub Option<Text<'a>>,
    pub Option<Text<'a>>,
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
        /// `sandbox` or `outside`.
        place: Text<'a>,
        /// When it began. The time of this line is its end.
        since: u64,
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

    /// How the project was before the first call of a turn that may change files.
    Start {
        run: Text<'a>,
        /// The commit it is at. `None` without a repository.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<Text<'a>>,
        /// The name of the copy of Git's list of files beside this one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<Text<'a>>,
        /// Files that differ from that list: what is in them now, or that they are gone.
        own: Vec<Change<'a>>,
        /// Files of which there is no copy, and why there cannot be one.
        without: Vec<Text<'a>>,
        /// How many more there are.
        #[serde(default, skip_serializing_if = "is_zero")]
        more: u64,
    },
    /// Which files differ from the start of the turn after a call.
    Files {
        run: Text<'a>,
        /// The call, or `None` at the end of the turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Text<'a>>,
        changed: Vec<Change<'a>>,
        /// Files that changed and of which there is no copy.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        without: Vec<Text<'a>>,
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

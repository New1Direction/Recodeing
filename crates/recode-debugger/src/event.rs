//! One event of a conversation, as the timeline has it.

use serde::{Deserialize, Serialize};

macro_rules! numbered {
    ($(#[$meta:meta])* $name:ident { $($(#[$of:meta])* $variant:ident = $number:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$of])* $variant = $number),+ }

        impl $name {
            /// All of them, by their numbers.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The one with this number in an index.
            pub(crate) fn from_number(number: i64) -> Option<Self> {
                match number { $($number => Some(Self::$variant),)+ _ => None }
            }

            pub(crate) fn number(self) -> i64 {
                self as i64
            }
        }
    };
}

pub(crate) use numbered;

numbered! {
    /// What an event is.
    Kind {
        /// The work on one message of the person.
        Turn = 0,
        Message = 1,
        /// A request to a model, until its reply is whole.
        Request = 2,
        Tool = 3,
        /// A question that has to be answered before a call may go on.
        Ask = 4,
        /// A process that a call started.
        Command = 5,
        Helper = 6,
        /// Files that a call changed.
        Files = 7,
        /// Older parts of the conversation were left out or made shorter.
        Cut = 8,
        Pause = 9,
        /// Recodeing was started again.
        Begin = 10,
        /// Events that could not be recorded.
        Gap = 11,
    }
}

numbered! {
    /// Where an event is drawn, from the top.
    Lane {
        You = 0,
        Agent = 1,
        Helpers = 2,
        Models = 3,
        Tools = 4,
        Approvals = 5,
        /// Processes in the sandbox and outside it.
        Commands = 6,
        Files = 7,
    }
}

numbered! {
    /// How far an event is, or how it ended.
    State {
        Open = 0,
        Done = 1,
        Failed = 2,
        /// It was not allowed to begin.
        Refused = 3,
        /// The person or a limit ended it.
        Stopped = 4,
        /// Nobody saw how it ended.
        Unknown = 5,
    }
}

impl Kind {
    /// The lane for it. A message can also be in another one.
    pub fn lane(self) -> Lane {
        match self {
            Self::Message => Lane::You,
            Self::Turn | Self::Cut | Self::Pause | Self::Begin | Self::Gap => Lane::Agent,
            Self::Helper => Lane::Helpers,
            Self::Request => Lane::Models,
            Self::Tool => Lane::Tools,
            Self::Ask => Lane::Approvals,
            Self::Command => Lane::Commands,
            Self::Files => Lane::Files,
        }
    }
}

/// One event. Times are microseconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Later events have higher ids, but for the few that the journal had to add.
    pub id: i64,
    pub kind: Kind,
    pub lane: Lane,
    /// The row in its lane. Events in one row never overlap.
    pub row: u32,
    /// Who did it: 0 is the main agent, and each helper has a number of its own.
    pub by: u32,
    pub turn: Option<i64>,
    /// What it is a part of: the call for a question, the request for a call.
    pub parent: Option<i64>,
    pub start: u64,
    /// `None` while it goes on.
    pub end: Option<u64>,
    /// When its second part began: the first word of a reply, or the run of a call that had waited for others.
    pub mid: Option<u64>,
    pub state: State,
    /// The tool, the model, or the kind of the message or helper.
    pub name: String,
    pub label: String,
    /// The id it has in the conversation: of the call, the run, the message, or a request's reply.
    pub of: Option<String>,
}

/// Many events of one row, summed up because they are too many to be drawn one by one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Crowd {
    pub lane: Lane,
    pub row: u32,
    pub start: u64,
    pub until: u64,
    pub count: u64,
    pub failed: u64,
    /// How long they took together, in microseconds.
    pub busy: u64,
}

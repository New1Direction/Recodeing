//! Durable storage for takes, and the reel.
//!
//! One SQLite file (`recode.db`) holds every take: its messages, its bounce points, its tags, the
//! run journal that makes a crash recoverable, and the full-text index behind reel search.
//!
//! | Module | What it holds |
//! | --- | --- |
//! | `store` | [`Store`]: opening the database, the write lock discipline, the owner lock |
//! | `schema` | Numbered migrations and the schema version check |
//! | `takes` | [`Take`] and everything you can set on one: title, tags, pin, shelve, hold, share, state |
//! | `messages` | Append-only messages, bounce points, `context` versus `messages`, alt takes |
//! | `branch` | A take that begins with a part of another one's history and goes on in another folder |
//! | `flush` | Which commits are synced at once and which wait for the next one that is |
//! | `journal` | Runs, model calls (`sent` then `completed`, `failed` or `lost`), tool calls, recovery |
//! | `query` | The reel query language, parsed without touching the database |
//! | `reel` | Listing and searching takes |
//! | `export` | `recode-take@v2` JSON export and import (`recode-take@v1` read too), and Markdown export |
//! | `kv` | A small key-value table for other crates |
//!
//! # Threads and async
//!
//! Every method is synchronous and may block on disk or on another process's write lock for up to
//! [`BUSY_TIMEOUT_MS`]. Nothing here spawns threads or uses tokio. **A caller on an async thread
//! must wrap each call in `tokio::task::spawn_blocking`.** [`Store`] is `Send + Sync`, so share
//! one with `Arc<Store>` and move a clone into the blocking closure.
//!
//! # Several processes
//!
//! Any number of processes may open the same file. The database runs in WAL mode, every write is
//! one `BEGIN IMMEDIATE` transaction, and per-take sequence numbers are allocated inside the
//! `INSERT` statement, so two writers can interleave appends without a gap or a duplicate.
//!
//! Keep one [`Store`] open for as long as a process drives takes. Each open store holds an
//! operating-system file lock; [`Store::recover`] uses those locks to tell a crashed process's
//! unfinished work from work that is still in flight elsewhere.
//!
//! # Limits
//!
//! - The API blocks. There is no async wrapper in this crate.
//! - One connection per [`Store`], behind a mutex: a long search delays an append made through the
//!   same store. Open a second store for a read-heavy front end.
//! - Takes cannot be deleted; messages and bounce points cannot be changed. Shelve a take instead.
//! - The store never redacts. It saves and indexes exactly what it is given; redaction (Bleep) is
//!   the caller's job and must happen first.
//! - The owner lock relies on `flock`-style locks. On file systems that do not support them
//!   (some network mounts) opening fails rather than running without crash detection.

#![warn(missing_docs)]

macro_rules! text_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $( $(#[$vmeta:meta])* $variant:ident => $text:literal ),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $( $(#[$vmeta])* #[serde(rename = $text)] $variant ),+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [$name] = &[ $( $name::$variant ),+ ];

            /// The name stored in the database and written in JSON.
            pub fn as_str(self) -> &'static str {
                match self { $( $name::$variant => $text ),+ }
            }

            /// Parse a stored name. Case and surrounding space are ignored.
            pub fn parse(text: &str) -> Option<$name> {
                let text = text.trim().to_ascii_lowercase();
                $name::ALL.iter().copied().find(|value| value.as_str() == text)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

mod branch;
mod claims;
mod compaction;
mod error;
mod export;
mod flush;
mod journal;
mod kv;
mod messages;
mod monitor;
mod query;
mod reel;
mod reopen;
mod rewind;
mod saved;
mod schema;
mod store;
mod takes;
mod time;
#[cfg(feature = "labs")]
mod walkaway;

pub use claims::{
    CeilingSpend, ClaimRefused, SettledClaim, SettledSpend, SpendClaim, SpendClaimId,
};
pub use compaction::{
    CompactionSnapshot, CompactionSource, CompactionSourcePage, ContextRevision, Keeping,
    MAX_COMPACTION_GUIDANCE_BYTES, MAX_COMPACTION_GUIDANCE_MESSAGES, MAX_COMPACTION_SUMMARY_BYTES,
};
pub use error::StoreError;
pub use export::{EXPORT_FORMAT, ExportedMessage, ExportedTake, ImportMode, TakeExport};
pub use flush::CommitCounts;
pub use journal::{
    CallError, MessageMark, ModelCallDone, ModelCallFailure, ModelCallId, ModelCallRecord,
    ModelCallStart, ModelCallState, Recovery, Resolution, RunOutcome, RunRecord, RunState,
    ToolCallEnd, ToolCallRecord, ToolIntent, ToolOutcome, ToolResult,
};
pub use messages::{BouncePoint, IndexText, StoredMessage};
pub use monitor::{
    AgentSnapshot, ChannelSpendSnapshot, CostSummarySnapshot, FailureHotspot, ModelSpendSnapshot,
    RunErrorSnapshot, StoreMonitorSnapshot, ToolCallSnapshot, first_messages, model_spend,
    monitor_snapshot,
};
pub use query::{Include, MAX_QUERY_TERMS, QueryClock, QueryError, ReelQuery, Term};
pub use reel::{ProjectSearchEntry, ReelEntry, ReelOrder, ReelPage, Snippet};
pub use schema::{APPLICATION_ID, AppliedMigration, SCHEMA_VERSION};
pub use store::{BUSY_TIMEOUT_MS, Result, Store};
pub use takes::{
    Hold, MAX_TAG_CHARS, MAX_TAGS, NewTake, ParentLink, Share, Take, TakeKind, TakeState, Totals,
    normalize_tag,
};
pub use time::rfc3339_utc;
#[cfg(feature = "labs")]
pub use walkaway::{StoredWalkAwayEvent, StoredWalkAwayRun};

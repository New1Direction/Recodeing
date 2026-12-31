//! What a model was given with one request, piece by piece, and how two requests differ.
//!
//! A recorded request says which messages it carried, each with the digest of what was sent. Their texts are in the
//! conversation, or among the [`crate::bodies`] when nobody else has them, and a text is only said to be what was sent
//! when it has that digest. Of a request that nobody recorded, the messages are put together from the conversation as it
//! was then, and nothing is known of the instructions and tools.
//!
//! # Limits
//!
//! - What the model thought is never shown, only that it did.
//! - A connection to another program, such as a Claude plan, adds instructions of its own that are not known here.
//! - How many tokens a part has is not known. A provider only reports the sum.

use super::write::mark;
use super::{Body, Index, RestOf, Result, Sent};
use crate::bodies::digest;
use crate::event::{Event, Kind};
use crate::sort::Sort;
use recode_core::{Block, Message, MessageId, Part, ToolSpec};
use recode_store::Store;
use rusqlite::{OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

/// How many messages of a conversation are asked for at once.
const PAGE: u32 = 1_000;
/// How much longer a message is once the conversation has given it a time: thirteen digits in the place of a zero.
const STAMP: u64 = 12;

/// What one request carried, without the texts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Carried {
    pub event: i64,
    pub by: u32,
    /// Whether it was taken down as it was sent.
    pub is_recorded: bool,
    pub messages: Vec<Sent>,
    pub rest: Option<RestOf>,
}

/// The messages of one sort in a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Group {
    pub sort: Sort,
    pub count: u64,
    pub bytes: u64,
}

/// What a request carried beside its messages. What was not kept is `None`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Given {
    pub instructions: Option<Vec<Instruction>>,
    pub tools: Option<Vec<Offered>>,
    pub settings: Option<Value>,
}

/// A part of the instructions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Instruction {
    /// What it is about, in a word.
    pub name: String,
    pub text: String,
}

/// A tool that the model could ask for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Offered {
    pub name: String,
    pub about: String,
    /// How long its description and the rules for its input are.
    pub bytes: u64,
    /// Whether the model has to look for it first, because it is not told about it.
    pub is_hidden: bool,
}

/// How sure it is that a message was sent as it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// It has the digest of what was sent.
    Sent,
    /// It is in the conversation, and nobody recorded what was sent.
    Saved,
    /// It is in the conversation, but was sent in another form.
    Differs,
    /// Nobody has its text any more.
    Missing,
}

/// A message of a request with its texts, each of them no longer than was asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Item {
    /// Which message of the request it is, from 0.
    pub place: u64,
    pub message: String,
    pub sort: Sort,
    pub bytes: u64,
    pub source: Source,
    pub pieces: Vec<Piece>,
}

/// A piece of a message. `bytes` is how long all of it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "piece", rename_all = "snake_case")]
pub enum Piece {
    Text {
        text: String,
        bytes: u64,
    },
    /// What the model thought.
    Thought {
        bytes: u64,
    },
    /// A call that the model asked for.
    Call {
        id: String,
        event: Option<i64>,
        tool: String,
        text: String,
        bytes: u64,
    },
    /// What a call answered.
    Result {
        id: String,
        event: Option<i64>,
        tool: Option<String>,
        is_error: bool,
        /// Whether the tool gave only a part of what it had. `None` when nobody recorded that.
        is_cut: Option<bool>,
        text: String,
        bytes: u64,
        pictures: u64,
    },
    Picture,
    Document {
        name: Option<String>,
    },
    /// Something that only the provider can read.
    Closed,
}

/// What became of a part from one request to the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Became {
    Added,
    Gone,
    Changed,
}

/// How a later request differs from an earlier one. Messages are told by their places in the request.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Difference {
    /// How many messages are in both and the same.
    pub same: u64,
    pub added: Vec<u64>,
    /// Places in the earlier one.
    pub gone: Vec<u64>,
    /// The same message in another form: its place in the earlier one and in the later one.
    pub changed: Vec<(u64, u64)>,
    /// Messages of two chats that say the same, such as that each has read the same file, by their places in both.
    pub alike: Vec<(u64, u64)>,
    /// Whether the later one has a summary that the earlier one had not, in the place of what is gone.
    pub is_summarized: bool,
    pub instructions: Vec<(String, Became)>,
    pub tools: Vec<(String, Became)>,
    /// The name of a setting, and what it was and is.
    pub settings: Vec<(String, Value, Value)>,
}

/// The first `most` bytes of `text`, or a little less.
fn start_of(text: &str, most: usize) -> String {
    let mut end = most.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

impl Carried {
    /// How many messages of each sort there are, and how long they are.
    pub fn groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        for sent in &self.messages {
            let at = groups.binary_search_by_key(&sent.sort, |group| group.sort);
            let at = at.unwrap_or_else(|at| {
                let sort = sent.sort;
                let group = Group {
                    sort,
                    count: 0,
                    bytes: 0,
                };
                groups.insert(at, group);
                at
            });
            groups[at].count += 1;
            groups[at].bytes += sent.body.bytes;
        }
        groups
    }
}

impl Difference {
    /// How `now` differs from `before`, each with what is known beside its messages.
    pub fn between(before: (&Carried, &Given), now: (&Carried, &Given)) -> Self {
        let mut it = Self::of_messages(before.0, now.0);
        let (before, now) = (before.1, now.1);
        if let (Some(before), Some(now)) = (&before.instructions, &now.instructions) {
            let part = |part: &Instruction| (part.name.clone(), part.text.clone());
            it.instructions = changes(before.iter().map(part), now.iter().map(part));
        }
        if let (Some(before), Some(now)) = (&before.tools, &now.tools) {
            let tool = |tool: &Offered| {
                let what = (tool.about.clone(), tool.bytes, tool.is_hidden);
                (tool.name.clone(), what)
            };
            it.tools = changes(before.iter().map(tool), now.iter().map(tool));
        }
        if let (Some(Value::Object(before)), Some(Value::Object(now))) =
            (&before.settings, &now.settings)
        {
            for (name, value) in now {
                let was = before.get(name).unwrap_or(&Value::Null);
                if was != value {
                    let change = (name.clone(), was.clone(), value.clone());
                    it.settings.push(change);
                }
            }
        }
        it
    }

    /// Of the messages that only one of the two has, those that say the same are alike. `gone` and `added` have what
    /// [`Index::says`] says of them.
    pub fn pair(&mut self, gone: &[Option<String>], added: &[Option<String>]) {
        let mut open: HashMap<&str, VecDeque<u64>> = HashMap::new();
        for (says, place) in gone.iter().zip(&self.gone) {
            if let Some(says) = says {
                open.entry(says).or_default().push_back(*place);
            }
        }
        for (says, place) in added.iter().zip(&self.added) {
            let found = says
                .as_deref()
                .and_then(|says| open.get_mut(says)?.pop_front());
            self.alike.extend(found.map(|before| (before, *place)));
        }
        let (before, now): (HashSet<u64>, HashSet<u64>) = self.alike.iter().copied().unzip();
        self.gone.retain(|place| !before.contains(place));
        self.added.retain(|place| !now.contains(place));
    }

    fn of_messages(before: &Carried, now: &Carried) -> Self {
        let places = |carried: &'_ Carried| -> HashMap<String, u64> {
            let ids = carried.messages.iter().map(|sent| sent.message.clone());
            ids.zip(0..).collect()
        };
        let known = places(before);
        let mut it = Self::default();
        let mut is_in_both = vec![false; before.messages.len()];
        for (sent, place) in now.messages.iter().zip(0u64..) {
            let Some(at) = known.get(&sent.message) else {
                it.added.push(place);
                it.is_summarized |= sent.sort == Sort::Summary;
                continue;
            };
            let index = usize::try_from(*at).unwrap_or(usize::MAX);
            is_in_both[index] = true;
            if is_as_before(&before.messages[index].body, &sent.body) {
                it.same += 1;
            } else {
                it.changed.push((*at, place));
            }
        }
        let gone = is_in_both.iter().zip(0..).filter(|(is, _)| !**is);
        it.gone = gone.map(|(_, place)| place).collect();
        it
    }
}

/// Whether a message was sent in the same form twice. In between, the conversation may have given it a time.
fn is_as_before(before: &Body, now: &Body) -> bool {
    before.digest == now.digest || before.bytes.abs_diff(now.bytes) == STAMP
}

/// What was added, changed and taken away, by name.
fn changes<T: PartialEq>(
    before: impl Iterator<Item = (String, T)>,
    now: impl Iterator<Item = (String, T)>,
) -> Vec<(String, Became)> {
    let mut before: Vec<(String, T)> = before.collect();
    let mut changes = Vec::new();
    for (name, what) in now {
        match before.iter().position(|(known, _)| *known == name) {
            None => changes.push((name, Became::Added)),
            Some(at) => {
                if before.remove(at).1 != what {
                    changes.push((name, Became::Changed));
                }
            }
        }
    }
    let gone = before.into_iter().map(|(name, _)| (name, Became::Gone));
    changes.extend(gone);
    changes
}

impl Index {
    /// What the request `event` carried. `None` when that is no request.
    pub fn carried(&self, journal: &Store, event: i64) -> Result<Option<Carried>> {
        let Some(event) = self.event(event)?.filter(|it| it.kind == Kind::Request) else {
            return Ok(None);
        };
        let recorded = self.sent(event.id)?;
        let is_recorded = !recorded.is_empty();
        let messages = if is_recorded {
            recorded
        } else {
            self.saved_until(journal, &event)?
        };
        Ok(Some(Carried {
            event: event.id,
            by: event.by,
            is_recorded,
            messages,
            rest: self.rest(event.id)?,
        }))
    }

    /// The request that whoever sent `event` had sent before it.
    pub fn request_before(&self, event: &Event) -> Result<Option<i64>> {
        let mut read = self.db.prepare_cached(
            "SELECT id FROM events WHERE id < ?1 AND kind = 2 AND by = ?2 ORDER BY id DESC LIMIT 1",
        )?;
        let found = read.query_row(params![event.id, event.by], |row| row.get(0));
        Ok(found.optional()?)
    }

    /// The messages that the conversation had when it sent the request `event`.
    fn saved_until(&self, journal: &Store, event: &Event) -> Result<Vec<Sent>> {
        // A helper's messages are not in the conversation.
        if event.by != 0 {
            return Ok(Vec::new());
        }
        let sent_ms = event.start / 1_000;
        let shortened = journal.bounces(&self.take)?;
        let last = shortened
            .iter()
            .rfind(|it| it.created_ms <= sent_ms)
            .cloned();
        let is_summary = |seq: u64| shortened.iter().any(|it| it.summary_seq == seq);
        let (mut summary, mut messages, mut after) = (Vec::new(), Vec::new(), 0);
        'all: loop {
            let marks = journal.marks_after(&self.take, after, PAGE)?;
            let is_end = marks.len() < PAGE as usize;
            for mark in marks {
                after = mark.seq;
                if mark.created_ms > sent_ms || event.of.as_deref() == Some(mark.id.as_str()) {
                    break 'all;
                }
                let sort = match (mark.is_user, mark.kind.as_str()) {
                    (true, "harness") => self.sort_of(journal, &mark.id),
                    (true, kind) => sort_named(kind),
                    _ => Sort::Reply,
                };
                let sent = Sent {
                    link: 0,
                    message: mark.id.to_string(),
                    sort,
                    body: Body {
                        digest: String::new(),
                        bytes: mark.bytes,
                        at: None,
                    },
                };
                match &last {
                    Some(last) if mark.seq == last.summary_seq => summary.push(sent),
                    Some(last) if mark.seq < last.from_seq => {}
                    _ if is_summary(mark.seq) => {}
                    _ => messages.push(sent),
                }
            }
            if is_end {
                break;
            }
        }
        summary.append(&mut messages);
        Ok(summary)
    }

    fn sort_of(&self, journal: &Store, message: &MessageId) -> Sort {
        let message = journal.message(&self.take, message);
        message.map_or(Sort::Note, |stored| Sort::of(&stored.message))
    }

    /// What `rest` says about a request beside its messages.
    pub fn given(&self, rest: &RestOf) -> Given {
        #[derive(Deserialize)]
        struct Told {
            text: String,
        }
        let read = |body: &Option<Body>| self.text(body.as_ref()?);
        let instructions = read(&rest.system).and_then(|text| {
            let told: Vec<Told> = serde_json::from_slice(&text).ok()?;
            let name = |n: usize| rest.parts.get(n).cloned().unwrap_or_default();
            let part = |(n, told): (usize, Told)| Instruction {
                name: name(n),
                text: told.text,
            };
            Some(told.into_iter().enumerate().map(part).collect())
        });
        let tools = read(&rest.tools).and_then(|text| {
            let specs: Vec<ToolSpec> = serde_json::from_slice(&text).ok()?;
            let offered = |spec: ToolSpec| Offered {
                bytes: (spec.description.len() + spec.input_schema.to_string().len()) as u64,
                name: spec.name,
                about: spec.description,
                is_hidden: spec.deferred,
            };
            Some(specs.into_iter().map(offered).collect())
        });
        let settings = rest.settings.as_deref();
        Given {
            instructions,
            tools,
            settings: settings.and_then(|text| serde_json::from_str(text).ok()),
        }
    }

    /// The messages of a request from number `from` on, at most `limit`, each text cut off after `most` bytes.
    pub fn items(
        &self,
        journal: &Store,
        carried: &Carried,
        from: u64,
        limit: u32,
        most: usize,
    ) -> Result<Vec<Item>> {
        let first = usize::try_from(from).unwrap_or(usize::MAX);
        let those = carried.messages.iter().zip(0..).skip(first);
        let mut items = Vec::new();
        for (sent, place) in those.take(limit as usize) {
            let (message, source) = self.message_of(journal, sent);
            let mut pieces = Vec::new();
            for block in message.iter().flat_map(|message| &message.blocks) {
                pieces.push(self.piece(carried.by, block, most)?);
            }
            items.push(Item {
                place,
                message: sent.message.clone(),
                sort: sent.sort,
                bytes: sent.body.bytes,
                source,
                pieces,
            });
        }
        Ok(items)
    }

    /// What each of the messages at these `places` of a request says, as a word that two messages share when they say the
    /// same, whatever their names and whatever the model thought first. `None` when nobody knows what was sent.
    pub fn says(&self, journal: &Store, carried: &Carried, places: &[u64]) -> Vec<Option<String>> {
        let says = |place: &u64| {
            let sent = carried.messages.get(usize::try_from(*place).ok()?)?;
            let (message, source) = self.message_of(journal, sent);
            let blocks = message.filter(|_| source != Source::Differs)?.blocks;
            let own = blocks.into_iter().filter_map(|block| match block {
                Block::Thinking { .. } => None,
                Block::ToolCall { name, input, .. } => {
                    let id = String::new();
                    Some(Block::ToolCall { id, name, input })
                }
                Block::ToolResult {
                    is_error, parts, ..
                } => Some(Block::ToolResult {
                    call_id: String::new(),
                    is_error,
                    parts,
                }),
                block => Some(block),
            });
            let own: Vec<Block> = own.collect();
            Some(digest(&serde_json::to_vec(&(sent.sort, own)).ok()?))
        };
        places.iter().map(says).collect()
    }

    /// The message that `event` is, or the reply to it when it is a request, each text cut off after `most` bytes. `None`
    /// when it is neither, or nobody has the message.
    pub fn message(
        &self,
        journal: &Store,
        event: &Event,
        most: usize,
    ) -> Result<Option<Vec<Piece>>> {
        let id = match event.kind {
            Kind::Message | Kind::Request => event.of.as_deref(),
            _ => None,
        };
        let Some(id) = id else {
            return Ok(None);
        };
        let message = if event.by == 0 {
            let id = MessageId::parse(id).ok();
            let stored = id.and_then(|id| journal.message(&self.take, &id).ok());
            stored.map(|stored| stored.message)
        } else {
            self.carried_later(event, id)?
        };
        let pieces = message.map(|message| {
            let blocks = message.blocks.iter();
            let pieces = blocks.map(|block| self.piece(event.by, block, most));
            pieces.collect::<Result<Vec<_>>>()
        });
        pieces.transpose()
    }

    /// The message `id` of a helper. Nobody keeps its conversation, but its next request had it.
    fn carried_later(&self, event: &Event, id: &str) -> Result<Option<Message>> {
        let Some(next) = self.request_after(event)? else {
            return Ok(None);
        };
        let sent = self.sent(next)?;
        let sent = sent.iter().rfind(|sent| sent.message == id);
        let text = sent.and_then(|sent| self.text(&sent.body));
        Ok(text.and_then(|text| serde_json::from_slice(&text).ok()))
    }

    /// The request that whoever did `event` sent next.
    pub fn request_after(&self, event: &Event) -> Result<Option<i64>> {
        let mut read = self.db.prepare_cached(
            "SELECT id FROM events WHERE id > ?1 AND by = ?2 AND kind = 2 ORDER BY id LIMIT 1",
        )?;
        let next = read.query_row(params![event.id, event.by], |row| row.get(0));
        Ok(next.optional()?)
    }

    /// The message that `sent` tells of, and whether it is what was sent.
    fn message_of(&self, journal: &Store, sent: &Sent) -> (Option<Message>, Source) {
        let kept = || serde_json::from_slice(&self.text(&sent.body)?).ok();
        if let Some(message) = kept() {
            return (Some(message), Source::Sent);
        }
        let stored = MessageId::parse(&sent.message).ok().and_then(|id| {
            let stored = journal.message(&self.take, &id).ok()?;
            Some(stored.message)
        });
        let Some(mut message) = stored else {
            return (None, Source::Missing);
        };
        if sent.body.digest.is_empty() {
            return (Some(message), Source::Saved);
        }
        let is_it = |message: &Message| {
            let value = serde_json::to_value(message);
            let text = value.and_then(|value| serde_json::to_vec(&value));
            text.is_ok_and(|text| digest(&text) == sent.body.digest)
        };
        if is_it(&message) {
            return (Some(message), Source::Sent);
        }
        // The conversation gave it a time when it was saved, which the process that wrote it does not send.
        let time = std::mem::take(&mut message.meta.created_ms);
        let is_sent = is_it(&message);
        message.meta.created_ms = time;
        let source = if is_sent {
            Source::Sent
        } else {
            Source::Differs
        };
        (Some(message), source)
    }

    fn piece(&self, by: u32, block: &Block, most: usize) -> Result<Piece> {
        Ok(match block {
            Block::Text { text } => Piece::Text {
                text: start_of(text, most),
                bytes: text.len() as u64,
            },
            Block::Thinking { text } => Piece::Thought {
                bytes: text.len() as u64,
            },
            Block::ToolCall { id, name, input } => {
                let text = input.to_string();
                Piece::Call {
                    id: id.clone(),
                    event: self.known_call(by, id)?.map(|(event, ..)| event),
                    tool: name.clone(),
                    text: start_of(&text, most),
                    bytes: text.len() as u64,
                }
            }
            Block::ToolResult {
                call_id,
                is_error,
                parts,
            } => {
                let texts = parts.iter().filter_map(|part| match part {
                    Part::Text { text } => Some(text.as_str()),
                    Part::Image { .. } => None,
                });
                let texts: Vec<&str> = texts.collect();
                let text = texts.join("\n");
                let known = self.known_call(by, call_id)?;
                let (event, tool, is_cut) = match known {
                    Some((event, tool, is_cut)) => (Some(event), Some(tool), is_cut),
                    None => (None, None, None),
                };
                Piece::Result {
                    id: call_id.clone(),
                    event,
                    tool,
                    is_error: *is_error,
                    is_cut,
                    text: start_of(&text, most),
                    bytes: text.len() as u64,
                    pictures: (parts.len() - texts.len()) as u64,
                }
            }
            Block::Image { .. } => Piece::Picture,
            Block::Document { name, .. } => Piece::Document { name: name.clone() },
            Block::Opaque { .. } => Piece::Closed,
        })
    }

    /// The event of a call by its id, with the name of the tool and whether what it gave was cut.
    fn known_call(&self, by: u32, id: &str) -> Result<Option<(i64, String, Option<bool>)>> {
        let mut read = self.db.prepare_cached(
            "SELECT e.id, n.name, c.is_cut FROM events e JOIN names n ON n.id = e.name \
               LEFT JOIN calls c ON c.event = e.id \
             WHERE e.mark = ?1 AND e.of = ?2 AND e.by = ?3 AND e.kind = 3 ORDER BY e.id DESC LIMIT 1",
        )?;
        let found = read.query_row(params![mark(id), id, by], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        });
        Ok(found.optional()?)
    }
}

/// The sort of a message of the user's role by what the conversation says it is.
fn sort_named(kind: &str) -> Sort {
    match kind {
        "tool_results" => Sort::Results,
        "bounce_summary" => Sort::Summary,
        "harness" => Sort::Note,
        "pedal" => Sort::Added,
        "helper_report" => Sort::Report,
        _ => Sort::You,
    }
}

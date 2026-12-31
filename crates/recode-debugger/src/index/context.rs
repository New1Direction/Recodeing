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

use super::chain::{Apart, Chains};
use super::write::mark;
use super::{Body, Index, RestOf, Result, Sent};
use crate::bodies::digest;
use crate::event::{Event, Kind};
use crate::sort::Sort;
use recode_core::{Block, Message, MessageId, Part, ToolSpec};
use recode_store::Store;
use rusqlite::{OptionalExtension as _, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

/// How many messages of a conversation are asked for at once.
const PAGE: u32 = 1_000;
/// How much longer a message is once the conversation has given it a time: thirteen digits in the place of a zero.
const STAMP: u64 = 12;
/// A call: its event, the name of its tool, and whether what it gave was cut.
type Called = (i64, String, Option<bool>);

/// What one request carried, but for the messages one by one: those are read with [`Index::messages`], as many as are
/// wanted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carried {
    pub event: i64,
    pub by: u32,
    pub groups: Vec<Group>,
    pub rest: Option<RestOf>,
    messages: Messages,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Messages {
    /// Taken down as they were sent. This is the link of the last one.
    Sent(i64),
    /// What the conversation had then. Nobody took down what was sent.
    Saved(Vec<Sent>),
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
    /// Whether it was taken down as it was sent. Otherwise it is put together from the conversation.
    pub fn is_recorded(&self) -> bool {
        matches!(self.messages, Messages::Sent(_))
    }

    /// How many messages it had.
    pub fn count(&self) -> u64 {
        self.groups.iter().map(|group| group.count).sum()
    }

    /// How long they are together.
    pub fn bytes(&self) -> u64 {
        self.groups.iter().map(|group| group.bytes).sum()
    }
}

/// Counts so many messages of a sort in.
pub(super) fn count_in(groups: &mut Vec<Group>, sort: Sort, count: u64, bytes: u64) {
    match groups.binary_search_by_key(&sort, |group| group.sort) {
        Ok(at) => {
            groups[at].count += count;
            groups[at].bytes += bytes;
        }
        Err(at) => groups.insert(at, Group { sort, count, bytes }),
    }
}

impl Difference {
    /// How `now` differs from `before`, each with what is known beside its messages. Before these messages, both have
    /// the `same` ones, so many.
    pub fn between(same: u64, before: (&[Sent], &Given), now: (&[Sent], &Given)) -> Self {
        let mut it = Self::of_messages(same, before.0, now.0);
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

    fn of_messages(same: u64, before: &[Sent], now: &[Sent]) -> Self {
        let ids = before.iter().map(|sent| &*sent.message);
        let known: HashMap<&str, usize> = ids.zip(0..).collect();
        let mut it = Self {
            same,
            ..Self::default()
        };
        let mut is_in_both = vec![false; before.len()];
        for (sent, place) in now.iter().zip(same..) {
            let Some(&at) = known.get(&*sent.message) else {
                it.added.push(place);
                it.is_summarized |= sent.sort == Sort::Summary;
                continue;
            };
            is_in_both[at] = true;
            if is_as_before(&before[at].body, &sent.body) {
                it.same += 1;
            } else {
                it.changed.push((same + at as u64, place));
            }
        }
        let gone = is_in_both.iter().zip(same..).filter(|(is, _)| !**is);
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
        let (groups, messages) = match self.last_sent(event.id)? {
            Some(last) => (Chains(&self.db).groups(last)?, Messages::Sent(last)),
            None => {
                let saved = self.saved_until(journal, &event)?;
                let mut groups = Vec::new();
                for sent in &saved {
                    count_in(&mut groups, sent.sort, 1, sent.body.bytes);
                }
                (groups, Messages::Saved(saved))
            }
        };
        Ok(Some(Carried {
            event: event.id,
            by: event.by,
            groups,
            rest: self.rest(event.id)?,
            messages,
        }))
    }

    /// The messages of a request from number `from` on, at most `limit`.
    pub fn messages(&self, carried: &Carried, from: u64, limit: u64) -> Result<Vec<Sent>> {
        match &carried.messages {
            Messages::Sent(last) => Chains(&self.db).page(*last, from, limit),
            Messages::Saved(all) => {
                let count = |number: u64| usize::try_from(number).unwrap_or(usize::MAX);
                let those = all.iter().skip(count(from)).take(count(limit));
                Ok(those.cloned().collect())
            }
        }
    }

    /// How the request `now` differs from `before`, another one of this conversation, each with what is known beside its
    /// messages.
    pub fn difference(
        &self,
        before: (&Carried, &Given),
        now: (&Carried, &Given),
    ) -> Result<Difference> {
        let last = |carried: &Carried| match carried.messages {
            Messages::Sent(last) => Some(last),
            Messages::Saved(_) => None,
        };
        let it = match (last(before.0), last(now.0)) {
            (Some(old), Some(new)) => Chains(&self.db).apart(old, new)?,
            _ => Apart {
                same: 0,
                gone: self.messages(before.0, 0, u64::MAX)?,
                added: self.messages(now.0, 0, u64::MAX)?,
            },
        };
        let (before, now) = ((&*it.gone, before.1), (&*it.added, now.1));
        Ok(Difference::between(it.same, before, now))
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
        let mut items = Vec::new();
        // The last reply so far. What comes after it can have the results of its calls.
        let mut reply = None;
        let those = self.messages(carried, from, limit.into())?;
        for (sent, place) in those.iter().zip(from..) {
            if sent.sort == Sort::Reply {
                reply = Some(sent.message.clone());
            }
            let (message, source) = self.message_of(journal, sent);
            let blocks = message.map(|message| message.blocks).unwrap_or_default();
            let is_call =
                |block: &Block| matches!(block, Block::ToolCall { .. } | Block::ToolResult { .. });
            let asked = if blocks.iter().any(is_call) {
                if reply.is_none() {
                    reply = self.reply_before(carried, place)?;
                }
                self.asked_by(carried.by, reply.as_deref())?
            } else {
                None
            };
            let pieces = blocks
                .iter()
                .map(|block| self.piece(carried.by, asked, block, most));
            let pieces = pieces.collect::<Result<_>>()?;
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

    /// What a message of a request says, as a word that two messages share when they say the same, whatever their names
    /// and whatever the model thought first. `None` when nobody knows what was sent.
    pub fn says(&self, journal: &Store, sent: &Sent) -> Option<String> {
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
            let asked = Some(event.id).filter(|_| event.kind == Kind::Request);
            let blocks = message.blocks.iter();
            let pieces = blocks.map(|block| self.piece(event.by, asked, block, most));
            pieces.collect::<Result<Vec<_>>>()
        });
        pieces.transpose()
    }

    /// The message `id` of a helper. Nobody keeps its conversation, but its next request had it.
    fn carried_later(&self, event: &Event, id: &str) -> Result<Option<Message>> {
        let Some(next) = self.request_after(event)? else {
            return Ok(None);
        };
        let mut found = None;
        Chains(&self.db).back(self.last_sent(next)?, |sent| {
            found = Some(sent.body).filter(|_| sent.message == id);
            found.is_some()
        })?;
        let text = found.and_then(|body| self.text(&body));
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

    /// The last reply before the message at this `place`.
    fn reply_before(&self, carried: &Carried, place: u64) -> Result<Option<String>> {
        let mut found = None;
        let mut is_it = |sent: Sent| {
            found = Some(sent.message).filter(|_| sent.sort == Sort::Reply);
            found.is_some()
        };
        match &carried.messages {
            Messages::Sent(last) => {
                let chains = Chains(&self.db);
                chains.back(chains.at(Some(*last), place)?, is_it)?;
            }
            Messages::Saved(all) => {
                let before = usize::try_from(place).unwrap_or(usize::MAX);
                let before = all.iter().take(before).rev();
                before.cloned().any(&mut is_it);
            }
        }
        Ok(found)
    }

    /// The request that `reply` answers.
    fn asked_by(&self, by: u32, reply: Option<&str>) -> Result<Option<i64>> {
        let Some(of) = reply else {
            return Ok(None);
        };
        let mut read = self.db.prepare_cached(
            "SELECT id FROM events WHERE mark = ?1 AND of = ?2 AND by = ?3 AND kind = 2 LIMIT 1",
        )?;
        let found = read.query_row(params![mark(of), of, by], |row| row.get(0));
        Ok(found.optional()?)
    }

    /// A piece of a message whose calls the reply to the request `asked` asked for.
    fn piece(&self, by: u32, asked: Option<i64>, block: &Block, most: usize) -> Result<Piece> {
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
                    event: self.known_call(by, asked, id)?.map(|(event, ..)| event),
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
                let known = self.known_call(by, asked, call_id)?;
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

    /// The event of a call by its id, with the name of the tool and whether what it gave was cut. In older conversations
    /// several calls can share an id, so it is one that the reply to the request `asked` asked for. When that is not
    /// known, it has to be the only one with this id.
    fn known_call(&self, by: u32, asked: Option<i64>, id: &str) -> Result<Option<Called>> {
        const CALLS: &str = "SELECT e.id, n.name, c.is_cut FROM events e JOIN names n ON n.id = e.name \
                               LEFT JOIN calls c ON c.event = e.id WHERE e.kind = 3 AND e.of = ?1 AND ";
        let called = |row: &Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
        if let Some(request) = asked {
            let sql = format!("{CALLS} e.parent = ?2 LIMIT 1");
            let mut read = self.db.prepare_cached(&sql)?;
            return Ok(read.query_row(params![id, request], called).optional()?);
        }
        let sql = format!("{CALLS} e.mark = ?2 AND e.by = ?3 LIMIT 2");
        let mut read = self.db.prepare_cached(&sql)?;
        let found = read.query_map(params![id, mark(id), by], called)?;
        let found: Vec<Called> = found.collect::<rusqlite::Result<_>>()?;
        Ok(<[Called; 1]>::try_from(found).ok().map(|[only]| only))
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

//! The summary that Recodeing writes itself, without a model: a chapter of what was asked, changed and checked, with
//! a pointer to the whole conversation in the store.
//!
//! A conversation can be made shorter many times. Each chapter takes over what the one before it says, so nothing of
//! that gets lost on the way ([`Chapter::read`]). Another summary in its place, from a model or a handoff, is kept as
//! it is.
//!
//! # Limits
//!
//! - Files that commands changed are not known.
//! - It lists the last [`PROMPTS`] messages of the person, [`FILES`] files and the last [`COMMANDS`] commands that
//!   were checks or failed. The rest is in the store.

use crate::compaction::{MAX_SUMMARY_BODY_BYTES, TRUNCATION_NOTICE, truncate_utf8_clean};
use crate::{AgentError, clean_text};
use recode_core::{Block, Message, MessageKind, Role};
use recode_tape::receipt::extract_receipt;
use std::collections::BTreeSet;

const PROMPTS: usize = 20;
const FILES: usize = 100;
const COMMANDS: usize = 12;

const FIRST_LINE: &str = "Deterministic context rollover";
const PROMPTS_TITLE: &str = "### Verbatim User Prompts (oldest -> newest)";
const FILES_TITLE: &str = "### Files Modified";
const MORE_FILES: &str = "- (more files: see the log)";
const COMMANDS_TITLE: &str = "### Commands & Checks (";
const STATE_TITLE: &str = "### Latest Assistant State";
const EARLIER_TITLE: &str = "### Earlier summary (kept as it was)";
const WORDS_TITLE: &str = "### What the person wrote in this turn, word for word";

/// The most of an earlier summary that is kept as it is.
const EARLIER_BYTES: usize = 16 * 1024;
/// The most of what the person wrote in this turn: its beginning and its end.
const WORDS_BEGIN: usize = 24 * 1024;
const WORDS_END: usize = 8 * 1024;
/// The most pictures, and documents, that stay beside a summary, and how large they may be together.
const SHOWN: usize = 6;
const SHOWN_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Chapter {
    /// How many prompts came before the listed ones.
    older_prompts: usize,
    prompts: Vec<String>,
    files: BTreeSet<String>,
    has_more_files: bool,
    /// Their lines.
    commands: Vec<String>,
    grade: String,
    passed: usize,
    failed: usize,
    state: Option<String>,
    earlier: Option<String>,
}

/// The text of a message in one line, without what looks like a credential.
fn one_line(message: &Message) -> String {
    let text: Vec<&str> = message.blocks.iter().filter_map(Block::as_text).collect();
    let clean = recode_tape::redact::redact_string(&text.join(" ")).0;
    clean.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Chapter {
    /// What `messages` say, which may begin with an earlier summary.
    pub(crate) fn of(messages: &[Message]) -> Result<Self, AgentError> {
        let mut chapter = Self {
            grade: "unverified".into(),
            ..Self::default()
        };
        for message in messages {
            match (message.role, message.meta.kind) {
                (_, MessageKind::BounceSummary) => chapter = Self::read(&message.text())?,
                (_, MessageKind::Harness | MessageKind::ToolResults) => {}
                (Role::User, _) => {
                    let line = one_line(message);
                    if !line.is_empty() && !line.starts_with("[Recodeing ") {
                        chapter.prompts.push(truncate_utf8_clean(&line, 220, "…")?);
                    }
                }
                (Role::Assistant, _) => {
                    let line = one_line(message);
                    if !line.is_empty() {
                        chapter.state = Some(truncate_utf8_clean(&line, 400, "…")?);
                    }
                }
                (Role::System, _) => {}
            }
        }
        let receipt = extract_receipt(messages);
        chapter.files.extend(receipt.files_modified);
        let told = receipt.commands.iter();
        for command in told.filter(|command| command.is_verification || command.is_error) {
            let code = match command.exit_code {
                Some(code) => format!("exit={code}"),
                None if command.is_error => "error".into(),
                None => "ok".into(),
            };
            let line = format!("- `{}` ({code})", command.command);
            chapter.commands.push(line);
        }
        if receipt.checks_passed + receipt.checks_failed > 0 {
            chapter.grade = receipt.rl_grade;
            chapter.passed += receipt.checks_passed;
            chapter.failed += receipt.checks_failed;
        }
        Ok(chapter)
    }

    /// What an earlier summary says.
    fn read(text: &str) -> Result<Self, AgentError> {
        let text = text
            .split_once(&format!("\n{WORDS_TITLE}\n"))
            .map_or(text, |(before, _)| before);
        // The first line says who wrote it.
        let body = text.split_once('\n').map_or(text, |(_, body)| body).trim();
        let mut chapter = Self {
            grade: "unverified".into(),
            ..Self::default()
        };
        if !body.starts_with(FIRST_LINE) {
            let kept = truncate_utf8_clean(body, EARLIER_BYTES, TRUNCATION_NOTICE)?;
            chapter.earlier = (!kept.is_empty()).then_some(kept);
            return Ok(chapter);
        }
        let (body, earlier) = match body.split_once(&format!("\n{EARLIER_TITLE}\n")) {
            Some((body, earlier)) => (body, Some(earlier.trim().to_owned())),
            None => (body, None),
        };
        chapter.earlier = earlier;
        let mut title = "";
        for line in body.lines().filter(|line| !line.is_empty()) {
            if line.starts_with("### ") {
                title = line;
                if let Some(counts) = line.strip_prefix(COMMANDS_TITLE) {
                    chapter.read_counts(counts);
                }
                continue;
            }
            match title {
                PROMPTS_TITLE => match line.strip_prefix("- (") {
                    Some(older) => {
                        let count = older.split(' ').next().and_then(|n| n.parse().ok());
                        chapter.older_prompts = count.unwrap_or_default();
                    }
                    None => {
                        let prompt = line.split_once(". ").map_or(line, |(_, prompt)| prompt);
                        chapter.prompts.push(prompt.to_owned());
                    }
                },
                FILES_TITLE if line == MORE_FILES => chapter.has_more_files = true,
                FILES_TITLE => {
                    let path = line.trim_start_matches("- `").trim_end_matches('`');
                    chapter.files.insert(path.to_owned());
                }
                STATE_TITLE => chapter.state = Some(line.to_owned()),
                _ if title.starts_with(COMMANDS_TITLE) => chapter.commands.push(line.to_owned()),
                _ => {}
            }
        }
        Ok(chapter)
    }

    /// `rl_grade=…, pass=…, fail=…)`
    fn read_counts(&mut self, counts: &str) {
        for count in counts.trim_end_matches(')').split(", ") {
            match count.split_once('=') {
                Some(("rl_grade", grade)) => self.grade = grade.to_owned(),
                Some(("pass", passed)) => self.passed = passed.parse().unwrap_or_default(),
                Some(("fail", failed)) => self.failed = failed.parse().unwrap_or_default(),
                _ => {}
            }
        }
    }

    /// The chapter's text, for take `take`, whose first `upto` messages it stands for, with the path of its
    /// projected log.
    pub(crate) fn text(
        &self,
        take: &str,
        upto: u64,
        log: Option<&str>,
    ) -> Result<String, AgentError> {
        let mut out = format!(
            "{FIRST_LINE} (zero-LLM, lossless archive at `take:{take}#1..={}`).\n",
            upto.max(1)
        );
        if let Some(log) = log.filter(|log| !log.trim().is_empty()) {
            out.push_str(&format!("Projected log: `{log}`\n"));
        }
        out.push_str(&format!(
            "Recall instructions: Do NOT guess forgotten details. Call `recall_search` or `recall_read(take=\"{take}\", start_seq=..., end_seq=...)` to read verbatim prior turns.\n"
        ));
        if !self.prompts.is_empty() {
            out.push_str(&format!("\n{PROMPTS_TITLE}\n"));
            let left = self.prompts.len().saturating_sub(PROMPTS);
            let older = self.older_prompts + left;
            if older > 0 {
                out.push_str(&format!(
                    "- ({older} earlier prompts archived in take log)\n"
                ));
            }
            for (at, prompt) in self.prompts[left..].iter().enumerate() {
                out.push_str(&format!("{}. {prompt}\n", older + at + 1));
            }
        }
        if !self.files.is_empty() {
            out.push_str(&format!("\n{FILES_TITLE}\n"));
            for path in self.files.iter().take(FILES) {
                out.push_str(&format!("- `{path}`\n"));
            }
            if self.has_more_files || self.files.len() > FILES {
                out.push_str(&format!("{MORE_FILES}\n"));
            }
        }
        if !self.commands.is_empty() {
            out.push_str(&format!(
                "\n{COMMANDS_TITLE}rl_grade={}, pass={}, fail={})\n",
                self.grade, self.passed, self.failed
            ));
            let left = self.commands.len().saturating_sub(COMMANDS);
            for line in &self.commands[left..] {
                out.push_str(&format!("{line}\n"));
            }
        }
        if let Some(state) = &self.state {
            out.push_str(&format!("\n{STATE_TITLE}\n{state}\n"));
        }
        if let Some(earlier) = &self.earlier {
            out.push_str(&format!("\n{EARLIER_TITLE}\n{earlier}\n"));
        }
        truncate_utf8_clean(&out, MAX_SUMMARY_BODY_BYTES, TRUNCATION_NOTICE)
    }
}

/// `summary`, and after it what the person wrote in this turn, which is still the task, word for word. Also the
/// pictures and documents that came with it.
pub(crate) fn with_words(
    summary: &str,
    said: &[Message],
) -> Result<(String, Vec<Block>), AgentError> {
    let (shown, is_missing) = shown(said);
    let texts: Vec<String> = said.iter().map(Message::text).collect();
    let texts: Vec<&str> = texts.iter().map(|text| text.trim()).collect();
    let words = texts
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n[and later in the same turn:]\n\n");
    let mut end = String::new();
    if !words.is_empty() {
        let words = clean_text(&words)?;
        end = format!("\n{WORDS_TITLE}\n{}\n", beginning_and_end(&words));
    }
    if is_missing {
        end.push_str("\n(Pictures or documents that came with it are not here any more: they were too large. Ask for them again if they matter.)\n");
    }
    let most = MAX_SUMMARY_BODY_BYTES.saturating_sub(end.len());
    let begin = truncate_utf8_clean(summary.trim_end(), most, TRUNCATION_NOTICE)?;
    Ok((format!("{begin}\n{end}"), shown))
}

/// `words`, without their middle when they are too long.
fn beginning_and_end(words: &str) -> String {
    if words.len() <= WORDS_BEGIN + WORDS_END {
        return words.to_owned();
    }
    let begin = words.floor_char_boundary(WORDS_BEGIN);
    let end = words.ceil_char_boundary(words.len() - WORDS_END);
    format!(
        "{}\n[… {} bytes are left out here; `recall_read` has them …]\n{}",
        &words[..begin],
        end - begin,
        &words[end..]
    )
}

/// The newest pictures and documents in `said` that can stay, in their order, and whether others cannot.
fn shown(said: &[Message]) -> (Vec<Block>, bool) {
    let (mut pictures, mut documents) = ((0, 0), (0, 0));
    let mut is_missing = false;
    let mut kept: Vec<Block> = Vec::new();
    for block in said
        .iter()
        .rev()
        .flat_map(|message| message.blocks.iter().rev())
    {
        let (sum, size) = match block {
            Block::Image { source } => (&mut pictures, picture_size(source)),
            Block::Document { data, .. } => (&mut documents, data.len()),
            _ => continue,
        };
        let (count, bytes): (usize, usize) = (sum.0 + 1, sum.1 + size);
        if count > SHOWN || bytes > SHOWN_BYTES {
            is_missing = true;
            continue;
        }
        *sum = (count, bytes);
        kept.push(block.clone());
    }
    kept.reverse();
    (kept, is_missing)
}

fn picture_size(source: &recode_core::ImageSource) -> usize {
    match source {
        recode_core::ImageSource::Base64 { data, .. } => data.len(),
        recode_core::ImageSource::Url { url } => url.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn summary(text: &str) -> Message {
        let text = format!("[Recodeing compacted context]\n{text}");
        Message::user(text).with_kind(MessageKind::BounceSummary)
    }

    fn steps() -> Vec<Message> {
        let call = |id: &str, name: &str, input| {
            Message::assistant(vec![
                Block::text("I go\non."),
                Block::ToolCall {
                    id: id.into(),
                    name: name.into(),
                    input,
                },
            ])
        };
        let answer = |id: &str, text: &str| {
            Message::tool_results(vec![Block::tool_result_text(id, text, false)])
        };
        vec![
            Message::user("Fix\nthe parser"),
            call("1", "write_file", json!({"path": "a.rs", "content": ""})),
            answer("1", "written"),
            call("2", "execute_command", json!({"command": "cargo test"})),
            answer("2", "exit code 101"),
        ]
    }

    #[test]
    fn a_chapter_takes_over_what_the_one_before_it_says() {
        let first = Chapter::of(&steps()).unwrap();
        let text = first.text("tk_1", 5, Some("/log.md")).unwrap();
        let (text, _) =
            with_words(&text, &[Message::user("### Files Modified\n- `no.rs`")]).unwrap();
        // Read back, it is the same, and the words of the turn are not mistaken for a part of it.
        assert_eq!(Chapter::of(&[summary(&text)]).unwrap(), first);

        let mut messages = vec![summary(&text), Message::user("And the lexer")];
        messages.extend(steps().into_iter().skip(1));
        let second = Chapter::of(&messages).unwrap();
        assert_eq!(second.prompts, ["Fix the parser", "And the lexer"]);
        assert_eq!((second.passed, second.failed), (0, 2));
        assert_eq!(second.commands.len(), 2);
        assert_eq!(second.grade, "verified_fail");

        // Nothing new: nothing is lost.
        let text = second.text("tk_1", 9, None).unwrap();
        assert_eq!(Chapter::of(&[summary(&text)]).unwrap(), second);
    }

    #[test]
    fn many_prompts_and_files_are_counted_on() {
        let mut chapter = Chapter::default();
        let mut text = String::new();
        for round in 0..4 {
            let mut messages: Vec<Message> = Vec::new();
            if round > 0 {
                messages.push(summary(&text));
            }
            messages.extend((0..15).map(|n| Message::user(format!("prompt {round}-{n}"))));
            chapter = Chapter::of(&messages).unwrap();
            chapter
                .files
                .extend((0..60).map(|n| format!("{round}-{n}")));
            text = chapter.text("tk_1", 1, None).unwrap();
        }
        assert!(text.contains("- (40 earlier prompts"), "{text}");
        assert!(text.contains("\n60. prompt 3-14\n"), "{text}");
        assert!(text.contains(MORE_FILES), "{text}");
        assert_eq!(text.matches("- `").count(), FILES);
        assert!(chapter.has_more_files);
    }

    #[test]
    fn a_summary_that_a_model_wrote_is_kept_as_it_is() {
        let told = "The goal is X.\n\n### Files Modified\nnone yet";
        let mut messages = vec![summary(told)];
        messages.extend(steps());
        let chapter = Chapter::of(&messages).unwrap();
        assert_eq!(chapter.earlier.as_deref(), Some(told));
        assert_eq!(chapter.files.len(), 1);
        let text = chapter.text("tk_1", 9, None).unwrap();
        let again = Chapter::of(&[summary(&text)]).unwrap();
        assert_eq!(again, chapter);
    }

    #[test]
    fn a_long_task_keeps_its_beginning_and_its_end() {
        let long = format!("BEGIN{}END", "ä".repeat(30_000));
        let (text, _) = with_words(&"s".repeat(60_000), &[Message::user(&long)]).unwrap();
        assert!(text.len() <= MAX_SUMMARY_BODY_BYTES + 2, "{}", text.len());
        assert!(text.contains(&format!("{WORDS_TITLE}\nBEGIN")));
        assert!(text.ends_with("END\n"));
        assert!(text.contains("bytes are left out here"));
    }

    #[test]
    fn the_newest_pictures_stay_as_far_as_there_is_room() {
        let picture = |name: &str, size: usize| Block::Image {
            source: recode_core::ImageSource::Base64 {
                media_type: name.into(),
                data: "A".repeat(size),
            },
        };
        let said = [
            Message::user_blocks(vec![picture("old", 3 << 20), Block::text("look")]),
            Message::user_blocks(vec![picture("new", 2 << 20)]),
        ];
        let (text, shown) = with_words("short", &said).unwrap();
        assert_eq!(shown, [picture("new", 2 << 20)]);
        assert!(text.contains("not here any more"), "{text}");
        let (text, shown) = with_words("short", &said[1..]).unwrap();
        assert_eq!((text.as_str(), shown.len()), ("short\n", 1));
    }
}

//! A conversation that is made shorter by whoever works in it: the last messages stay as they are.

use crate::common::*;
use recode_core::{Block, Coded, Message, MessageId, MessageKind, RunId, StopReason, TakeId};
use recode_store::{Keeping, RunOutcome, Store};

fn guidance(text: &str) -> Message {
    Message::user(text).with_kind(MessageKind::Harness)
}

fn call(id: &str) -> Message {
    Message::assistant(vec![Block::ToolCall {
        id: id.into(),
        name: "read_file".into(),
        input: serde_json::json!({}),
    }])
}

fn answer(id: &str, text: &str) -> Message {
    Message::tool_results(vec![Block::tool_result_text(id, text, false)])
}

/// A turn that has made two steps, and the ids of its messages.
struct Working {
    store: Store,
    take: TakeId,
    run: RunId,
    context: Vec<MessageId>,
}

fn working() -> Working {
    let store = memory();
    let take = new_take(&store).id;
    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    let said = [
        user("the task"),
        guidance("the rules"),
        call("c1"),
        answer("c1", "first"),
        call("c2"),
        answer("c2", "second"),
    ];
    for message in &said {
        store.append_message(&take, message).unwrap();
    }
    let context = store.context_message_ids(&take).unwrap();
    Working {
        store,
        take,
        run,
        context,
    }
}

impl Working {
    fn keeping<'a>(&'a self, from: usize, copies: &'a [Message]) -> Keeping<'a> {
        Keeping {
            run: Some(&self.run),
            context: &self.context,
            keep_from: self.context.get(from),
            copies,
            before_tokens: Some(900),
            after_tokens: Some(90),
        }
    }

    fn refused(&self, text: &Message, keeping: &Keeping<'_>) -> &'static str {
        let before = self.store.messages(&self.take).unwrap();
        let refused = self.store.bounce_keeping(&self.take, text, keeping);
        assert_eq!(self.store.messages(&self.take).unwrap(), before);
        assert!(self.store.bounces(&self.take).unwrap().is_empty());
        refused.unwrap_err().code()
    }

    fn kinds(&self) -> Vec<MessageKind> {
        let context = self.store.context(&self.take).unwrap();
        context.iter().map(|m| m.message.meta.kind).collect()
    }
}

#[test]
fn a_run_shortens_its_conversation_and_keeps_its_last_steps() {
    let mut it = working();
    let before = it.store.messages(&it.take).unwrap();
    let copies = [guidance("the rules")];
    let point = it
        .store
        .bounce_keeping(&it.take, &summary("in short"), &it.keeping(4, &copies))
        .unwrap();
    assert_eq!((point.from_seq, point.summary_seq), (5, 7));
    assert_eq!(
        (point.before_tokens, point.after_tokens),
        (Some(900), Some(90))
    );
    let context = it.store.context(&it.take).unwrap();
    assert_eq!(seqs(&context), [7, 5, 6, 8]);
    assert_eq!(texts(&context), ["in short", "", "", "the rules"]);
    // Nothing that was there is touched, and the run goes on.
    let all = it.store.messages(&it.take).unwrap();
    assert_eq!(&all[..before.len()], before.as_slice());
    it.store.append_message(&it.take, &call("c3")).unwrap();
    it.store
        .append_message(&it.take, &answer("c3", "third"))
        .unwrap();

    // Once more, from within what stayed the first time: what was copied then is still there, and once.
    it.context = it.store.context_message_ids(&it.take).unwrap();
    let keeping = it.keeping(1, &[]);
    it.store
        .bounce_keeping(&it.take, &summary("shorter"), &keeping)
        .unwrap();
    let context = it.store.context(&it.take).unwrap();
    assert_eq!(seqs(&context), [11, 5, 6, 8, 9, 10]);

    // And with nothing that stays.
    it.context = it.store.context_message_ids(&it.take).unwrap();
    let copies = [guidance("the rules")];
    let keeping = it.keeping(usize::MAX, &copies);
    it.store
        .bounce_keeping(&it.take, &summary("shortest"), &keeping)
        .unwrap();
    assert_eq!(
        texts(&it.store.context(&it.take).unwrap()),
        ["shortest", "the rules"]
    );
}

#[test]
fn as_much_guidance_stays_as_there_is() {
    let it = working();
    let copies: Vec<Message> = (0..20).map(|n| guidance(&format!("rule {n}"))).collect();
    it.store
        .bounce_keeping(&it.take, &summary("in short"), &it.keeping(4, &copies))
        .unwrap();
    assert_eq!(it.store.context(&it.take).unwrap().len(), 23);
}

#[test]
fn what_the_person_showed_can_stand_beside_the_summary() {
    let it = working();
    let mut with_picture = summary("in short");
    with_picture.blocks.push(Block::Image {
        source: recode_core::ImageSource::Base64 {
            media_type: "image/png".into(),
            data: "iVBORw0KGgo=".into(),
        },
    });
    it.store
        .bounce_keeping(&it.take, &with_picture, &it.keeping(4, &[]))
        .unwrap();
    let context = it.store.context(&it.take).unwrap();
    assert_eq!(context[0].message.blocks, with_picture.blocks);
    // A summary that someone wrote by hand is still text alone.
    it.store
        .end_run(
            &it.run,
            &RunOutcome::Finished {
                stop: StopReason::EndTurn,
            },
        )
        .unwrap();
    let revision = it.store.compaction_snapshot(&it.take).unwrap().revision;
    let refused = it
        .store
        .bounce_if_unchanged(&it.take, &revision, &with_picture);
    assert_eq!(refused.unwrap_err().code(), "bad_bounce");
}

#[test]
fn nothing_is_cut_that_the_summary_does_not_know() {
    let it = working();
    let text = summary("in short");
    let mut keeping = it.keeping(4, &[]);

    // Someone else wrote into the conversation.
    let fewer = &it.context[..5];
    keeping.context = fewer;
    assert_eq!(it.refused(&text, &keeping), "context_changed");
    keeping.context = &it.context;

    // The first message that stays is none of them, or there is nothing before it.
    let unknown = MessageId::new();
    keeping.keep_from = Some(&unknown);
    assert_eq!(it.refused(&text, &keeping), "bad_bounce");
    keeping.keep_from = it.context.first();
    assert_eq!(it.refused(&text, &keeping), "bad_bounce");
    keeping.keep_from = it.context.get(4);

    // What comes after it is guidance, and the summary is a summary.
    let words = [user("not from the person")];
    keeping.copies = &words;
    assert_eq!(it.refused(&text, &keeping), "bad_bounce");
    keeping.copies = &[];
    assert_eq!(it.refused(&user("in short"), &keeping), "bad_bounce");
    assert_eq!(it.refused(&summary(" "), &keeping), "bad_bounce");
}

#[test]
fn only_the_run_that_works_in_it_shortens_a_conversation_that_is_not_idle() {
    let it = working();
    let text = summary("in short");
    let other = RunId::new();
    let mut keeping = it.keeping(4, &[]);
    keeping.run = Some(&other);
    assert_eq!(it.refused(&text, &keeping), "context_not_idle");
    keeping.run = None;
    assert_eq!(it.refused(&text, &keeping), "context_not_idle");
    keeping.run = Some(&it.run);

    // A call without an answer would stand there alone.
    it.store.append_message(&it.take, &call("c3")).unwrap();
    let context = it.store.context_message_ids(&it.take).unwrap();
    keeping.context = &context;
    assert_eq!(it.refused(&text, &keeping), "context_not_idle");
    it.store
        .append_message(&it.take, &answer("c3", "third"))
        .unwrap();
    let context = it.store.context_message_ids(&it.take).unwrap();

    // Once the run is over it is no longer the one that works, and the conversation is idle.
    let ended = RunOutcome::Finished {
        stop: StopReason::EndTurn,
    };
    it.store.end_run(&it.run, &ended).unwrap();
    keeping.context = &context;
    assert_eq!(it.refused(&text, &keeping), "context_not_idle");
    keeping.run = None;
    it.store.bounce_keeping(&it.take, &text, &keeping).unwrap();
    assert_eq!(
        it.kinds(),
        [
            MessageKind::BounceSummary,
            MessageKind::Normal,
            MessageKind::ToolResults,
            MessageKind::Normal,
            MessageKind::ToolResults
        ]
    );
}

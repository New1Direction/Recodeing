//! Requests with very many messages are read page by page.

use super::*;
use crate::index::{Carried, Given, Group, Sent};

/// The message `name`, which is of another sort and length than its neighbours.
fn message(name: &str, n: usize) -> Added<'static> {
    let sort = [Sort::You, Sort::Reply, Sort::Results][n % 3];
    let digest = format!("digest of {name}{n}");
    Added(
        digest.into(),
        format!("{name}{n}").into(),
        n as u64 + 1,
        sort,
        None,
    )
}

type Messages = Vec<Added<'static>>;

/// A chat with three requests: one with 700 messages, one with 300 more, and one that goes on differently after 600. Gives
/// what each carried.
fn long(chat: &mut Chat) -> (Index, [(i64, Messages); 3]) {
    let of = |name: &str, range: std::ops::Range<usize>| -> Messages {
        range.map(|n| message(name, n)).collect()
    };
    let steps = [
        (0, of("m", 0..700)),
        (700, of("m", 700..1000)),
        (600, of("x", 600..605)),
    ];
    chat.at(1.0, 0, turn("rn_1"));
    let mut whole = Messages::new();
    let mut carried = Vec::new();
    for ((same, more), step) in steps.into_iter().zip(1_u32..) {
        whole.truncate(same);
        whole.extend(more.clone());
        carried.push(whole.clone());
        let id = format!("rn_1.{step}");
        let line = with_messages(request(&id, "rn_1", step, 0, &[]), same, more);
        chat.at(1.0 + f64::from(step), 0, line);
    }
    chat.save();
    let index = chat.index();
    let events = all(&index).into_iter();
    let ids = events.filter(|event| event.kind == Kind::Request);
    let told: Vec<_> = ids.map(|event| event.id).zip(carried).collect();
    (index, told.try_into().unwrap())
}

fn names(sent: &[Sent]) -> Vec<&str> {
    sent.iter().map(|sent| sent.message.as_str()).collect()
}

fn carried(chat: &Chat, index: &Index, request: i64) -> Carried {
    index.carried(&chat.store, request).unwrap().unwrap()
}

/// What there is of each sort, counted one by one.
fn counted(messages: &[Added<'_>]) -> Vec<Group> {
    let sorts = [Sort::You, Sort::Reply, Sort::Results];
    let group = |sort| {
        let those = messages.iter().filter(|one| one.3 == sort);
        Group {
            sort,
            count: those.clone().count() as u64,
            bytes: those.map(|one| one.2).sum(),
        }
    };
    sorts.map(group).to_vec()
}

#[test]
fn every_page_of_a_long_request_has_the_messages_it_was_sent_with() {
    let mut chat = chat();
    let (index, requests) = long(&mut chat);
    for (request, whole) in &requests {
        let it = carried(&chat, &index, *request);
        assert!(it.is_recorded());
        assert_eq!(it.count(), whole.len() as u64);
        assert_eq!(it.bytes(), whole.iter().map(|one| one.2).sum::<u64>());
        assert_eq!(it.groups, counted(whole));
        for from in [
            0, 1, 254, 255, 256, 257, 511, 512, 599, 600, 699, 700, 999, 1000, 5000,
        ] {
            for limit in [0, 1, 2, 50, 300, u64::MAX] {
                let page = index.messages(&it, from, limit).unwrap();
                let most = usize::try_from(limit).unwrap();
                let there = whole.iter().skip(from as usize).take(most);
                let there: Vec<&str> = there.map(|one| &*one.1).collect();
                assert_eq!(names(&page), there, "{limit} from {from}");
            }
        }
    }
}

#[test]
fn what_is_far_from_a_page_is_not_read_for_it() {
    let mut chat = chat();
    let (index, requests) = long(&mut chat);
    let it = |n: usize| carried(&chat, &index, requests[n].0);
    let (_, whole) = &requests[1];
    // Whoever looks for one of these finds the chain broken.
    let far = "depth NOT BETWEEN 1 AND 256 AND depth < 769 AND depth % 256 <> 0";
    let sql = format!("DELETE FROM links WHERE {far}");
    assert!(index.db.execute(&sql, []).unwrap() > 400);
    let second = it(1);
    assert_eq!(second.groups, counted(whole));
    let page = index.messages(&second, 990, 50).unwrap();
    assert_eq!(page.len(), 10);
    assert_eq!(page[0].message, "m990");
    let page = index.messages(&second, 100, 2).unwrap();
    assert_eq!(names(&page), ["m100", "m101"]);
}

#[test]
fn two_requests_are_compared_without_reading_what_they_share() {
    let mut chat = chat();
    let (index, requests) = long(&mut chat);
    let first = "DELETE FROM links WHERE depth < 512";
    index.db.execute(first, []).unwrap();
    let nothing = Given::default();
    let difference = |before: usize, now: usize| {
        let it = |n: usize| carried(&chat, &index, requests[n].0);
        let (before, now) = (it(before), it(now));
        let difference = index.difference((&before, &nothing), (&now, &nothing));
        difference.unwrap()
    };
    let next = difference(0, 1);
    assert_eq!((next.same, next.gone.len()), (700, 0));
    assert_eq!(next.added, (700..1000).collect::<Vec<u64>>());
    let other = difference(1, 2);
    assert_eq!(other.same, 600);
    assert_eq!(other.gone, (600..1000).collect::<Vec<u64>>());
    assert_eq!(other.added, (600..605).collect::<Vec<u64>>());
    let back = difference(1, 0);
    assert_eq!((back.same, back.added.len()), (700, 0));
    assert_eq!(back.gone, (700..1000).collect::<Vec<u64>>());
    assert_eq!(difference(1, 1).same, 1000);
}

//! What a request can cost at most, and what that means for the limit of a group. `recode` sends a request only when as much
//! is left, so a limit that has no room for one lets nobody begin.

use super::*;
use recode_core::dollars::plain;

/// What is counted beside the request that the chat sent there: what a branch has and the chat did not, a reply as long
/// as it can be, and what a chat grows by.
const MORE: u64 = 4_000;
const REPLY: u64 = 8_192;
const GROWTH: u64 = 60_000;

/// The next request of a branch, when a token costs one micro-dollar and the chat's request can count as 20,000.
const NEXT: u64 = 20_000 + MORE + REPLY;

impl Recorded {
    /// Gives the models on this computer their price, in micro-dollars for a million tokens.
    fn has_local_models(&self, price: Option<u64>) {
        let mut local = json!({ "kind": "openai-chat", "base_url": "http://127.0.0.1:9/v1" });
        if let Some(price) = price {
            local["price"] = json!({ "input": price, "output": price });
        }
        let settings = json!({ "routing": { "connections": { "local": local } } });
        let file = temp_dirs(self.dir.path()).settings_file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, settings.to_string()).unwrap();
    }
}

/// As [`went`], with a model that costs one micro-dollar a token.
pub(super) async fn went_for_money() -> Recorded {
    let mut chat = Recorded::new().await;
    chat.has_local_models(Some(1_000_000));
    (chat.model, chat.most) = ("local/m", Some(20_000));
    goes(chat)
}

#[tokio::test]
async fn a_fork_is_told_what_a_request_can_cost() {
    let mut chat = went_for_money().await;
    let event = chat.event_of("c3").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    let costs = |told: &Value| {
        [
            told["has_price"].clone(),
            told["least_micro_usd"].clone(),
            told["room_micro_usd"].clone(),
        ]
    };
    let known = [json!(true), json!(NEXT), json!(NEXT + GROWTH)];
    assert_eq!(costs(&told), known, "{told}");

    // Another model is asked for by its name.
    let price = async |model: &str| {
        let said = chat
            .get(&format!("/fork/{event}/price?model={model}"))
            .await;
        costs(&said)
    };
    assert_eq!(price("local/other").await, known);
    // Nobody can say what a connection costs that is not there.
    let unknown = [Value::Null, Value::Null, Value::Null];
    assert_eq!(price("nowhere/model").await, unknown);
    chat.has_local_models(None);
    let none = [json!(false), Value::Null, Value::Null];
    assert_eq!(price("local/other").await, none);
    chat.has_local_models(Some(2_000_000));
    let twice = [json!(true), json!(2 * NEXT), json!(2 * (NEXT + GROWTH))];
    assert_eq!(price("local/other").await, twice);

    // Of a chat that nobody recorded only the provider's count is known. A token is seldom longer than four letters.
    chat.has_local_models(Some(1_000_000));
    (chat.most, chat.usage) = (None, usage(5_000, 20));
    let event = chat.works("c4", "printf 'more\\n' >> a.txt").await;
    let told = chat.get(&format!("/fork/{event}")).await;
    assert_eq!(costs(&told), known, "{told}");
}

#[tokio::test]
async fn a_limit_below_what_one_request_can_cost_is_refused() {
    let chat = went_for_money().await;
    chat.agent("says 'done' 5");
    let event = chat.event_of("c3").await;
    // Its instruction is a part of it.
    let least = NEXT + "try it".len() as u64;
    let low = json!({ "ceiling_micro_usd": least - 1 });
    let (status, said) = chat.branches(event, low).await;
    assert_eq!(
        (status, &said["error"], &said["least_micro_usd"]),
        (StatusCode::CONFLICT, &json!("limit_too_low"), &json!(least)),
        "{said}"
    );
    let message = said["message"].as_str().unwrap();
    assert!(message.contains("$0.04"), "rounded up: {message}");
    assert_eq!(chat.groups().await, [] as [Value; 0]);
    let id = chat
        .begins(event, json!({ "ceiling_micro_usd": least }))
        .await;
    let group = chat.ended(&id).await;
    assert_eq!(group["state"], "done", "{group}");
    assert_eq!(group["branches"][0]["limit_micro_usd"], least);
}

#[tokio::test]
async fn a_chosen_model_without_a_price_is_refused_before_anything_is_made() {
    let chat = went().await;
    chat.has_local_models(None);
    chat.agent("says 'done' 5");
    let event = chat.event_of("c3").await;
    let branches = json!([{ "instruction": "one" }, { "instruction": "two", "model": "local/m" }]);
    let (status, said) = chat.branches(event, json!({ "branches": branches })).await;
    assert_eq!(
        (status, &said["error"]),
        (StatusCode::CONFLICT, &json!("no_price")),
        "{said}"
    );
    let message = said["message"].as_str().unwrap();
    assert!(message.contains("local/m"), "{message}");
    assert_eq!(chat.groups().await, [] as [Value; 0]);
}

#[tokio::test]
async fn a_branch_waits_for_what_another_one_does_not_need() {
    let chat = went_for_money().await;
    chat.agent("[ $n = 1 ] && waits_for go; says 'done' 500");
    let event = chat.event_of("c3").await;
    let room = NEXT + GROWTH + "try 1".len() as u64;
    let ceiling = room + 2_000;
    let more = json!({ "branches": many(2), "at_once": 2, "ceiling_micro_usd": ceiling });
    let id = chat.begins(event, more).await;
    let waits =
        |group: &Value| group["waits"] == "limit" && states(group) == ["working", "waiting"];
    let group = chat.until(&id, "the second waits", waits).await;
    let limit = |group: &Value, n: usize| group["branches"][n]["limit_micro_usd"].as_u64();
    assert_eq!(limit(&group, 0), Some(1_000 + room));
    chat.mark("go");
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done"; 2], "{group}");
    assert_eq!(limit(&group, 1), Some(1_500 + room));
    for (n, share) in [(1, 1_000), (2, 1_500)] {
        let told = chat.marked(&format!("arguments of {n}"));
        let held_to = format!("--max-cost\n{}\n", plain(share + room));
        assert!(told.contains(&held_to), "{told}");
    }
    assert_eq!(group["waits"], Value::Null);
}

#[tokio::test]
async fn one_that_reaches_its_limit_is_stopped_and_what_it_made_is_checked() {
    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine && caps.net_deny) {
        eprintln!("skipped: this host cannot confine commands");
        return;
    }
    let chat = went_for_money().await;
    chat.agent("[ $n = 1 ] && printf 'x\\n' > made; is_held_back");
    let event = chat.event_of("c3").await;
    let more = json!({ "branches": many(2), "check": "test -e made" });
    let id = chat.begins(event, more).await;
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["stopped"; 2], "{group}");
    let verdict = |n: usize| group["branches"][n]["verdict"]["state"].clone();
    // The other one changed nothing, so there is nothing to check.
    assert_eq!((verdict(0), verdict(1)), (json!("passed"), Value::Null));
    for branch in group["branches"].as_array().unwrap() {
        let why = branch["error"].as_str().unwrap();
        assert!(why.starts_with("It reached its limit"), "{why}");
    }
    // No request was sent, so it cost nothing, and that is known.
    assert_eq!(group["spent_micro_usd"], 0);
    assert_eq!(group["has_unknown_cost"], false);
}

#[tokio::test]
async fn going_on_needs_room_for_the_longer_chat() {
    let mut chat = went_for_money().await;
    chat.agent("[ -e \"$marks/go\" ] || waits_for never; says 'done' 5");
    let event = chat.event_of("c3").await;
    let id = chat.begins(event, json!({})).await;
    let works = |group: &Value| states(group) == ["working"];
    let group = chat.until(&id, "it works", works).await;
    // Its last request can count as 50,000, and something was said since.
    chat.most = Some(50_000);
    is_busy(&mut chat, &group["branches"][0]).await;
    let (_, group) = chat.asks_of(&id, "stop", json!({ "branch": 1 })).await;
    let least = group["branches"][0]["least_micro_usd"].as_u64().unwrap();
    let since = least - (50_000 + MORE + REPLY);
    assert!((100..2_000).contains(&since), "{since}");

    let spent = group["spent_micro_usd"].as_u64().unwrap();
    let again = |ceiling: u64| json!({ "branch": 1, "how": "go_on", "is_agreed": true, "ceiling_micro_usd": ceiling });
    let (status, said) = chat.asks_of(&id, "again", again(spent + least - 1)).await;
    assert_eq!(
        (status, &said["error"], &said["least_micro_usd"]),
        (
            StatusCode::CONFLICT,
            &json!("limit_too_low"),
            &json!(spent + least)
        ),
        "{said}"
    );
    assert_eq!(states(&chat.group(&id).await), ["stopped"]);
    chat.mark("go");
    let (status, said) = chat.asks_of(&id, "again", again(spent + least)).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let group = chat.ended(&id).await;
    assert_eq!(states(&group), ["done"], "{group}");
}

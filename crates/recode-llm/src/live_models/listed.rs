//! What a provider's answer says about each model, read field by field: anything missing or odd is
//! unknown, and a model whose id cannot be sent is left out.

use super::price::openrouter_price;
use recode_core::model::Price;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most models kept from one provider. OpenRouter, the longest list, had 491 on 2026-12-30.
pub(super) const MAX_MODELS: usize = 2_000;
const MAX_ID: usize = 200;
const MAX_NAME: usize = 80;
/// A window or an answer of more tokens than this is a mistake in the list.
const MAX_TOKENS: u64 = 1_000_000_000;

/// One model as its provider lists it. `None` is what the provider did not say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedModel {
    /// The id that requests name.
    pub id: String,
    /// Its name for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// When it came out, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    /// Only from OpenRouter, whose list names prices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Price>,
}

/// Whose list it is. They all answer JSON, each with names of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Anthropic,
    Openai,
    Gemini,
    Openrouter,
    /// DeepSeek and a local server: ids, and little else.
    Plain,
}

/// One page of an answer.
#[derive(Debug, Default)]
pub(super) struct Page {
    pub(super) models: Vec<ListedModel>,
    /// The ids the provider says it has shut down.
    pub(super) retired: Vec<String>,
    /// What the next page is asked with.
    pub(super) next: Option<String>,
}

/// Reads one page. `None` when it is not a list of models at all.
pub(super) fn page(shape: Shape, answer: &Value) -> Option<Page> {
    let field = if shape == Shape::Gemini {
        "models"
    } else {
        "data"
    };
    let mut page = Page::default();
    for item in answer.get(field)?.as_array()?.iter().take(MAX_MODELS) {
        let Some(id) = id_of(shape, item) else {
            continue;
        };
        if shape == Shape::Anthropic && text(item, "lifecycle") == Some("retired") {
            page.retired.push(id);
        } else if answers_chat(shape, &id, item) {
            page.models.push(model(shape, id, item));
        }
    }
    let next = match shape {
        Shape::Anthropic if answer.get("has_more").and_then(Value::as_bool) == Some(true) => {
            text(answer, "last_id")
        }
        Shape::Gemini => text(answer, "nextPageToken"),
        _ => None,
    };
    page.next = next.filter(|token| !token.is_empty()).map(str::to_owned);
    Some(page)
}

fn model(shape: Shape, id: String, item: &Value) -> ListedModel {
    let name = |field| text(item, field).and_then(clean_name);
    let created = item.get("created").and_then(Value::as_i64);
    match shape {
        Shape::Anthropic => ListedModel {
            name: name("display_name"),
            created: text(item, "created_at").and_then(seconds_of),
            context_window: tokens(item, "/max_input_tokens"),
            max_output_tokens: answer_tokens(item, "/max_tokens"),
            vision: item
                .pointer("/capabilities/image_input/supported")
                .and_then(Value::as_bool),
            id,
            ..ListedModel::default()
        },
        Shape::Gemini => ListedModel {
            name: name("displayName"),
            context_window: tokens(item, "/inputTokenLimit"),
            max_output_tokens: answer_tokens(item, "/outputTokenLimit"),
            id,
            ..ListedModel::default()
        },
        Shape::Openrouter => ListedModel {
            name: name("name"),
            created,
            context_window: tokens(item, "/context_length"),
            max_output_tokens: answer_tokens(item, "/top_provider/max_completion_tokens"),
            vision: item
                .pointer("/architecture/input_modalities")
                .and_then(Value::as_array)
                .map(|kinds| kinds.iter().any(|kind| kind == "image")),
            tools: Some(true),
            price: item.get("pricing").and_then(openrouter_price),
            id,
        },
        Shape::Openai | Shape::Plain => ListedModel {
            created,
            id,
            ..ListedModel::default()
        },
    }
}

/// Whether the model can hold a conversation with tools, as far as the list says.
fn answers_chat(shape: Shape, id: &str, item: &Value) -> bool {
    let has = |field: &str, wanted: &str| {
        let list = item.get(field).and_then(Value::as_array);
        list.map(|list| list.iter().any(|entry| entry == wanted))
    };
    match shape {
        Shape::Anthropic => true,
        Shape::Openai => !is_of_another_kind(id) && !completes_text_only(id),
        Shape::Gemini => {
            has("supportedGenerationMethods", "generateContent") != Some(false)
                && !is_of_another_kind(id)
        }
        // A name that moves (`~openai/gpt-astra-latest`) is a second row for the model behind it, and
        // a `:batch` one answers hours later, on an address of its own.
        Shape::Openrouter => {
            has("supported_parameters", "tools") == Some(true)
                && has("endpoints", "/api/v1/chat/completions") != Some(false)
                && item.get("alias_target").is_none_or(Value::is_null)
        }
        Shape::Plain => !words(id).any(|word| matches!(word, "embed" | "embedding")),
    }
}

/// OpenAI and Google list what makes pictures, sound or numbers beside the models that answer. A
/// whole word of the id says so.
fn is_of_another_kind(id: &str) -> bool {
    const OTHER_KINDS: [&str; 15] = [
        "embedding",
        "tts",
        "whisper",
        "transcribe",
        "image",
        "audio",
        "realtime",
        "moderation",
        "search",
        "dall",
        "sora",
        "babbage",
        "davinci",
        "live",
        "veo",
    ];
    words(id).any(|word| OTHER_KINDS.contains(&word))
}

/// OpenAI's `instruct` models continue a text and take no conversation. A gateway's own models may
/// have the word in their names and do.
fn completes_text_only(id: &str) -> bool {
    id.starts_with("gpt-") && words(id).any(|word| word == "instruct")
}

fn words(id: &str) -> impl Iterator<Item = &str> {
    id.split(['-', '_', '.', ':', '/'])
}

/// `id` without the day it was made: `name` for `name-2024-08-06` and for `name-20251001`. `None` when
/// it names no day.
pub(super) fn without_day(id: &str) -> Option<&str> {
    let digits = |text: &str, count: usize| {
        text.len() == count && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let (rest, last) = id.rsplit_once('-')?;
    if digits(last, 8) && (last.starts_with("20")) {
        return Some(rest);
    }
    let (rest, month) = rest.rsplit_once('-')?;
    let (rest, year) = rest.rsplit_once('-')?;
    (digits(last, 2) && digits(month, 2) && digits(year, 4) && year.starts_with("20"))
        .then_some(rest)
}

/// Leaves out a dated name whose undated one is listed as well, and a second row for the same id.
pub(super) fn without_doubles(models: Vec<ListedModel>) -> Vec<ListedModel> {
    let ids: std::collections::HashSet<String> = models.iter().map(|m| m.id.clone()).collect();
    let mut kept = std::collections::HashSet::new();
    models
        .into_iter()
        .filter(|model| without_day(&model.id).is_none_or(|undated| !ids.contains(undated)))
        .filter(|model| kept.insert(model.id.clone()))
        .take(MAX_MODELS)
        .collect()
}

/// A saved model as it may be used: the file is read with the same care as an answer.
pub(super) fn checked(model: ListedModel) -> Option<ListedModel> {
    let id = clean_id(&model.id)?;
    let name = model.name.as_deref().and_then(clean_name);
    let tokens = |count: &u64| (1..=MAX_TOKENS).contains(count);
    Some(ListedModel {
        id,
        name,
        context_window: model.context_window.filter(tokens),
        max_output_tokens: model.max_output_tokens.filter(|count| *count > 0),
        ..model
    })
}

fn id_of(shape: Shape, item: &Value) -> Option<String> {
    match shape {
        Shape::Gemini => clean_id(text(item, "name")?.strip_prefix("models/")?),
        _ => clean_id(text(item, "id")?),
    }
}

/// An id that can be sent, passed to another program and shown as it is. Not one that starts with
/// `-`, which a command line would read as a flag.
pub(super) fn clean_id(raw: &str) -> Option<String> {
    let fits = !raw.is_empty() && raw.len() <= MAX_ID && !raw.starts_with('-');
    let plain = |byte: u8| byte.is_ascii_graphic() && !br#"<>"'`\"#.contains(&byte);
    (fits && raw.bytes().all(plain)).then(|| raw.to_owned())
}

/// A name in one line, without control characters and the invisible ones that reorder or hide text.
fn clean_name(raw: &str) -> Option<String> {
    let visible = raw.chars().map(|c| if c.is_whitespace() { ' ' } else { c });
    let visible: String = visible
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .collect();
    let words: Vec<&str> = visible.split(' ').filter(|word| !word.is_empty()).collect();
    let name: String = words.join(" ").chars().take(MAX_NAME).collect();
    let name = name.trim_end().to_owned();
    (!name.is_empty()).then_some(name)
}

fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}'
    )
}

fn text<'a>(item: &'a Value, field: &str) -> Option<&'a str> {
    item.get(field).and_then(Value::as_str)
}

fn tokens(item: &Value, pointer: &str) -> Option<u64> {
    let count = item.pointer(pointer).and_then(Value::as_u64)?;
    (1..=MAX_TOKENS).contains(&count).then_some(count)
}

fn answer_tokens(item: &Value, pointer: &str) -> Option<u32> {
    tokens(item, pointer).and_then(|count| u32::try_from(count).ok())
}

/// The seconds since 1970 at the start of the day in `2026-12-21T00:00:00Z`: enough to put the
/// newest first.
pub(crate) fn seconds_of(date: &str) -> Option<i64> {
    let mut parts = date.get(..10)?.split('-');
    let mut number = || parts.next()?.parse::<i64>().ok();
    let (year, month, day) = (number()?, number()?, number()?);
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since 1970-01-01 in the Gregorian calendar, with years that start in March.
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    Some((days - 719_468) * 86_400)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids(shape: Shape, answer: &Value) -> Vec<String> {
        let page = page(shape, answer).unwrap();
        let models = without_doubles(page.models);
        models.into_iter().map(|model| model.id).collect()
    }

    fn openai(listed: &[&str]) -> Vec<String> {
        let data: Vec<Value> = listed.iter().map(|id| json!({ "id": id })).collect();
        ids(Shape::Openai, &json!({ "data": data }))
    }

    #[test]
    fn openai_models_that_answer_stay() {
        let answering = [
            "gpt-6.3-astra",
            "gpt-5.5-pro",
            "o3",
            "codex-mini-latest",
            "ft:gpt-6-sol:my-team::abc123",
            "meta/llama-4-70b-instruct",
        ];
        assert_eq!(openai(&answering), answering);
    }

    /// Each word on its own, so that a rule that is lost is seen.
    #[test]
    fn openai_models_of_another_kind_go() {
        for id in [
            "text-embedding-3-large",
            "gpt-4o-mini-tts",
            "tts-1-hd",
            "whisper-1",
            "gpt-4o-transcribe",
            "gpt-image-2.6-sunburst",
            "gpt-audio-2",
            "gpt-realtime-2",
            "omni-moderation-latest",
            "gpt-5-search-api",
            "gpt-3.5-turbo-instruct",
            "dall-e-3",
            "sora-2",
            "babbage-002",
            "davinci-002",
        ] {
            assert!(openai(&[id]).is_empty(), "{id} is offered");
        }
        // Only a whole word counts.
        assert_eq!(openai(&["gpt-7-imagery"]), ["gpt-7-imagery"]);
    }

    #[test]
    fn a_dated_name_goes_when_the_undated_one_is_listed() {
        let dated = "gpt-4o-2024-08-06";
        assert_eq!(openai(&["gpt-4o", dated]), ["gpt-4o"]);
        assert_eq!(openai(&[dated]), [dated], "it is the only name");
        assert_eq!(
            without_day("claude-haiku-4-5-20251001"),
            Some("claude-haiku-4-5")
        );
        // These four digits are a version and not a day.
        assert_eq!(without_day("deepseek-v4.1-flash-1214"), None);
        assert_eq!(without_day("gpt-6-sol"), None);
    }

    #[test]
    fn anthropic_says_what_a_model_can_and_which_are_gone() {
        let answer = json!({ "data": [
            { "id": "claude-opus-5-6", "display_name": "Claude Opus 5.6", "type": "model",
              "created_at": "2026-12-21T00:00:00Z", "max_input_tokens": 1_000_000,
              "max_tokens": 128_000, "lifecycle": "active",
              "capabilities": { "image_input": { "supported": true } } },
            { "id": "claude-opus-4-8", "lifecycle": "deprecated" },
            { "id": "claude-opus-4-1", "lifecycle": "retired" },
        ], "has_more": true, "last_id": "claude-opus-4-1" });
        let page = page(Shape::Anthropic, &answer).unwrap();
        assert_eq!(
            page.models[0],
            ListedModel {
                id: "claude-opus-5-6".into(),
                name: Some("Claude Opus 5.6".into()),
                created: Some(1_797_811_200),
                context_window: Some(1_000_000),
                max_output_tokens: Some(128_000),
                vision: Some(true),
                tools: None,
                price: None,
            }
        );
        assert_eq!(
            page.models[1],
            ListedModel {
                id: "claude-opus-4-8".into(),
                ..ListedModel::default()
            }
        );
        assert_eq!(page.retired, ["claude-opus-4-1"]);
        assert_eq!(page.next.as_deref(), Some("claude-opus-4-1"));
    }

    #[test]
    fn gemini_names_lose_their_folder_and_only_those_that_generate_stay() {
        let answer = json!({ "models": [
            { "name": "models/gemini-4-neon", "displayName": "Gemini 4 Neon",
              "inputTokenLimit": 1_048_576, "outputTokenLimit": 65_536,
              "supportedGenerationMethods": ["generateContent", "countTokens"] },
            { "name": "models/gemini-embedding-2", "supportedGenerationMethods": ["embedContent"] },
            { "name": "models/aqa", "supportedGenerationMethods": ["generateAnswer"] },
            { "name": "models/gemini-3-flash-preview-tts",
              "supportedGenerationMethods": ["generateContent"] },
            { "name": "no-folder", "supportedGenerationMethods": ["generateContent"] },
        ], "nextPageToken": "more" });
        assert_eq!(ids(Shape::Gemini, &answer), ["gemini-4-neon"]);
        let page = page(Shape::Gemini, &answer).unwrap();
        assert_eq!(page.models[0].context_window, Some(1_048_576));
        assert_eq!(page.next.as_deref(), Some("more"));
    }

    #[test]
    fn openrouter_models_need_tools_and_a_conversation() {
        let chat = json!(["/api/v1/chat/completions"]);
        let answer = json!({ "data": [
            { "id": "a/with-tools", "name": "A", "created": 5, "context_length": 1000,
              "architecture": { "input_modalities": ["text", "image"] },
              "top_provider": { "max_completion_tokens": 100 },
              "supported_parameters": ["tools"], "endpoints": chat },
            { "id": "a/no-tools", "supported_parameters": ["stop"], "endpoints": chat },
            { "id": "a/says-nothing" },
            { "id": "a/with-tools:batch", "supported_parameters": ["tools"],
              "endpoints": ["/api/v1/batches"] },
            { "id": "~a/latest", "supported_parameters": ["tools"], "endpoints": chat,
              "alias_target": { "slug": "a/with-tools" } },
            { "id": "a/free:free", "supported_parameters": ["tools"], "alias_target": null },
        ] });
        assert_eq!(
            ids(Shape::Openrouter, &answer),
            ["a/with-tools", "a/free:free"]
        );
        let first = &page(Shape::Openrouter, &answer).unwrap().models[0];
        assert_eq!((first.vision, first.tools), (Some(true), Some(true)));
        assert_eq!(
            (first.context_window, first.max_output_tokens),
            (Some(1000), Some(100))
        );
        assert_eq!(first.price, None);
    }

    #[test]
    fn hostile_names_are_cleaned_or_left_out() {
        for id in [
            "--mock=x",
            "a b",
            "a\nb",
            "a\u{202e}b",
            "",
            "<b>",
            "a\"b",
            &"x".repeat(201),
        ] {
            assert_eq!(clean_id(id), None, "{id:?}");
        }
        assert_eq!(
            clean_id("hf.co/me/Qwen3:Q4_K_M").unwrap(),
            "hf.co/me/Qwen3:Q4_K_M"
        );
        let name = "  Best\u{1b}[31m\u{202e} model\n\tever\u{200b} ";
        assert_eq!(clean_name(name).unwrap(), "Best[31m model ever");
        assert_eq!(clean_name(&"n".repeat(500)).unwrap().len(), MAX_NAME);
        assert_eq!(clean_name("\u{200b}\n"), None);
    }

    #[test]
    fn odd_fields_are_unknown_and_not_zero() {
        let answer = json!({ "data": [
            { "id": "m", "display_name": 7, "created_at": "soon", "max_input_tokens": -4,
              "max_tokens": 0, "capabilities": "all", "lifecycle": null },
            { "id": 12 }, "m2", null,
        ] });
        let page = page(Shape::Anthropic, &answer).unwrap();
        assert_eq!(
            page.models,
            [ListedModel {
                id: "m".into(),
                ..ListedModel::default()
            }]
        );
        assert!(super::page(Shape::Anthropic, &json!({ "error": "no" })).is_none());
        assert!(super::page(Shape::Openai, &json!([])).is_none());
    }

    #[test]
    fn a_day_is_counted_from_1970() {
        assert_eq!(seconds_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds_of("2000-03-01"), Some(951_868_800));
        for odd in ["", "2026", "2026-13-01", "yesterday!", "2026-12-é1"] {
            assert_eq!(seconds_of(odd), None, "{odd}");
        }
    }
}

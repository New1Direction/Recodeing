//! Scroll scenes: what is refused, and what the page always contains.

use recode_studio::scene::{SceneSpec, render};
use serde_json::{Value, json};

fn story() -> Value {
    json!({"title": "Kestrel", "description": "A field recorder.", "look": {"ground": "#101418", "ink": "#f4f6f8", "accent": "#ffb000"},
        "scenes": [
            {"id": "intro", "heading": "Hear the whole valley", "layers": [{"src": "a.png", "alt": "The recorder", "depth": "middle"}], "actions": [{"label": "Buy", "href": "#price"}]},
            {"id": "price", "heading": "$240", "length": 1.0, "layers": [{"src": "a.png", "alt": "", "depth": "back"}]}],
        "sections": [{"id": "specs", "heading": "Specifications", "body": "One.\n\nTwo."}]})
}

fn draw(value: Value) -> Result<recode_studio::scene::ScenePage, String> {
    let spec: SceneSpec = serde_json::from_value(value).map_err(|error| error.to_string())?;
    render(&spec).map_err(|error| error.to_string())
}

#[test]
fn the_page_is_one_file_that_names_its_images_and_stops() {
    let page = draw(story()).unwrap();
    assert_eq!(page.images, ["a.png"]);
    assert_eq!(page.stops, [0.3, 0.8]);
    assert_eq!(page.html, draw(story()).unwrap().html);
    for part in [
        "<h1>Hear",
        "<h2 class=\"brief\">$240",
        "prefers-reduced-motion",
        "Skip the story",
        "alt=\"The recorder\"",
        "<p>Two.</p>",
        "<section class=\"plain\" id=\"specs\">",
    ] {
        assert!(page.html.contains(part), "{part}");
    }
    assert!(!page.html.contains("http://") && !page.html.contains("https://"));
}

#[test]
fn unsafe_or_unreadable_scenes_are_refused_with_the_reason() {
    let refuse = |change: &dyn Fn(&mut Value), needle: &str| {
        let mut value = story();
        change(&mut value);
        let error = draw(value).unwrap_err();
        assert!(error.contains(needle), "{error}");
    };
    refuse(
        &|v| v["scenes"][0]["layers"][0]["src"] = json!("https://cdn.example/a.png"),
        "relative image path",
    );
    refuse(
        &|v| v["scenes"][0]["actions"][0]["href"] = json!("javascript:alert(1)"),
        "not a link",
    );
    refuse(
        &|v| v["scenes"][0]["actions"][0]["href"] = json!("#nowhere"),
        "leads nowhere",
    );
    refuse(&|v| v["scenes"][1]["id"] = json!("intro"), "own `id`");
    refuse(&|v| v["sections"][0]["id"] = json!("intro"), "own `id`");
    refuse(&|v| v["sections"][0]["id"] = json!("a b\">"), "own `id`");
    refuse(&|v| v["scenes"][1]["ink"] = json!("#222222"), "contrast");
    refuse(
        &|v| v["look"]["body_font"] = json!("x;}body{display:none"),
        "font names",
    );
    refuse(&|v| v["look"]["accent"] = json!("red;}"), "not a colour");
    refuse(
        &|v| v["scenes"][0]["layers"][0]["from"] = json!({"scale": 40}),
        "out of range",
    );
    refuse(
        &|v| v["scenes"][0]["body"] = json!("x".repeat(500)),
        "too much text",
    );
    refuse(
        &|v| v["scenes"].as_array_mut().unwrap().truncate(1),
        "make a story",
    );
    refuse(&|v| v["scenes"][0]["parallax"] = json!(1), "unknown field");
    for src in [
        "https://fonts.example/a.woff2",
        "a.woff2\");}</style><script>.woff2",
        "a.svg",
    ] {
        refuse(
            &|v| v["look"]["fonts"] = json!([{"name": "Own", "src": src}]),
            "not a font file",
        );
    }
    refuse(
        &|v| v["look"]["fonts"] = json!([{"name": "x\";}", "src": "a.woff2"}]),
        "plain font name",
    );
    let six = json!({"value": "1", "label": "l"});
    refuse(
        &|v| v["scenes"][0]["facts"] = json!([six, six, six, six, six]),
        "4 facts",
    );
}

#[test]
fn a_story_can_bring_its_font_and_end_in_its_last_scene() {
    let mut value = story();
    value["look"]["fonts"] = json!([{"name": "Archivo", "src": "fonts/archivo.woff2"}]);
    value["look"]["display_font"] = json!("Archivo, sans-serif");
    value["sections"] = json!([]);
    let page = draw(value.clone()).unwrap();
    assert_eq!(page.images, ["a.png", "fonts/archivo.woff2"]);
    assert!(
        page.html
            .contains("@font-face{font-family:\"Archivo\";src:url(\"fonts/archivo.woff2\");")
    );
    assert!(
        page.warnings
            .iter()
            .any(|text| text.contains("look something up"))
    );
    let fact = json!({"value": "240 g", "label": "weight"});
    value["scenes"][1]["facts"] = json!([fact, fact, fact, fact, fact, fact]);
    value["scenes"][1]["actions"] = json!([{"label": "Buy", "href": "#intro"}]);
    let page = draw(value.clone()).unwrap();
    assert!(
        !page
            .warnings
            .iter()
            .any(|text| text.contains("look something up"))
    );

    // A short name or figure is set like a poster, a sentence is not.
    value["scenes"][0]["heading"] = json!("Kestrel One");
    assert!(
        draw(value.clone())
            .unwrap()
            .html
            .contains("<h1 class=\"brief\">Kestrel One")
    );
    value["scenes"][0]["heading"] = json!("Hear the valley");
    assert!(draw(value).unwrap().html.contains("<h1>Hear the valley"));
}

#[test]
fn the_world_stays_behind_the_scenes_and_a_new_place_wipes_in() {
    let mut value = story();
    value["bar"] = json!({"name": "Kestrel", "action": {"label": "Buy", "href": "#price"}});
    value["world"] = json!([
        {"src": "hill.svg", "alt": "A hill", "depth": "back", "poses": [{"x": 0}, {"x": -8}]},
        {"src": "night.svg", "poses": [{"opacity": 0}, {"opacity": 1}, {"opacity": 0}]}]);
    let apart = json!({"id": "studio", "heading": "In the studio", "world": false,
        "layers": [{"src": "b.png", "alt": "A desk"}]});
    value["scenes"].as_array_mut().unwrap().push(apart);
    let page = draw(value.clone()).unwrap();
    assert_eq!(page.images, ["hill.svg", "night.svg", "a.png", "b.png"]);
    for part in [
        // Two poses are the ends of one journey; one pose for each scene is its own place there.
        "data-poses=\"0 0 1 0 1|-4 0 1 0 1|-8 0 1 0 1\"",
        "data-poses=\"0 0 1 0 0|0 0 1 0 1|0 0 1 0 0\"",
        "class=\"scene left clear\" id=\"price\"",
        "class=\"scene left wipe\" id=\"studio\"",
        "<header class=\"bar\"><a class=\"name\" href=\"#intro\">Kestrel</a>",
    ] {
        assert!(page.html.contains(part), "{part}\n{}", page.html);
    }
    // Without scripts each scene of the world has its pictures, and the hidden one is left out.
    assert_eq!(page.html.matches("class=\"still ").count(), 3);
    assert_eq!(page.html.matches("alt=\"A hill\"").count(), 2);

    value["world"][1]["poses"] = json!([{}, {}, {}, {}]);
    assert!(
        draw(value.clone())
            .unwrap_err()
            .contains("4 poses for 3 scenes")
    );
    value["world"][1]["poses"] = json!([{"scale": 9}]);
    assert!(draw(value.clone()).unwrap_err().contains("out of range"));
    value["world"][1] = json!({"src": "../../etc/x:y"});
    assert!(
        draw(value.clone())
            .unwrap_err()
            .contains("relative image path")
    );
    value["world"] = json!([]);
    value["bar"]["action"]["href"] = json!("#nowhere");
    assert!(draw(value).unwrap_err().contains("leads nowhere"));
}

#[test]
fn text_cannot_break_out_of_the_page() {
    let mut value = story();
    value["scenes"][0]["heading"] = json!("<script>alert(1)</script>");
    value["scenes"][0]["layers"][0]["alt"] = json!("\" onerror=\"alert(1)");
    let html = draw(value).unwrap().html;
    assert_eq!(html.matches("<script>").count(), 1);
    assert!(!html.contains("\" onerror=\""));
}

//! Diagrams from specs: nothing overlaps, mistakes are named, and drawing is repeatable.

use recode_studio::diagram::{Diagram, DiagramSpec, render};
use serde_json::{Value, json};

fn draw(value: Value) -> Result<Diagram, String> {
    let spec: DiagramSpec = serde_json::from_value(value).map_err(|error| error.to_string())?;
    render(&spec).map_err(|error| error.to_string())
}

fn chain(count: usize, direction: &str) -> Value {
    let nodes: Vec<Value> = (0..count)
        .map(|n| json!({"id": format!("n{n}"), "label": format!("Component number {n}"), "detail": "a module"}))
        .collect();
    let edges: Vec<Value> = (1..count)
        .map(|n| json!({"from": format!("n{}", n - 1), "to": format!("n{n}"), "label": "sends work"}))
        .collect();
    json!({"title": "A chain", "direction": direction, "nodes": nodes, "edges": edges})
}

#[test]
fn a_drawing_too_wide_to_read_says_so_and_turning_it_helps() {
    let wide = draw(chain(9, "right")).unwrap();
    assert!(wide.width > 1400.0);
    assert!(
        wide.warnings.iter().any(|w| w.contains("`direction` down")),
        "{:?}",
        wide.warnings
    );
    let tall = draw(chain(9, "down")).unwrap();
    assert!(
        tall.width < 1000.0 && tall.warnings.is_empty(),
        "{:?}",
        tall.warnings
    );
    assert_eq!(tall.svg, draw(chain(9, "down")).unwrap().svg);
}

#[test]
fn every_box_is_drawn_and_text_cannot_become_markup() {
    let mut spec = chain(3, "right");
    spec["nodes"][1]["label"] = json!("<script>alert(1)</script>");
    spec["title"] = json!("Work & \"queues\"");
    let made = draw(spec).unwrap();
    assert!(!made.svg.contains("<script>"));
    assert!(made.svg.contains("&lt;script&gt;") && made.svg.contains("Work &amp;"));
    assert!(made.svg.contains("Component number 0") && made.svg.contains("Component number 2"));
}

#[test]
fn mistakes_are_refused_by_name() {
    let refuse = |change: &dyn Fn(&mut Value), needle: &str| {
        let mut spec = chain(3, "right");
        change(&mut spec);
        let error = draw(spec).unwrap_err();
        assert!(error.contains(needle), "{error}");
    };
    refuse(&|v| v["edges"][0]["to"] = json!("ghost"), "ghost");
    refuse(&|v| v["nodes"][1]["id"] = json!("n0"), "n0");
    refuse(&|v| v["nodes"][1]["colour"] = json!("red"), "colour");
    refuse(&|v| v["nodes"] = json!([]), "");
}

#[test]
fn messages_over_time_keep_their_order() {
    let mut spec = chain(3, "right");
    spec["kind"] = json!("sequence");
    spec["edges"][0]["label"] = json!("first");
    spec["edges"][1]["label"] = json!("second");
    let made = draw(spec).unwrap();
    assert!(made.svg.find(">first<").unwrap() < made.svg.find(">second<").unwrap());
}

#[test]
fn a_key_names_the_kinds_in_use_and_steps_number_the_links() {
    let one = draw(json!({"title": "t", "nodes": [{"id": "a", "label": "Worker"}, {"id": "b", "label": "Mailer"}],
        "edges": [{"from": "a", "to": "b", "label": "go"}]}))
    .unwrap();
    assert!(!one.svg.contains(">Process<"), "one kind needs no key");
    let spec = json!({"title": "t",
        "nodes": [{"id": "a", "label": "Worker"}, {"id": "q", "label": "jobs", "shape": "queue"}, {"id": "s", "label": "rows", "shape": "store"}],
        "edges": [{"from": "a", "to": "q", "label": "id", "step": 1, "style": "dashed"}, {"from": "a", "to": "s", "step": 2}],
        "legend": {"process": "Our code", "dashed": "Later"}});
    let svg = draw(spec.clone()).unwrap().svg;
    for text in [
        "1. id",
        "2.",
        "Our code",
        "Queue or topic",
        "Data store",
        "Later",
    ] {
        assert!(svg.contains(&format!(">{text}</text>")), "{text}: {svg}");
    }
    let mut wrong = spec;
    wrong["legend"] = json!({"arrows": "x"});
    assert!(draw(wrong).unwrap_err().contains("arrows"));
}

#[test]
fn messages_are_numbered_and_a_band_marks_those_that_belong_together() {
    let spec = json!({"kind": "sequence", "title": "t", "groups": [{"id": "g", "label": "Between servers"}],
        "nodes": [{"id": "a", "label": "Shop"}, {"id": "b", "label": "Bank"}],
        "edges": [{"from": "a", "to": "a", "label": "check"}, {"from": "a", "to": "b", "label": "pay", "group": "g"},
                  {"from": "b", "to": "a", "label": "paid", "style": "dashed", "group": "g"}]});
    let svg = draw(spec.clone()).unwrap().svg;
    for text in [
        "1. check",
        "2. pay",
        "3. paid",
        "Between servers",
        "Request",
        "Response",
    ] {
        assert!(svg.contains(&format!(">{text}</text>")), "{text}: {svg}");
    }
    // Labels with numbers of their own keep them.
    let mut own = spec.clone();
    own["edges"][0]["label"] = json!("1) check");
    assert!(draw(own).unwrap().svg.contains(">pay</text>"));
    let mut apart = spec.clone();
    apart["edges"][0]["group"] = json!("g");
    apart["edges"][1]["group"] = json!("");
    assert!(draw(apart).unwrap_err().contains("follow each other"));
    let mut party = spec;
    party["nodes"][0]["group"] = json!("g");
    assert!(draw(party).unwrap_err().contains("not parties"));
}

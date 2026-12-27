//! The descriptions the model gets are part of the interface: their examples must work and they
//! must stay short.

use super::*;
use recode_core::paths::Dirs;
use recode_ext::riff_book::{PartName, Reach, RiffBook};
use recode_studio::{chart::ChartSpec, diagram::DiagramSpec, scene::SceneSpec, trial::Plan};

fn example(name: &str) -> Value {
    let doc = find(name).unwrap().doc;
    let (_, rest) = doc.split_once("```json\n").unwrap();
    let (json, _) = rest.split_once("```").unwrap();
    serde_json::from_str(json).unwrap_or_else(|error| panic!("{name}: {error}"))
}

#[test]
fn every_example_fits_the_tool_it_describes() {
    serde_json::from_value::<ChartSpec>(example("make_chart")["spec"].clone()).unwrap();
    serde_json::from_value::<DiagramSpec>(example("make_diagram")["spec"].clone()).unwrap();
    serde_json::from_value::<SceneSpec>(example("make_scene")["spec"].clone()).unwrap();
    serde_json::from_value::<Plan>(example("run_trial")["plan"].clone()).unwrap();
    for name in [
        "make_image",
        "check_page",
        "check_sources",
        "research_parallel",
    ] {
        assert!(example(name).is_object(), "{name}");
    }
}

#[test]
fn descriptions_name_their_tool_and_stay_short() {
    for tool in TOOLS {
        assert!(
            tool.doc.starts_with(&format!("**{}**", tool.name)),
            "{}",
            tool.name
        );
        assert!(
            tool.doc.len() < 2_400,
            "{}: {} bytes",
            tool.name,
            tool.doc.len()
        );
    }
}

#[test]
fn riffs_only_name_tools_there_are() {
    let home = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        home: home.path().into(),
        config: home.path().join("config"),
        data: home.path().join("data"),
        cache: home.path().join("cache"),
    };
    let book = RiffBook::open(&dirs, None, &[], true);
    let mut named = 0;
    for riff in book.all(Reach::Typed) {
        let mut parts = vec![None];
        parts.extend(book.sections(riff).into_iter().map(Some));
        for section in parts {
            let part = PartName {
                riff: riff.name.clone(),
                section,
            };
            let body = book.text(&part, None, Reach::Typed).unwrap();
            for name in body
                .split("{{tool:")
                .skip(1)
                .filter_map(|rest| rest.split("}}").next())
            {
                assert!(
                    name == "web" || find(name).is_some(),
                    "{part} names `{name}`"
                );
                named += 1;
            }
        }
    }
    assert!(
        named >= TOOLS.len() - 2,
        "{named} tools are described by a riff"
    );
}

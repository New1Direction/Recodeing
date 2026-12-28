//! What a page gets while `verify_ui` looks at it: files of the project, and no others.
//!
//! The browser runs outside the command sandbox, and a command can have written the page. So a page
//! must not be a way to what the sandbox keeps from a command.
//!
//! Most of these need a browser that starts as this user: name one in RECODE_CHROME_BIN.

#![cfg(unix)]

#[path = "riffs/common.rs"]
mod common;

use common::*;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

/// Larger than what is in view, so that nothing else can be seen when it is shown.
const DRAWING: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='1400' height='900'><rect width='1400' height='900' fill='#f0f'/></svg>";
const HEAD: &str =
    "<!doctype html><title>Board</title><meta name=\"viewport\" content=\"width=device-width\">";
/// A check without steps, and one that acts on the page first.
const WAYS: [&str; 2] = ["[]", r#"[{"action": "screenshot"}]"#];

fn has_browser() -> bool {
    let named = std::env::var_os("RECODE_CHROME_BIN").is_some();
    if !named {
        eprintln!("skipped: RECODE_CHROME_BIN is not set");
    }
    named
}

/// What `verify_ui` says, and the last picture it took.
async fn checked(s: &Setup, input: Value) -> (String, Vec<u8>) {
    let mut run = s.agent(vec![call("verify_ui", input), text("ok")]);
    let turn = tokio::time::timeout(Duration::from_secs(60), run.turn("hello"));
    turn.await.expect("the check has ended");
    let said = run.results().remove(0);
    let mut taken = said
        .lines()
        .filter_map(|line| line.strip_prefix("Captured viewport proof: "));
    let picture = taken
        .next_back()
        .map(|at| fs::read(s.project.join(at)).unwrap());
    (said, picture.unwrap_or_default())
}

/// The page is shown three times: with a picture and a script of its own, with ones that are not
/// there, and with ones from outside. The third must look like the second.
#[tokio::test]
async fn a_page_check_shows_nothing_from_outside_the_project() {
    if !has_browser() {
        return;
    }
    let s = setup();
    let outside = tempfile::tempdir().unwrap();
    for folder in [outside.path(), s.project.as_path()] {
        fs::write(folder.join("a.svg"), DRAWING).unwrap();
        fs::write(folder.join("a.js"), "document.title = 'by the script'").unwrap();
    }
    let elsewhere = format!("file://{}/", outside.path().display());
    for way in WAYS {
        let steps: Value = serde_json::from_str(way).unwrap();
        let mut seen = Vec::new();
        for from in ["", "none/", &elsewhere] {
            let page = format!(
                "{HEAD}<h1>One</h1><img alt='' style='position:absolute;top:0;left:0' src='{from}a.svg'><script src='{from}a.js'></script>"
            );
            fs::write(s.project.join("index.html"), page).unwrap();
            let input = json!({"steps": steps, "forbid_text": ["by the script"]});
            seen.push(checked(&s, input).await);
        }
        let [(own, shown), (_, empty), (said, picture)] = seen.try_into().unwrap();
        assert!(own.contains("Forbidden text"), "its script runs: {own}");
        assert!(shown != empty, "{way}: its picture is shown");
        assert!(picture == empty, "{way}: the outside picture is shown");
        assert!(!said.contains("Forbidden text"), "{way}: {said}");
        for name in ["a.svg", "a.js"] {
            let refused = |line: &str| line.contains("not opened") && line.contains(name);
            assert!(said.lines().any(refused), "{way}, {name}: {said}");
        }
    }
}

#[tokio::test]
async fn the_usual_page_is_opened_only_when_it_is_in_the_project() {
    let s = setup();
    let outside = tempfile::tempdir().unwrap();
    let page = format!("{HEAD}<h1>not of this project</h1>");
    fs::write(outside.path().join("page.html"), page).unwrap();
    symlink(
        outside.path().join("page.html"),
        s.project.join("index.html"),
    )
    .unwrap();
    let (said, picture) = checked(&s, json!({})).await;
    assert!(said.contains("outside the project"), "{said}");
    assert!(picture.is_empty(), "{said}");
}

/// A page waits until somebody answers `alert`, and whoever looks at the page waits with it.
#[tokio::test]
async fn a_page_that_opens_dialogs_is_checked() {
    if !has_browser() {
        return;
    }
    let s = setup();
    let page = format!(
        "{HEAD}<h1>One</h1><script>alert('hi'); confirm('sure?'); document.title = 'after them'</script>"
    );
    fs::write(s.project.join("index.html"), page).unwrap();
    for way in WAYS {
        let steps: Value = serde_json::from_str(way).unwrap();
        let input = json!({"steps": steps, "expect_text": ["after them"]});
        let (said, picture) = checked(&s, input).await;
        assert!(said.contains("PASSED"), "{way}: {said}");
        assert!(!picture.is_empty(), "{way}: {said}");
    }
}

#[tokio::test]
async fn what_goes_wrong_in_a_page_is_said() {
    if !has_browser() {
        return;
    }
    let s = setup();
    let page = format!("{HEAD}<h1>One</h1><script>console.error('boom'); gone()</script>");
    fs::write(s.project.join("index.html"), page).unwrap();
    for way in WAYS {
        let steps: Value = serde_json::from_str(way).unwrap();
        let (said, _) = checked(&s, json!({"steps": steps, "viewport": "both"})).await;
        for part in ["boom", "gone is not defined"] {
            assert_eq!(said.matches(part).count(), 1, "{way}, {part}: {said}");
        }
    }
}

/// A text in the middle of a long page is a text of the page.
#[tokio::test]
async fn a_long_page_is_read_whole() {
    if !has_browser() {
        return;
    }
    let s = setup();
    let filler = "x".repeat(9 * 1024 * 1024);
    let page =
        format!("{HEAD}<h1>One</h1><p hidden>{filler}</p><p>Payment failed</p><p hidden>{filler}");
    fs::write(s.project.join("index.html"), page).unwrap();
    for way in WAYS {
        let steps: Value = serde_json::from_str(way).unwrap();
        let input = json!({"steps": steps, "forbid_text": ["Payment failed"]});
        let (said, _) = checked(&s, input).await;
        assert!(said.contains("Forbidden text"), "{way}: {said}");
    }
}

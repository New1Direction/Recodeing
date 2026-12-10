//! How much one `read_file` page returns.

use recode_core::ToolCall;
use serde_json::{Value, json};
use std::path::Path;

fn read(root: &Path, input: Value) -> String {
    let call = ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        input,
    };
    let out = recode_tools::prepare(&call, root).unwrap().run(root);
    assert!(!out.is_error, "{}", out.text());
    out.text()
}

fn project_with_lines(count: usize, width: usize) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let body = (1..=count)
        .map(|n| format!("line {n:05} {}\n", "x".repeat(width)))
        .collect::<String>();
    std::fs::write(root.join("big.py"), body).unwrap();
    (dir, root)
}

#[test]
fn a_read_without_a_limit_returns_a_mid_sized_file_whole() {
    let (_dir, root) = project_with_lines(743, 20);

    let text = read(&root, json!({"path": "big.py"}));

    assert!(
        text.contains("743: line 00743"),
        "{}",
        &text[text.len().saturating_sub(300)..]
    );
    assert!(!text.contains("Continue with offset="));
}

#[test]
fn a_read_returns_every_line_asked_for_when_the_page_fits() {
    // 700 lines of ~60 bytes is ~42 KiB, which used to stop at 24 KiB, around line 400.
    let (_dir, root) = project_with_lines(1_000, 50);

    let text = read(
        &root,
        json!({"path": "big.py", "offset": 101, "limit": 700}),
    );

    assert!(
        text.contains("800: line 00800"),
        "{}",
        &text[text.len().saturating_sub(300)..]
    );
    assert!(!text.contains("801: line 00801"));
}

#[test]
fn a_page_still_stops_at_its_byte_limit_and_says_where_to_continue() {
    let (_dir, root) = project_with_lines(2_000, 120);

    let text = read(&root, json!({"path": "big.py", "limit": 2000}));

    assert!(text.len() <= 97 * 1024, "{}", text.len());
    assert!(text.len() > 90 * 1024, "{}", text.len());
    assert!(
        text.contains("Continue with offset="),
        "{}",
        &text[text.len() - 300..]
    );
}

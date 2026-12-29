//! What may pass between the page's socket and the agent.

use super::test_state;
use crate::session_socket::MAX_INPUT_TOTAL;
use crate::{
    CUT_LINE, EditorSelection, fits_input_budget, ready_event, session, valid_input, write_input,
};
use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn ready_metadata_is_unverified_redacted_and_excludes_sensitive_paths() {
    let mut state = Arc::try_unwrap(test_state("mock", None)).ok().unwrap();
    state.config.project = PathBuf::from("/tmp/project");
    state.config.intro.mode = "live".into();
    state.config.intro.provider = Some("openai".into());
    let secret = format!("{}{}", "AKIA", "1111111111111111");
    state.config.intro.model = Some(format!("model-{secret}"));
    state.config.intro.editor = Some(EditorSelection {
        path: "src/main.rs".into(),
        text: format!("key={secret}"),
        first_line: 1,
        last_line: 1,
        unsaved: true,
        redacted: false,
    });
    let ready = ready_event(&state.config, None, None, None, None);
    assert_eq!(ready["format"], "recode-dashboard@v2");
    assert_eq!(ready["project"], "/tmp/project");
    assert_eq!(ready["provider_verified"], false);
    assert_eq!(ready["editor_context"]["redacted"], true);
    assert!(!ready.to_string().contains(&secret));
    state.config.intro.editor.as_mut().unwrap().path = ".env".into();
    assert!(ready_event(&state.config, None, None, None, None)["editor_context"].is_null());
}

#[test]
fn only_supported_bounded_text_inputs_can_reach_child() {
    let user = r#"{"type":"user","message":{"content":"hello"}}"#;
    assert!(valid_input(user, false));
    assert!(!valid_input(r#"{"type":"cut"}"#, false));
    assert!(valid_input(r#"{"type":"cut"}"#, true));
    assert!(!valid_input(r#"{"type":"stop_turn"}"#, false));
    assert!(valid_input(r#"{"type":"stop_turn"}"#, true));
    // The page's Dismiss button sends this; the child ends the turn and keeps the session.
    assert!(valid_input(
        r#"{"type":"answer","id":"ask_r_1","dismissed":true}"#,
        true
    ));
    assert!(!valid_input(r#"{"type":"bounce"}"#, true));
    assert!(!valid_input(r#"{"type":"cut","type":"user"}"#, true));
    // The agent reads line by line, so this would be more than one input.
    let two = "{\"type\":\"user\",\"message\":{\"content\":\"hello\"},\"more\":[\n{\"type\":\"stop_turn\"}\n]}";
    assert!(!valid_input(two, true));
    assert!(!valid_input(
        r#"{"type":"user","message":{"content":" "}}"#,
        false
    ));
}

#[test]
fn input_budget_keeps_room_for_one_cut() {
    let sent = MAX_INPUT_TOTAL - CUT_LINE.len();
    assert!(!fits_input_budget(sent, 1, false));
    assert!(fits_input_budget(sent, CUT_LINE.len(), true));
    assert!(!fits_input_budget(MAX_INPUT_TOTAL, CUT_LINE.len(), true));
    assert!(!fits_input_budget(usize::MAX, 1, false));
}

#[test]
fn input_budget_keeps_room_for_a_stop_before_the_cut() {
    let stop = "{\"type\":\"stop_turn\"}\n".len();
    let most = (0..MAX_INPUT_TOTAL).rfind(|sent| fits_input_budget(*sent, 1, false));
    let sent = most.unwrap() + 1;
    assert!(fits_input_budget(sent, stop, true));
    assert!(fits_input_budget(sent + stop, CUT_LINE.len(), true));
}

#[tokio::test]
async fn stalled_child_input_has_a_bounded_wait() {
    let (mut writer, _unread) = tokio::io::duplex(1);
    assert!(
        !write_input(
            &mut writer,
            b"longer than the pipe",
            std::time::Duration::from_millis(20)
        )
        .await
    );
}

#[test]
fn output_requires_init_and_consistent_session() {
    assert!(session::stream_check_test_helper());
}

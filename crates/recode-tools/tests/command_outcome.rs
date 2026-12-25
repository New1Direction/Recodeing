//! A command that times out or is killed has a known outcome: it was stopped. The agent reports it
//! and goes on; only an interrupted command, or one with no exit and no signal, is unknown.

fn run(root: &std::path::Path, input: serde_json::Value) -> recode_core::ToolOutput {
    let call = recode_core::ToolCall {
        id: "command".into(),
        name: "execute_command".into(),
        input,
    };
    recode_tools::prepare(&call, root).unwrap().run(root)
}

#[cfg(unix)]
#[test]
fn a_timed_out_command_is_stopped_and_its_outcome_is_known() {
    let temp = tempfile::tempdir().unwrap();
    let out = run(
        temp.path(),
        serde_json::json!({"command": "sleep 30", "timeout_ms": 300}),
    );
    assert!(out.is_error);
    assert_eq!(out.data["timed_out"], true);
    assert_eq!(out.data["outcome_unknown"], false);
    assert!(
        out.text()
            .contains("timed out after 300 ms and was stopped")
    );
}

#[cfg(unix)]
#[test]
fn a_command_killed_by_a_signal_has_a_known_outcome() {
    let temp = tempfile::tempdir().unwrap();
    let out = run(temp.path(), serde_json::json!({"command": "kill -KILL $$"}));
    assert!(out.is_error);
    assert_eq!(out.data["outcome_unknown"], false);
    assert!(out.text().contains("killed by signal 9"), "{}", out.text());
}

/// More output than is kept: the start and the end are shown, and so is the whole of the other
/// stream. The end is where a failed build says why.
#[cfg(unix)]
#[test]
fn a_long_failing_command_shows_its_start_its_end_and_the_other_stream() {
    let temp = tempfile::tempdir().unwrap();
    let command = "echo first; seq 1 30000; echo 'error: undefined reference to foo'; \
                   echo 'make: *** failed' >&2; exit 2";
    let out = run(temp.path(), serde_json::json!({"command": command}));
    let text = out.text();
    assert!(out.is_error);
    assert!(text.contains("exit code 2"));
    assert!(text.contains("first\n1\n2\n3\n"), "{}", &text[..400]);
    assert!(text.contains("\n29999\n30000\nerror: undefined reference to foo\n"));
    assert!(text.contains("make: *** failed"));
    assert!(text.contains("bytes left out"));
    assert!(out.data["stdout_dropped"].as_u64().unwrap() > 0);
    assert_eq!(out.data["output_omitted"], true);
    // Every line shown is a whole one.
    let numbers = text.lines().filter_map(|line| line.parse::<u32>().ok());
    let numbers: Vec<_> = numbers.collect();
    let breaks = numbers.windows(2).filter(|pair| pair[1] != pair[0] + 1);
    assert_eq!(breaks.count(), 1, "one gap, and no number cut in two");
}

/// What a command printed before it was stopped says what it was waiting for.
#[cfg(unix)]
#[test]
fn a_stopped_command_shows_what_it_had_printed() {
    let temp = tempfile::tempdir().unwrap();
    let command = "echo building; echo warning >&2; printf 'Overwrite? [y/N] '; sleep 30";
    let input = serde_json::json!({"command": command, "timeout_ms": 1500});
    let text = run(temp.path(), input).text();
    assert!(text.contains("timed out"), "{text}");
    assert!(text.contains("building\nOverwrite? [y/N] "), "{text}");
    assert!(text.contains("--- stderr ---\nwarning"), "{text}");

    let command = "echo building; echo assertion failed: x == y >&2; kill -SEGV $$";
    let text = run(temp.path(), serde_json::json!({"command": command})).text();
    assert!(text.contains("killed by signal"), "{text}");
    assert!(
        text.contains("building\n") && text.contains("assertion failed: x == y"),
        "{text}"
    );
}

/// A credential that a cut runs through no longer looks like one, so no part of it may be shown.
#[cfg(unix)]
#[test]
fn a_credential_that_a_cut_runs_through_is_never_shown_in_part() {
    let temp = tempfile::tempdir().unwrap();
    let secret = "ghp_abcdefghijABCDEFGHIJ0123456789abcdef";
    // Stopped in the middle of printing it.
    for part in [6, 20, 39] {
        let command = format!("echo ok; printf 'found {}'; kill -KILL $$", &secret[..part]);
        let text = run(temp.path(), serde_json::json!({"command": command})).text();
        assert!(text.contains("ok\nfound "), "{text}");
        assert!(!text.contains("ghp_"), "{text}");
    }
    // The end of what is kept of the start, and the start of what is kept of the end.
    for before in [16_384 - 20, 16_384 - 44, 16_384 - 1] {
        for after in [49_152 - 20, 49_152 - 44, 49_152 - 1] {
            let command = format!(
                "echo ok; head -c {} /dev/zero | tr '\\0' '\\n'; echo ' {secret} '; seq 1 9000; \
                 echo ' {secret} '; head -c {} /dev/zero | tr '\\0' '\\n'; echo end",
                before - 3,
                after - 4,
            );
            let out = run(temp.path(), serde_json::json!({"command": command}));
            let text = out.text();
            assert!(out.data["stdout_dropped"].as_u64().unwrap() > 0);
            assert!(text.contains("ok\n") && text.contains("\nend\n"));
            for at in 0..secret.len() - 6 {
                assert!(
                    !text.contains(&secret[at..at + 6]),
                    "{before} {after}: {text}"
                );
            }
        }
    }
}

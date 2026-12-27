use super::*;
use std::path::Path;
use tokio::io::AsyncReadExt as _;

const LONG: Duration = Duration::from_secs(60);

fn shell(folder: &Path, line: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", line]).current_dir(folder);
    command
}

/// Waits until the file `name` is there.
async fn there(folder: &Path, name: &str) -> bool {
    for _ in 0..500 {
        if folder.join(name).exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// A program that waits for another one, which would write `late` after two seconds.
const SLOW: &str = "sh -c 'touch begun; sleep 2; touch late' ; :";

async fn assert_nothing_comes_late(folder: &Path) {
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!folder.join("late").exists(), "what it had started went on");
}

#[tokio::test]
async fn a_program_that_takes_too_long_is_stopped_with_what_it_started() {
    let folder = tempfile::tempdir().unwrap();
    let limit = Duration::from_millis(300);
    let ended = output_within(&mut shell(folder.path(), SLOW), limit).await;
    let told =
        matches!(ended, Err(RunError::Timeout { ref program, timeout_ms: 300 }) if program == "sh");
    assert!(told, "{ended:?}");
    assert_nothing_comes_late(folder.path()).await;
}

#[tokio::test]
async fn a_program_that_nobody_waits_for_is_stopped_with_what_it_started() {
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path().to_owned();
    let waiting = tokio::spawn(async move { output_within(&mut shell(&place, SLOW), LONG).await });
    assert!(there(folder.path(), "begun").await);
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    assert_nothing_comes_late(folder.path()).await;
}

#[tokio::test]
async fn a_program_that_is_asked_to_end_is_over_when_the_caller_goes_on() {
    let folder = tempfile::tempdir().unwrap();
    // It puts its own things in order first, as `recode` does.
    let line =
        "trap 'sleep 0.3; touch in-order; exit 0' TERM; touch begun; while :; do sleep 0.02; done";
    let mut command = shell(folder.path(), line);
    let begun = async { assert!(there(folder.path(), "begun").await) };
    let ended = output_unless(&mut command, begun, LONG).await.unwrap();
    assert!(ended.is_none());
    assert!(folder.path().join("in-order").exists());
}

#[tokio::test]
async fn a_program_that_does_not_listen_is_killed_with_what_it_started() {
    let folder = tempfile::tempdir().unwrap();
    let deaf = "trap '' TERM; (trap '' TERM; sleep 6; touch late) & touch begun; wait; sleep 6";
    let mut command = shell(folder.path(), deaf);
    let begun = async { assert!(there(folder.path(), "begun").await) };
    let from = std::time::Instant::now();
    assert!(
        output_unless(&mut command, begun, LONG)
            .await
            .unwrap()
            .is_none()
    );
    assert!(from.elapsed() >= GRACE, "it was given no time");
    assert_nothing_comes_late(folder.path()).await;
}

#[tokio::test]
async fn what_a_program_leaves_running_goes_on_and_its_answer_counts() {
    let folder = tempfile::tempdir().unwrap();
    // The first lets go of the output, and the second holds it open.
    for (line, limit) in [
        (
            "(sleep 1; touch left) >/dev/null 2>&1 & echo said; exit 3",
            LONG,
        ),
        (
            "(sleep 1; touch left) & echo said; exit 3",
            Duration::from_millis(400),
        ),
    ] {
        let output = output_within(&mut shell(folder.path(), line), limit)
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{line}");
        assert_eq!(output.stdout, b"said\n", "{line}");
        assert!(there(folder.path(), "left").await, "{line}");
        std::fs::remove_file(folder.path().join("left")).unwrap();
    }
}

/// It starts something that holds its output open, and ends.
const LEAVES_ONE: &str = "(sleep 2; touch late) & echo said; exit 0";

#[tokio::test]
async fn of_a_check_nothing_is_left_when_its_time_is_up() {
    let folder = tempfile::tempdir().unwrap();
    let check = Program::listened_to(&mut shell(folder.path(), LEAVES_ONE)).unwrap();
    let limit = Duration::from_millis(400);
    let ended = check.with_what_it_starts().output_within(&[], limit).await;
    assert!(matches!(ended, Err(RunError::Timeout { .. })), "{ended:?}");
    assert_nothing_comes_late(folder.path()).await;
}

/// The number of a program that was looked at after its end is free for another one, and a signal to its group would
/// then go there.
#[tokio::test]
async fn a_program_keeps_its_number_for_as_long_as_it_can_be_signalled() {
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path().to_owned();
    let line = "echo $$ > number; sleep 3 & touch begun; exit 0";
    let limit = Duration::from_secs(1);
    let check = tokio::spawn(async move { check_within(&mut shell(&place, line), limit).await });
    assert!(there(folder.path(), "begun").await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let number = std::fs::read_to_string(folder.path().join("number")).unwrap();
    let is_taken = shell(folder.path(), &format!("kill -0 {}", number.trim()))
        .status()
        .await;
    assert!(is_taken.unwrap().success(), "its number was given up");
    let ended = check.await.unwrap();
    assert!(matches!(ended, Err(RunError::Timeout { .. })), "{ended:?}");
}

#[tokio::test]
async fn who_wants_only_to_know_how_it_ended_does_not_wait_for_what_it_left() {
    let folder = tempfile::tempdir().unwrap();
    let from = std::time::Instant::now();
    let mut command = shell(folder.path(), "(sleep 2; touch after_exit) & exit 3");
    let status = status_within(&mut command, LONG).await.unwrap();
    assert_eq!(status.code(), Some(3));
    assert!(from.elapsed() < Duration::from_secs(1));
    let limit = Duration::from_millis(300);
    let ended = status_within(&mut shell(folder.path(), "sleep 5; touch late"), limit).await;
    assert!(matches!(ended, Err(RunError::Timeout { .. })), "{ended:?}");
    // The status call returned immediately. Let its background child finish before
    // dropping the temporary directory and closing the test runner's output pipe.
    assert!(there(folder.path(), "after_exit").await);
}

#[tokio::test]
async fn who_needs_all_of_an_output_gets_all_of_it_or_none() {
    let folder = tempfile::tempdir().unwrap();
    let line = "head -c 1200000 /dev/zero; printf middle; head -c 1200000 /dev/zero";
    let print = || Program::listened_to(&mut shell(folder.path(), line)).unwrap();
    let most = 3 * KEPT_AT_EACH_END;
    let output = print().whole(most).output_within(&[], LONG).await.unwrap();
    assert_eq!(output.stdout.len(), 2_400_006);
    assert!(!output.stdout.windows(9).any(|part| part == b"left out "));
    let cut = print().whole(1000).output_within(&[], LONG).await;
    let said = cut.unwrap_err().to_string();
    assert!(said.contains("more than 1000 bytes"), "{said}");
}

#[tokio::test]
async fn input_is_given_and_none_is_taken_from_the_terminal() {
    let folder = tempfile::tempdir().unwrap();
    let mut command = shell(folder.path(), "cat; echo err >&2");
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let given = Program::start(&mut command, Stdio::piped()).unwrap();
    let ended = given
        .output_unless(std::future::pending(), b"said", LONG)
        .await;
    let output = ended.unwrap().unwrap();
    assert_eq!(
        (&output.stdout[..], &output.stderr[..]),
        (&b"said"[..], &b"err\n"[..])
    );
    let output = output_within(&mut shell(folder.path(), "cat"), LONG)
        .await
        .unwrap();
    assert!(output.stdout.is_empty());
}

#[tokio::test]
async fn a_program_that_is_not_there_is_named() {
    let ended = output_within(&mut Command::new("no-such-program"), LONG).await;
    assert!(
        matches!(ended, Err(RunError::Spawn { ref program, .. }) if program == "no-such-program")
    );
}

#[test]
fn of_a_long_stream_the_start_and_the_end_are_kept() {
    let mut kept = Kept::default();
    kept.take(b"first").unwrap();
    for _ in 0..5 {
        kept.take(&vec![b'.'; KEPT_AT_EACH_END]).unwrap();
    }
    kept.take(b"last").unwrap();
    let whole = kept.whole();
    assert!(whole.starts_with(b"first.") && whole.ends_with(b".last"));
    let said = format!("\n[{} bytes left out here]\n", 3 * KEPT_AT_EACH_END + 9);
    assert!(
        whole
            .windows(said.len())
            .any(|part| part == said.as_bytes())
    );
    assert_eq!(whole.len(), 2 * KEPT_AT_EACH_END + said.len());

    let mut short = Kept::default();
    short.take(&vec![b'.'; KEPT_AT_EACH_END]).unwrap();
    short.take(b"end").unwrap();
    assert_eq!(short.whole().len(), KEPT_AT_EACH_END + 3);
}

#[tokio::test]
async fn a_program_with_open_streams_is_waited_for_and_is_on_the_list_until_its_end() {
    let folder = tempfile::tempdir().unwrap();
    let mut command = shell(folder.path(), "cat");
    command.stdout(Stdio::piped());
    let mut program = Program::start(&mut command, Stdio::piped()).unwrap();
    assert!(program.running.as_ref().unwrap().group.is_known());

    let (mut stdin, mut stdout) = (
        program.take_stdin().unwrap(),
        program.take_stdout().unwrap(),
    );
    assert!(program.take_stdin().is_none() && program.take_stderr().is_none());
    stdin.write_all(b"said").await.unwrap();
    drop(stdin);
    let mut said = String::new();
    stdout.read_to_string(&mut said).await.unwrap();
    assert_eq!(said, "said");
    assert!(program.wait().await.unwrap().success());
    assert!(program.running.is_none());
    assert!(program.wait().await.is_err());
}

/// Whoever waits for a program carries all of this. A helper runs an agent inside the turn of another agent, so each byte
/// counts twice there, on a stack of 2 MiB.
#[test]
fn waiting_for_a_program_takes_little_room() {
    const ROOM: usize = 4 * 1024;
    let mut command = Command::new("true");
    let waiting = output_within(&mut command, Duration::from_secs(1));
    let room = std::mem::size_of_val(&waiting);
    assert!(room <= ROOM, "{room} bytes");
}

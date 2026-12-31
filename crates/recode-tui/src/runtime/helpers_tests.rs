use super::*;

#[tokio::test]
async fn a_long_output_is_cut_between_two_letters() {
    let folder = tempfile::tempdir().unwrap();
    // Each letter is two bytes long, and one byte comes first, so that 6,000 bytes end in the middle of a letter.
    let line = "printf x; i=0; while [ $i -lt 4000 ]; do printf \u{e9}; i=$((i+1)); done";
    let (shown, ok) = run_inline_shell(folder.path(), line, &CancellationToken::new()).await;
    assert!(ok);
    let kept = shown.strip_suffix("\n...[truncated]").unwrap();
    assert_eq!(kept.len(), SHELL_OUTPUT_SHOWN - 1);
}

#[tokio::test]
async fn a_command_does_not_outlive_the_screen_it_was_typed_in() {
    let folder = tempfile::tempdir().unwrap();
    let begun = folder.path().join("begun");
    let stop = CancellationToken::new();
    let ending = stop.clone();
    let closed = tokio::spawn(async move {
        while !begun.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ending.cancel();
    });
    let line = "sh -c 'touch begun; sleep 2; touch late' ; :";
    let (shown, ok) = run_inline_shell(folder.path(), line, &stop).await;
    closed.await.unwrap();
    assert_eq!((shown.contains("stopped"), ok), (true, false), "{shown}");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!folder.path().join("late").exists());
}

#[test]
fn of_a_home_folder_only_the_files_directly_in_it_are_offered() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Desktop/work")).unwrap();
    for file in ["notes.md", "Desktop/list.txt", "Desktop/work/plan.md"] {
        std::fs::write(dir.path().join(file), "x").unwrap();
    }
    let all = collect_workspace_files(dir.path(), 200, false);
    assert_eq!(
        all,
        ["Desktop/list.txt", "Desktop/work/plan.md", "notes.md"]
    );
    assert_eq!(collect_workspace_files(dir.path(), 200, true), ["notes.md"]);
}

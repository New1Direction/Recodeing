//! A short line can ask its reader for unbounded work: `a=$a$a`, repeated, doubles a variable each
//! time. The reader follows it only so far, and says that it stopped.

use recode_gate::command::{CommandContext, CommandReport, inspect};
use std::path::{Path, PathBuf};

fn read(line: &str) -> CommandReport {
    let no = |_: &Path| false;
    let same = |path: &Path| path.to_path_buf();
    let cx = CommandContext {
        cwd: Some(Path::new("/w/app")),
        home: Path::new("/home/ada"),
        roots: &[],
        temp_dirs: &[],
        case_insensitive: false,
        exists: &no,
        resolve: &same,
        guarded: &no,
    };
    inspect(line, &cx)
}

/// A line that sets a variable to 16 characters, doubles it `times` times and names a file by it.
fn doubled(times: usize) -> String {
    let doubling = "a=$a$a; ".repeat(times);
    format!("a=xxxxxxxxxxxxxxxx; {doubling}echo y > /w/$a")
}

fn written(report: &CommandReport) -> usize {
    report
        .writes
        .iter()
        .map(|path: &PathBuf| path.as_os_str().len())
        .sum()
}

#[test]
fn eight_more_characters_in_a_line_double_what_its_reader_holds() {
    for times in [0, 4, 8, 12] {
        assert_eq!(written(&read(&doubled(times))), "/w/".len() + (16 << times));
    }
}

#[test]
fn a_line_that_grows_past_what_can_be_read_is_refused() {
    // 16 MiB, asked for by a line of 200 characters.
    let report = read(&doubled(20));
    assert_eq!(report.class, recode_gate::CommandClass::Catastrophic);
    assert!(report.uncertain);
    assert!(written(&report) < 1 << 20, "{}", written(&report));
}

#[test]
fn the_same_line_ten_times_as_long_is_refused_as_soon() {
    for line in [
        doubled(200),
        // Copies for a subshell count too.
        format!("a={}; {}", "x".repeat(100_000), "(true); ".repeat(1_000)),
    ] {
        let from = std::time::Instant::now();
        assert_eq!(read(&line).class, recode_gate::CommandClass::Catastrophic);
        assert!(from.elapsed().as_secs() < 5, "{:?}", from.elapsed());
    }
}

#[test]
fn an_ordinary_long_script_is_followed_to_the_end() {
    let settings: String = (0..100).map(|n| format!("v{n}=value-{n}; ")).collect();
    let steps = "echo $v1 $v2 | cat; (cd $v3 && make); ".repeat(500);
    let report = read(&format!("{settings}{steps}rm -rf ~"));
    assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
    assert_eq!(report.findings[0].category, "filesystem");
}

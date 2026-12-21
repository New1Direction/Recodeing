//! To the shell a carriage return is an ordinary character in a word, not a blank. The reader
//! has to agree, or a line can hide a command behind one: `true \r#;touch made` is `true` with
//! the argument `\r#`, then `touch made`. Read with the carriage return as a blank, the `#`
//! starts a comment and the `touch` is never seen.
//!
//! Each test here failed before the fix that came with it, unless its comment says it only pins
//! down behaviour that was already right. The lines were run through `/bin/bash -c` and
//! `/bin/sh -c` on macOS to see what the shell does with them.

use recode_gate::command::{CommandContext, inspect};
use recode_gate::shell::{self, Node, Pipeline};
use recode_gate::{CommandClass, contains_git_push, is_safe_dev_command};
use std::path::{Path, PathBuf};

fn nothing_exists(_: &Path) -> bool {
    false
}

fn identity(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn nothing_guarded(_: &Path) -> bool {
    false
}

fn class_of(command: &str) -> CommandClass {
    let roots = [PathBuf::from("/w/app")];
    let temps = [PathBuf::from("/tmp")];
    let cx = CommandContext {
        cwd: Some(Path::new("/w/app")),
        home: Path::new("/home/ada"),
        roots: &roots,
        temp_dirs: &temps,
        case_insensitive: false,
        exists: &nothing_exists,
        resolve: &identity,
        guarded: &nothing_guarded,
    };
    inspect(command, &cx).class
}

/// The program name of every command the reader finds in `source`, in order.
fn programs(source: &str) -> Vec<String> {
    fn walk(pipelines: &[Pipeline], out: &mut Vec<String>) {
        for stage in pipelines.iter().flat_map(|pipeline| &pipeline.stages) {
            match stage {
                Node::Simple(simple) => {
                    out.extend(simple.words.first().and_then(|word| word.literal()));
                }
                Node::Group { body, .. } => walk(body, out),
            }
        }
    }
    let mut out = Vec::new();
    walk(&shell::parse(source).pipelines, &mut out);
    out
}

#[test]
fn a_carriage_return_is_part_of_a_word_and_does_not_start_a_comment() {
    assert_eq!(programs("true \r#;touch made"), ["true", "touch"]);
    assert_eq!(programs("ls\r#;touch made"), ["ls\r#", "touch"]);
}

#[test]
fn the_dev_list_asks_about_a_command_hidden_behind_a_carriage_return() {
    assert!(!is_safe_dev_command("true \r#;touch made"));
    assert!(!is_safe_dev_command("ls \r#;touch made"));
}

#[test]
fn a_push_hidden_behind_a_carriage_return_is_found() {
    assert!(contains_git_push("true \r#;git push origin main"));
}

#[test]
fn the_guard_sees_a_delete_hidden_behind_a_carriage_return() {
    assert_eq!(class_of("true \r#;rm -rf /"), CommandClass::Catastrophic);
}

#[test]
fn a_here_document_does_not_end_on_its_delimiter_followed_by_a_carriage_return() {
    // The shell keeps reading the first document past `EOF\r`, ends it on the bare `EOF`, and
    // runs the `touch`. Ending it on `EOF\r` made the `touch` part of a second document.
    let line = "cat <<EOF\nEOF\r\ncat <<X\nEOF\ntouch made\nX\n";
    assert_eq!(programs(line), ["cat", "touch", "X"]);
    assert!(!is_safe_dev_command(line));
}

#[test]
fn a_here_document_with_dos_line_endings_still_ends() {
    // Already right. The delimiter is `EOF\r` to the shell as well, so `EOF\r` ends it.
    let line = "cat <<EOF\r\nbody\r\nEOF\r\ntouch made\n";
    assert_eq!(programs(line), ["cat", "touch"]);
    assert!(!is_safe_dev_command(line));
}

use super::*;
use recode_core::TakeId;
use std::path::PathBuf;
use std::time::Duration;

struct Place {
    _dir: tempfile::TempDir,
    folder: PathBuf,
    take: TakeId,
}

fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    Place {
        folder: dir.path().join("takes").join("one"),
        take: TakeId::new(),
        _dir: dir,
    }
}

impl Place {
    fn open(&self) -> Result<Trace, TraceError> {
        Trace::open(&self.folder, &self.take, Path::new("/work"))
    }

    fn file(&self) -> PathBuf {
        self.folder.join(FILE)
    }

    fn read(&self) -> Reading {
        read(&self.file(), 0).unwrap()
    }

    fn kinds(&self) -> Vec<String> {
        let lines = self.read().lines;
        lines.iter().map(|line| kind(&line.2)).collect()
    }
}

/// The name a kind of event has in the file.
fn kind(what: &What<'_>) -> String {
    let value = serde_json::to_value(what).unwrap();
    match value {
        serde_json::Value::String(name) => name,
        other => other.as_object().unwrap().keys().next().unwrap().clone(),
    }
}

/// What `spec/recode-trace-v1.md` says is what is read here.
#[test]
fn the_examples_of_the_specification_can_be_read_and_it_names_every_kind() {
    let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/recode-trace-v1.md");
    let spec = std::fs::read_to_string(spec).unwrap();
    let examples = spec.split("```json\n").nth(1).unwrap();
    let examples = examples.split("```").next().unwrap();
    let place = place();
    std::fs::create_dir_all(&place.folder).unwrap();
    let first = format!("{{\"v\":\"{VERSION}\",\"take\":\"tk_1\",\"made\":1}}\n");
    std::fs::write(place.file(), first + examples).unwrap();
    let read = place.read();
    assert_eq!((read.damaged, read.unknown), (0, 0));
    assert_eq!(read.lines.len(), examples.lines().count());
    for (line, example) in read.lines.iter().zip(examples.lines()) {
        let said = serde_json::to_value((line.0, line.1, &line.2)).unwrap();
        let example: serde_json::Value = serde_json::from_str(example).unwrap();
        assert_eq!(said, example, "nothing of an example is passed over");
    }
    let what = include_str!("what.rs");
    let kinds = what.split("pub enum What<'a> {").nth(1).unwrap();
    let kinds = kinds.split("\n}").next().unwrap().lines();
    let kinds = kinds.filter_map(|line| line.strip_prefix("    "));
    let is_name = |line: &&str| line.starts_with(|first: char| first.is_ascii_uppercase());
    let kinds: Vec<&str> = kinds.filter(is_name).collect();
    assert!(kinds.len() > 20, "{kinds:?}");
    for kind in kinds {
        let mut name = String::new();
        for letter in kind.chars().take_while(char::is_ascii_alphanumeric) {
            if letter.is_ascii_uppercase() && !name.is_empty() {
                name.push('_');
            }
            name.push(letter.to_ascii_lowercase());
        }
        let is_told = spec.lines().any(|line| {
            let first = line
                .strip_prefix("| ")
                .and_then(|line| line.split('|').next());
            first.is_some_and(|first| first.contains(&format!("`{name}`")))
        });
        assert!(is_told, "`{name}` is not in the specification");
    }
}

fn token(id: &str) -> What<'_> {
    What::FirstToken { id: id.into() }
}

#[test]
fn what_is_noted_is_there_at_once_and_in_order() {
    let place = place();
    let trace = place.open().unwrap();
    trace.note(token("a.1"));
    trace.note(What::ToolEnd {
        id: "a/call".into(),
        state: End::Failed,
        code: None,
        bytes: Some(12),
        cut: true,
        since: None,
        at: None,
    });
    // Nothing was closed or flushed: this is what a killed process leaves.
    let read = place.read();
    assert_eq!(read.take.as_deref(), Some(place.take.as_str()));
    assert_eq!(place.kinds(), ["open", "first_token", "tool_end"]);
    assert!(read.lines.windows(2).all(|two| two[0].0 <= two[1].0));
    assert_eq!(read.damaged, 0);
    assert_eq!(
        read.lines[2].2,
        What::ToolEnd {
            id: "a/call".into(),
            state: End::Failed,
            code: None,
            bytes: Some(12),
            cut: true,
            since: None,
            at: None,
        }
    );
}

fn helper(trace: &Trace) -> Trace {
    trace.helper("a/call", "review", "mock/m", "look at it")
}

#[test]
fn a_helper_has_a_number_of_its_own() {
    let place = place();
    let trace = place.open().unwrap();
    let (one, two) = (helper(&trace), helper(&trace));
    two.note(token("2"));
    one.note(token("1"));
    trace.note(token("0"));
    let by = || -> Vec<u32> { place.read().lines.iter().map(|line| line.1).collect() };
    assert_eq!(by(), [0, 1, 2, 2, 1, 0]);
    // A second process does not use a number again, or two helpers would be one.
    drop((trace, one, two));
    let earlier = by();
    let later = helper(&place.open().unwrap());
    assert!(!earlier.contains(&later.by()));
    assert!(helper(&later).by() > later.by());
}

#[test]
fn reading_goes_on_where_it_stopped() {
    let place = place();
    let trace = place.open().unwrap();
    let first = place.read();
    trace.note(token("a.1"));
    trace.note(token("a.2"));
    let next = read(&place.file(), first.end).unwrap();
    assert_eq!(next.lines.len(), 2);
    assert_eq!(read(&place.file(), next.end).unwrap().lines.len(), 0);
}

#[test]
fn a_line_that_is_being_written_is_read_when_it_is_whole() {
    let place = place();
    let trace = place.open().unwrap();
    trace.note(token("a.1"));
    let whole = place.read();
    let mut raw = std::fs::File::options()
        .append(true)
        .open(place.file())
        .unwrap();
    raw.write_all(br#"[5,0,{"first_"#).unwrap();
    let half = read(&place.file(), whole.end).unwrap();
    assert_eq!(
        (half.lines.len(), half.damaged, half.end),
        (0, 0, whole.end)
    );
    raw.write_all(b"token\":{\"id\":\"x\"}}]\n").unwrap();
    assert_eq!(read(&place.file(), whole.end).unwrap().lines.len(), 1);
}

#[test]
fn a_line_a_crash_cut_off_is_counted_and_costs_nothing_else() {
    let place = place();
    let trace = place.open().unwrap();
    trace.note(token("a.1"));
    drop(trace);
    let mut raw = std::fs::File::options()
        .append(true)
        .open(place.file())
        .unwrap();
    raw.write_all(br#"[5,0,{"tool":{"id":"#).unwrap();
    drop(raw);
    let trace = place.open().unwrap();
    trace.note(token("a.2"));
    let read = place.read();
    assert_eq!(read.damaged, 1);
    assert_eq!(
        place.kinds(),
        ["open", "first_token", "open", "first_token"]
    );
}

#[test]
fn a_kind_of_event_from_a_later_version_is_counted_apart() {
    let place = place();
    let trace = place.open().unwrap();
    let mut raw = std::fs::File::options()
        .append(true)
        .open(place.file())
        .unwrap();
    raw.write_all(b"[5,0,{\"teleported\":{\"to\":\"mars\"}}]\n")
        .unwrap();
    trace.note(token("a.1"));
    let read = place.read();
    assert_eq!((read.damaged, read.unknown), (0, 1));
    assert_eq!(read.lines.len(), 2);
}

#[test]
fn two_processes_do_not_record_one_conversation() {
    let place = place();
    let trace = place.open().unwrap();
    assert!(matches!(place.open(), Err(TraceError::Busy)));
    assert!(is_being_written(&place.file()));
    let of_it = helper(&trace);
    drop(trace);
    assert!(is_being_written(&place.file()), "a helper still writes");
    drop(of_it);
    assert!(!is_being_written(&place.file()));
    assert!(place.open().is_ok());
}

/// Holds the recording for an instant, as somebody does who looks whether it is being written, and a program that is
/// just being started and still has a copy of everything that is open.
fn held_for_an_instant(place: &Place) -> std::thread::JoinHandle<()> {
    let file = File::open(place.file()).unwrap();
    file.try_lock_shared().unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        drop(file);
    })
}

#[test]
fn a_turn_that_begins_while_somebody_looks_is_recorded() {
    let place = place();
    let trace = place.open().unwrap();
    trace.let_go();
    let look = held_for_an_instant(&place);
    assert!(trace.take_back(), "the next turn of the same process");
    look.join().unwrap();
    drop(trace);
    let look = held_for_an_instant(&place);
    assert!(place.open().is_ok(), "the first turn of the next process");
    look.join().unwrap();
}

#[test]
fn a_program_that_is_just_being_started_does_not_go_on_holding_it() {
    let place = place();
    let trace = place.open().unwrap();
    // Until it runs, it has a copy of every file that is open.
    let copy = trace.out().file.try_clone().unwrap();
    drop(trace);
    assert!(!is_being_written(&place.file()));
    drop(copy);
}

#[test]
fn between_two_turns_another_process_can_record() {
    let place = place();
    let trace = place.open().unwrap();
    trace.note(token("a.1"));
    trace.let_go();
    assert!(!is_being_written(&place.file()), "nothing goes on");
    trace.note(token("too late"));
    // Nobody came in between, so this one just goes on.
    assert!(trace.take_back());
    assert!(is_being_written(&place.file()));
    assert!(trace.take_back(), "it still has it");
    trace.note(token("b.1"));
    trace.let_go();

    let other = place.open().unwrap();
    assert!(!trace.take_back(), "another process records");
    other.note(token("c.1"));
    other.let_go();
    assert!(!trace.take_back(), "another process has recorded");
    trace.note(token("lost"));
    assert!(other.take_back());
    let kinds = place.kinds();
    assert_eq!(
        kinds,
        ["open", "first_token", "first_token", "open", "first_token"]
    );
}

#[test]
fn a_recording_that_was_deleted_is_not_gone_on_with() {
    let place = place();
    let trace = place.open().unwrap();
    trace.let_go();
    std::fs::remove_dir_all(&place.folder).unwrap();
    assert!(!trace.take_back());
    place.open().unwrap().note(token("a.1"));
    assert_eq!(place.kinds(), ["open", "first_token"]);
}

#[test]
fn a_file_of_another_version_is_left_alone() {
    let place = place();
    std::fs::create_dir_all(&place.folder).unwrap();
    std::fs::write(place.file(), "{\"v\":\"recode-trace@v9\",\"take\":\"x\"}\n").unwrap();
    assert!(matches!(place.open(), Err(TraceError::Version(_))));
    assert!(matches!(
        read(&place.file(), 0),
        Err(TraceError::Version(_))
    ));
    let kept = std::fs::read_to_string(place.file()).unwrap();
    assert!(kept.ends_with("\"x\"}\n"), "{kept}");
}

#[test]
fn a_file_that_a_crash_left_empty_is_begun_again() {
    let place = place();
    std::fs::create_dir_all(&place.folder).unwrap();
    std::fs::write(place.file(), "").unwrap();
    drop(place.open().unwrap());
    assert_eq!(place.read().take.as_deref(), Some(place.take.as_str()));
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let place = place();
    let _trace = place.open().unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&place.folder), 0o700);
    assert_eq!(mode(&place.file()), 0o600);
}

/// A writer that fails as often as it is told to, after half of the bytes.
struct Flaky {
    fails: usize,
    got: Vec<u8>,
}

impl std::io::Write for Flaky {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.fails == 0 {
            self.got.extend_from_slice(bytes);
            return Ok(bytes.len());
        }
        self.fails -= 1;
        if self.got.last().is_none_or(|last| *last == b'\n') {
            self.got.extend_from_slice(&bytes[..bytes.len() / 2]);
            return Ok(bytes.len() / 2);
        }
        Err(std::io::ErrorKind::StorageFull.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn what_a_full_disk_swallowed_is_said_when_there_is_room_again() {
    let flaky = Flaky {
        fails: 2,
        got: Vec::new(),
    };
    let mut out = Out::new(flaky, 0);
    out.put(1, 0, &token("lost"));
    out.put(2, 0, &token("kept"));
    out.put(3, 0, &token("kept too"));
    let text = String::from_utf8(out.file.got).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert!(serde_json::from_str::<serde_json::Value>(lines[0]).is_err());
    assert_eq!(lines[1], r#"[2,0,{"lost":{"count":1}}]"#);
    assert_eq!(lines[2], r#"[2,0,{"first_token":{"id":"kept"}}]"#);
    assert_eq!(lines[3], r#"[3,0,{"first_token":{"id":"kept too"}}]"#);
}

#[test]
fn a_file_that_is_full_says_so_once_and_grows_no_more() {
    let mut out = Out::new(Vec::new(), MOST_BYTES - 10);
    out.put(1, 0, &token("a"));
    out.put(2, 0, &token("b"));
    assert_eq!(
        String::from_utf8(out.file).unwrap(),
        "[1,0,\"full\"]\n",
        "one line, and nothing after it"
    );
}

/// Somebody can delete a recording between the moment another one opens it and the moment that one holds it.
#[test]
fn one_that_went_while_it_was_opened_is_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    fs::write(&path, "the old one\n").unwrap();
    let opened = std::cell::Cell::new(0);
    let file = alone(&path, Duration::ZERO, || {
        if opened.replace(opened.get() + 1) == 0 {
            fs::remove_file(&path).unwrap();
        }
    });
    let there = |about: fs::Metadata| std::os::unix::fs::MetadataExt::ino(&about);
    let held = file.unwrap().metadata().unwrap();
    assert_eq!(there(held), there(fs::metadata(&path).unwrap()));
    assert_eq!((opened.get(), fs::read(&path).unwrap()), (2, Vec::new()));
}

#[test]
fn a_recording_is_deleted_with_all_that_is_its_own_but_not_while_it_is_held() {
    let place = place();
    let names = || {
        let names = fs::read_dir(&place.folder).unwrap();
        let mut names: Vec<_> = names.map(|name| name.unwrap().file_name()).collect();
        names.sort_unstable();
        names
    };
    let trace = place.open().unwrap();
    trace
        .keep(&crate::bodies::digest(b"told"), b"told")
        .unwrap();
    fs::write(place.folder.join(crate::contents::FILE), "copies").unwrap();
    fs::write(place.folder.join("tape.jsonl"), "of the conversation").unwrap();
    let all = names();
    assert_eq!(all.len(), 4);
    assert!(matches!(forget(&place.folder), Err(TraceError::Busy)));
    assert_eq!(names(), all);

    trace.let_go();
    forget(&place.folder).unwrap();
    assert_eq!(names(), ["tape.jsonl"]);
    assert!(!trace.take_back());
}

/// The process that deletes can be killed at any moment. The texts that an agent knows of may be gone then, so it must
/// not go on with the recording that spoke of them.
#[test]
fn a_recording_of_which_a_part_is_deleted_is_not_gone_on_with() {
    let place = place();
    let trace = place.open().unwrap();
    trace
        .keep(&crate::bodies::digest(b"told"), b"told")
        .unwrap();
    trace.let_go();
    // A folder where the texts are cannot be deleted like a file: as if it ended right there.
    let texts = place.folder.join(crate::bodies::FILE);
    fs::remove_file(&texts).unwrap();
    fs::create_dir(&texts).unwrap();
    assert!(matches!(forget(&place.folder), Err(TraceError::Files(_))));
    assert!(!trace.take_back());
    fs::remove_dir(&texts).unwrap();
    let again = place.open().unwrap();
    assert_eq!(
        again.keep(&crate::bodies::digest(b"told"), b"told"),
        Some(0)
    );
    drop(again);
    assert_eq!(place.kinds(), ["open"], "it is a new one");
}

#[cfg(unix)]
#[test]
fn what_a_link_in_place_of_a_recording_leads_to_stays_as_it_is() {
    let place = place();
    fs::create_dir_all(&place.folder).unwrap();
    let other = place.folder.with_file_name("other.txt");
    fs::write(&other, "not of the recording").unwrap();
    std::os::unix::fs::symlink(&other, place.file()).unwrap();
    forget(&place.folder).unwrap();
    assert_eq!(fs::read(&other).unwrap(), b"not of the recording");
    assert!(
        fs::symlink_metadata(place.file()).is_err(),
        "the link is gone"
    );
}

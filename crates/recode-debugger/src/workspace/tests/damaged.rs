//! A recording with a hole in it. Whatever is missing: a step that is called exact has to be exact.

use super::*;
use std::ops::Range;

/// A turn whose calls change files that no later look tells again, and a large file twice, of which there is no copy at first.
fn worked() -> Chat {
    let mut chat = Chat::new(filled(), "");
    chat.write("notes.txt", "mine\n");
    chat.write("large.bin", vec![b'1'; (2 << 20) + 1]);
    let mut turn = chat.turn();
    chat.call(&mut turn, |chat| {
        chat.write("a.txt", "first\n");
        chat.write("large.bin", vec![b'2'; 100]);
    });
    chat.call(&mut turn, |chat| {
        chat.write("b.txt", "second\n");
        chat.write("new.txt", "new\n");
        chat.write("large.bin", vec![b'3'; 100]);
    });
    chat.call(&mut turn, |_| {});
    chat.call(&mut turn, |chat| {
        chat.write("a.txt", "fourth\n");
        fs::remove_file(chat.project.join("new.txt")).unwrap();
    });
    chat.end(turn);
    chat
}

fn is_look(line: &str) -> bool {
    line.contains("{\"files\":")
}

/// The same lines, with each look behind the request after the next one. They are told on another thread, which can be late.
fn with_late_looks(lines: &[&str]) -> Vec<String> {
    let mut late = Vec::new();
    let mut waiting: Vec<(usize, &str)> = Vec::new();
    for line in lines {
        if is_look(line) {
            waiting.push((0, line));
            continue;
        }
        if line.contains("{\"turn_end\":") {
            late.extend(waiting.drain(..).map(|(_, look)| look.to_owned()));
        }
        late.push((*line).to_owned());
        if line.contains("{\"request\":") {
            waiting.iter_mut().for_each(|(passed, _)| *passed += 1);
            let is_due = |(passed, _): &(usize, &str)| *passed == 2;
            late.extend(
                waiting
                    .iter()
                    .filter(|look| is_due(look))
                    .map(|(_, look)| (*look).to_owned()),
            );
            waiting.retain(|look| !is_due(look));
        }
    }
    late
}

/// The same lines in another order in which the threads can tell them: the start behind the line `start` of the turn, and
/// each look `late` lines after the end of its call, but before the turn ends.
fn told_late(lines: &[&str], start: usize, late: usize) -> Vec<String> {
    let is_start = |line: &str| line.contains("{\"start\":");
    let (looks, others): (Vec<&str>, Vec<&str>) = lines
        .iter()
        .filter(|line| !is_start(line))
        .partition(|line| is_look(line));
    let turn = |line: &&str| line.contains("{\"turn\":");
    let start = others.iter().position(turn).unwrap() + start;
    let mut looks = looks.into_iter();
    let (mut told, mut ended) = (Vec::new(), Vec::new());
    for (nth, line) in others.iter().enumerate() {
        if line.contains("{\"turn_end\":") {
            told.extend(looks.by_ref());
        }
        told.push(*line);
        if nth == start {
            told.extend(lines.iter().filter(|line| is_start(line)));
        }
        if line.contains("{\"tool_end\":") {
            ended.push(nth);
        }
        if ended.iter().any(|end| end + late == nth) {
            told.extend(looks.next());
        }
    }
    told.into_iter().map(str::to_owned).collect()
}

/// The recording with something else in place of the lines in `hole`.
fn with_hole(lines: &[&str], hole: Range<usize>, instead: &str) -> String {
    let mut text = String::new();
    for (nth, line) in lines.iter().enumerate() {
        if nth == hole.start {
            text.push_str(instead);
        }
        if !hole.contains(&nth) {
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

/// The requests that an index knows, by their number in the turn.
fn requests(index: &Index) -> Vec<(usize, i64)> {
    let filter = Filter {
        kinds: vec![Kind::Request],
        ..Filter::default()
    };
    let events = index.list(&filter, 0, 100).unwrap().events;
    let step = |id| index.request(id).unwrap().unwrap().step as usize;
    events
        .iter()
        .map(|event| (step(event.id), event.id))
        .collect()
}

fn is_unknown(part: &Part) -> bool {
    matches!(part.held, Held::Without { .. })
}

#[test]
fn a_step_is_only_called_exact_when_nothing_is_missing_before_it() {
    let chat = worked();
    let text = fs::read_to_string(chat.folder.join(crate::trace::FILE)).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    is_never_called_exact_wrongly(&chat, &lines);
}

#[test]
fn a_step_whose_looks_were_told_late_is_only_called_exact_when_it_is() {
    let chat = worked();
    let text = fs::read_to_string(chat.folder.join(crate::trace::FILE)).unwrap();
    let late = with_late_looks(&text.lines().collect::<Vec<_>>());
    let late: Vec<&str> = late.iter().map(String::as_str).collect();
    assert_eq!(late.len(), text.lines().count());
    fs::write(chat.folder.join(crate::trace::FILE), late.join("\n") + "\n").unwrap();
    is_never_called_exact_wrongly(&chat, &late);
}

/// Without its first lines nobody knows that a turn has begun, and its start can be told behind its first call.
#[test]
fn a_turn_without_its_first_lines_is_only_called_exact_when_it_is() {
    let chat = worked();
    let place = chat.folder.join(crate::trace::FILE);
    let text = fs::read_to_string(&place).unwrap();
    for (start, late) in (0..3).flat_map(|start| (0..3).map(move |late| (start, late))) {
        let told = told_late(&text.lines().collect::<Vec<_>>(), start, late);
        let told: Vec<&str> = told.iter().map(String::as_str).collect();
        assert_eq!(told.len(), text.lines().count());
        fs::write(&place, told.join("\n") + "\n").unwrap();
        // Until the second call has ended.
        with_these_holes(&chat, &told, (2..12).map(|end| 1..end));
    }
}

fn is_never_called_exact_wrongly(chat: &Chat, lines: &[&str]) {
    let holes =
        (1..lines.len()).flat_map(|start| (start + 1..=lines.len()).map(move |end| start..end));
    let (exact, said) = with_these_holes(chat, lines, holes);
    assert!(exact > 100 && said > 100, "{exact} exact, {said} not");
}

/// How many steps were called exact, and how many not.
fn with_these_holes(
    chat: &Chat,
    lines: &[&str],
    holes: impl Iterator<Item = Range<usize>>,
) -> (usize, usize) {
    let place = chat.folder.join(crate::trace::FILE);
    let whole: Vec<Moment> = {
        let index = chat.index();
        let all = requests(&index);
        assert_eq!(all.len(), 5);
        all.iter()
            .map(|(_, id)| index.moment(*id).unwrap().unwrap())
            .collect()
    };
    let (mut exact, mut said, mut made) = (0, 0, 0);
    for Range { start, end } in holes {
        let damaged = "#".repeat(200) + "\n";
        let lost = format!(
            "[{},0,{{\"lost\":{{\"count\":{}}}}}]\n",
            u64::MAX / 2,
            end - start
        );
        let later = "[2000000,0,{\"teleported\":{}}]\n".to_owned();
        // One of the three each time. All of them for each hole take too long.
        let instead = [damaged, lost, later][(start + end) % 3].clone();
        fs::write(&place, with_hole(lines, start..end, &instead)).unwrap();
        let index = chat.index();
        for (step, id) in requests(&index) {
            let moment = index.moment(id).unwrap().unwrap();
            let (what, copy) = (
                format!("{step} without {start}..{end}"),
                &chat.copies[step - 1].1,
            );
            // What came before the hole is as well known as it ever was.
            let own = lines
                .iter()
                .position(|line| line.contains(&format!("\"id\":\"rn_1.{step}\"")))
                .unwrap();
            let looks = lines[..start].iter().filter(|line| is_look(line)).count();
            let has_start = lines[..start]
                .iter()
                .any(|line| line.contains("{\"start\":"));
            if own < start && looks >= step - 1 && has_start {
                assert_eq!(moment.gaps, [], "{what}");
            }
            if !moment.gaps.is_empty() {
                said += 1;
                continue;
            }
            exact += 1;
            let of_whole = &whole[step - 1];
            if (&moment.commit, &moment.trees, &moment.files)
                == (&of_whole.commit, &of_whole.trees, &of_whole.files)
            {
                continue;
            }
            made += 1;
            let unknown = moment.files.iter().filter(|(_, part)| is_unknown(part));
            let left_out: String = unknown.map(|(path, _)| format!(" -x '{path}'")).collect();
            let folder = chat.put_together(&index, &moment, &format!("made-{made}"));
            let differ = format!(
                "diff -r --no-dereference -x .git{left_out} '{}' '{}'",
                copy.display(),
                folder.display()
            );
            sh(&chat.folder, &differ);
            fs::remove_dir_all(&folder).unwrap();
        }
    }
    (exact, said)
}

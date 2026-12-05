//! Properties of the store, with inputs chosen by Hegel (https://hegel.dev).

use crate::publish::{PAGE, again, file, first};
use hegel::TestCase;
use hegel::generators as gs;
use recode_press::edit::{Edit, EditError, apply_edits};
use recode_press::{NewFile, Press, PressError};
use tempfile::TempDir;

/// Every place `needle` starts in `hay`, overlapping ones included. Written plainly, apart from
/// the implementation, so the property checks one against the other.
fn starts(hay: &str, needle: &str) -> usize {
    hay.char_indices()
        .filter(|(i, _)| hay[*i..].starts_with(needle))
        .count()
}

fn expected(text: &str, edits: &[Edit]) -> Result<String, EditError> {
    let mut current = text.to_owned();
    for (index, edit) in edits.iter().enumerate() {
        if edit.old_text.is_empty() {
            return Err(EditError::Empty { index });
        }
        match starts(&current, &edit.old_text) {
            0 => return Err(EditError::NotFound { index }),
            1 => current = current.replacen(&edit.old_text, &edit.new_text, 1),
            count => return Err(EditError::Ambiguous { index, count }),
        }
    }
    Ok(current)
}

fn draw_substring(tc: &TestCase, text: &str) -> String {
    let bounds: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    let a = tc.draw(gs::integers::<usize>().max_value(bounds.len() - 1));
    let b = tc.draw(gs::integers::<usize>().max_value(bounds.len() - 1));
    text[bounds[a.min(b)]..bounds[a.max(b)]].to_owned()
}

#[hegel::test]
fn edits_apply_exactly_or_not_at_all(tc: TestCase) {
    let text: String = tc.draw(gs::text().max_size(400));
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
    let edits: Vec<Edit> = (0..count)
        .map(|_| {
            let old_text = if tc.draw(gs::booleans()) {
                draw_substring(&tc, &text)
            } else {
                tc.draw(gs::text().max_size(6))
            };
            let new_text = tc.draw(gs::text().max_size(6));
            Edit { old_text, new_text }
        })
        .collect();
    assert_eq!(apply_edits(&text, &edits), expected(&text, &edits));
}

#[hegel::test]
fn two_writers_never_lose_a_version(tc: TestCase) {
    let data = TempDir::new().unwrap();
    let writers = [
        Press::open(data.path()).unwrap(),
        Press::open(data.path()).unwrap(),
    ];
    let id = writers[0]
        .publish(first("Shared", vec![file("index.html", PAGE)]))
        .unwrap()
        .id;
    let mut seen = [1_u32, 1];
    let mut live = 1_u32;
    let steps = tc.draw(gs::integers::<usize>().min_value(2).max_value(12));
    for _ in 0..steps {
        let w = usize::from(tc.draw(gs::booleans()));
        match writers[w].publish(again(&id, Some(seen[w]), vec![file("index.html", PAGE)])) {
            Ok(published) => {
                assert_eq!(seen[w], live, "a publish on a stale base succeeded");
                assert_eq!(published.version, live + 1);
                live = published.version;
                seen[w] = live;
            }
            Err(PressError::Conflict { live: named }) => {
                assert_eq!(named, live, "the refusal must name the live version");
                assert_ne!(seen[w], live);
                seen[w] = named;
            }
            Err(other) => panic!("unexpected {other}"),
        }
    }
    let numbers: Vec<u32> = writers[1]
        .get(&id)
        .unwrap()
        .versions
        .iter()
        .map(|v| v.number)
        .rev()
        .collect();
    assert_eq!(numbers, (1..=live).collect::<Vec<_>>());
}

const PATHS: [&str; 4] = ["index.html", "a.txt", "b/c.json", "d.bin"];

fn draw_set(tc: &TestCase) -> Vec<NewFile> {
    let mut set = Vec::new();
    for path in PATHS {
        let present = path == "index.html" || tc.draw(gs::booleans());
        if !present {
            continue;
        }
        let tail: Vec<u8> = tc.draw(gs::binary().max_size(64));
        let bytes = if path == "index.html" {
            [PAGE.as_bytes(), &tail].concat()
        } else {
            tail
        };
        set.push(file(path, bytes));
    }
    set
}

#[hegel::test]
fn a_restore_is_byte_for_byte(tc: TestCase) {
    let data = TempDir::new().unwrap();
    let press = Press::open(data.path()).unwrap();
    let count = tc.draw(gs::integers::<u32>().min_value(1).max_value(5));
    let sets: Vec<Vec<NewFile>> = (0..count).map(|_| draw_set(&tc)).collect();
    let id = press.publish(first("Sets", sets[0].clone())).unwrap().id;
    for (n, set) in sets.iter().enumerate().skip(1) {
        let mut request = again(&id, Some(n as u32), set.clone());
        request.remove = PATHS
            .iter()
            .filter(|p| !set.iter().any(|f| f.path == **p))
            .map(|p| (*p).to_owned())
            .collect();
        press.publish(request).unwrap();
    }
    let chosen = tc.draw(gs::integers::<u32>().min_value(1).max_value(count));
    let restored = press.restore(&id, chosen, "you").unwrap();
    let want = &sets[chosen as usize - 1];
    let detail = press.get(&id).unwrap();
    let files = &detail
        .versions
        .iter()
        .find(|v| v.number == restored.version)
        .unwrap()
        .files;
    assert_eq!(files.len(), want.len());
    for f in want {
        let blob = press
            .open_file(&id, restored.version, &f.path)
            .unwrap()
            .blob;
        assert_eq!(std::fs::read(blob).unwrap(), f.bytes, "{}", f.path);
    }
}

#[hegel::test]
fn purge_never_removes_a_blob_in_use(tc: TestCase) {
    use sha2::{Digest, Sha256};
    const DAY_MS: i64 = 86_400_000;
    let data = TempDir::new().unwrap();
    let press = Press::open(data.path()).unwrap();
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    let now = crate::delete::now();
    let mut ids = Vec::new();
    for n in 0..count {
        let id = press
            .publish(first(&format!("P{n}"), draw_set(&tc)))
            .unwrap()
            .id;
        let extra = tc.draw(gs::integers::<u32>().max_value(2));
        for base in 1..=extra {
            press
                .publish(again(&id, Some(base), draw_set(&tc)))
                .unwrap();
        }
        ids.push(id);
    }
    for id in &ids {
        if tc.draw(gs::booleans()) {
            let age_days = tc.draw(gs::integers::<i64>().min_value(0).max_value(60));
            press.confirm_delete(id, now - age_days * DAY_MS).unwrap();
        }
    }
    press.purge(now).unwrap();
    let conn = rusqlite::Connection::open(press.dir().join("pressings.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT DISTINCT sha256 FROM version_files")
        .unwrap();
    let named: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for hash in named {
        let bytes = std::fs::read(recode_press::blobs::path(press.dir(), &hash))
            .unwrap_or_else(|e| panic!("blob {hash} in use was removed: {e}"));
        assert_eq!(hex::encode(Sha256::digest(&bytes)), hash);
    }
}

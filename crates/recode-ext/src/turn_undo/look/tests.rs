//! What a look says when it cannot see everything.

use super::targeted::{MAX_TARGETED_BYTES, PreEdit, capture_pre_edit};
use super::*;

fn project(files: &[(&str, usize)]) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    for (name, size) in files {
        write(&project, name, *size);
    }
    project
}

fn write(project: &tempfile::TempDir, name: &str, size: usize) {
    let file = project.path().join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, "x".repeat(size)).unwrap();
}

fn paths(changes: &[TurnFileDelta]) -> Vec<&str> {
    changes.iter().map(|delta| delta.path.as_str()).collect()
}

const TOO_LARGE: usize = 600 * 1024;
const FEW: Limits = Limits {
    names: 3,
    output_names: 3,
    all_output_names: 5,
};

/// Three names are kept here, and the folders are looked at from the last one on.
#[test]
fn more_names_than_are_kept_put_only_the_folders_beyond_in_doubt() {
    let large = ["c/1", "c/2", "b/1", "b/2", "a/1"].map(|name| (name, TOO_LARGE));
    let project = project(&large);
    write(&project, "kept", 1);
    write(&project, "c/kept", 1);
    let before = look(project.path(), Earlier::None, FEW);
    let unseen: Vec<&str> = before.unseen.iter().map(String::as_str).collect();
    assert_eq!(unseen, ["a", "b"]);
    for gone in ["kept", "c/kept", "c/2", "a/1"] {
        fs::remove_file(project.path().join(gone)).unwrap();
    }
    write(&project, "made", 1);
    write(&project, "c/made", 1);
    write(&project, "a/made", 1);
    let after = look(project.path(), Earlier::Unwritten(&before), FEW);
    assert_eq!(
        paths(&before.changes(&after)),
        ["c/kept", "c/made", "kept", "made"]
    );
    assert_eq!(before.missed(&after), ["c/2"]);
    assert_eq!(before.in_doubt(&after), ["a/", "b/"]);
}

#[test]
fn a_long_list_of_folders_in_doubt_is_cut_to_the_ones_further_up() {
    let scan = |folders: Vec<String>| Scan {
        unseen: folders.into_iter().collect(),
        ..Scan::default()
    };
    let nothing = Scan::default();
    assert!(nothing.in_doubt(&nothing).is_empty());
    let many = (0..MAX_FOLDERS_IN_DOUBT + 1).map(|n| format!("data/part/{n}"));
    let many = scan(many.chain(["other".into()]).collect());
    assert_eq!(nothing.in_doubt(&many), ["data/part/", "other/"]);
    let too_many = scan((0..100).map(|n| format!("{n}/x")).collect());
    assert_eq!(too_many.in_doubt(&nothing), ["./"]);
    assert_eq!(scan(vec![String::new()]).in_doubt(&nothing), ["./"]);
}

#[test]
fn a_path_is_in_doubt_only_below_a_folder_that_was_not_seen() {
    let unseen = ["a/b".to_owned()].into_iter().collect();
    let scan = Scan {
        unseen,
        ..Scan::default()
    };
    assert!(scan.is_unseen("a/b/c") && scan.is_unseen("a/b/c/d"));
    for seen in ["a/b", "a/c", "a/bc", "b", "a"] {
        assert!(!scan.is_unseen(seen), "{seen}");
        assert!(scan.lacks(seen), "{seen}");
    }
    let nothing = Scan {
        unseen: [String::new()].into_iter().collect(),
        ..Scan::default()
    };
    assert!(nothing.is_unseen("a") && nothing.is_unseen("a/b"));
}

/// The first turn installs packages, and Git was not told to ignore them.
#[test]
fn a_folder_of_output_is_kept_whole_or_only_by_name() {
    let project = project(&[(".git/HEAD", 1), ("src/main", 1)]);
    let empty = look(project.path(), Earlier::None, FEW);
    for file in ["dist/1", "dist/a/2", "dist/a/3"] {
        write(&project, file, 1);
    }
    let whole = look(project.path(), Earlier::Unwritten(&empty), FEW);
    let changes = empty.changes(&whole);
    assert_eq!(paths(&changes), ["dist/1", "dist/a/2", "dist/a/3"]);
    assert!(empty.missed(&whole).is_empty() && empty.in_doubt(&whole).is_empty());

    // One more than is named, so none of them is kept, and one folder is not looked at.
    write(&project, "dist/b/4", 1);
    write(&project, "src/more", 1);
    let named = look(project.path(), Earlier::Unwritten(&empty), FEW);
    assert_eq!(paths(&empty.changes(&named)), ["src/more"]);
    assert_eq!(empty.missed(&named), ["dist/1", "dist/a/2", "dist/b/4"]);
    assert_eq!(empty.in_doubt(&named), ["dist/a/"]);
    // What was there before and is as it was is neither changed nor named.
    assert!(whole.missed(&named).iter().eq(["dist/b/4"]));
    assert_eq!(paths(&whole.changes(&named)), ["src/more"]);
}

#[test]
fn many_folders_of_output_are_named_up_to_a_limit() {
    let project = project(&[(".git/HEAD", 1)]);
    let before = look(project.path(), Earlier::None, FEW);
    for package in ["a", "b", "c"] {
        for file in ["1", "2"] {
            write(&project, &format!("{package}/node_modules/{file}"), 1);
        }
    }
    let after = look(project.path(), Earlier::Unwritten(&before), FEW);
    assert_eq!(before.in_doubt(&after), ["a/node_modules/"]);
    assert_eq!(before.missed(&after), ["a/node_modules/1"]);
    assert_eq!(before.changes(&after).len(), 4);
}

/// A large output takes no room from what a person writes, whatever it is called.
#[test]
fn output_comes_after_everything_else() {
    let project = project(&[(".git/HEAD", 1)]);
    let many = |folder: &str| {
        for file in 0..MAX_WORKSPACE_FILES / 2 + 10 {
            write(&project, &format!("{folder}/{file}"), 1);
        }
    };
    many("dist");
    many("src");
    let seen = look(project.path(), Earlier::None, LIMITS);
    for (name, file) in &seen.names {
        assert_eq!(name.starts_with("src/"), file.content.is_some(), "{name}");
        assert_eq!(name.starts_with("dist/"), file.is_uncaptured, "{name}");
    }
    assert_eq!(seen.names.len(), 2 * (MAX_WORKSPACE_FILES / 2 + 10));
}

/// The contents of up to 1,500 files are kept from before a turn, and again from after it.
#[test]
fn what_did_not_change_is_in_the_memory_once() {
    let project = project(&[("same", 10), ("changed", 10)]);
    let before = look(project.path(), Earlier::None, LIMITS);
    write(&project, "changed", 11);
    let after = look(project.path(), Earlier::Compared(&before), LIMITS);
    let is_shared = |name| Arc::ptr_eq(before.content(name).unwrap(), after.content(name).unwrap());
    let named = |scan: &Scan| Arc::clone(scan.names.get_key_value("changed").unwrap().0);
    assert!(Arc::ptr_eq(&named(&before), &named(&after)));
    assert!(is_shared("same"));
    assert!(!is_shared("changed"));
    assert_eq!(paths(&before.changes(&after)), ["changed"]);
}

/// The look at the end goes by what is in a file and not by its time.
#[test]
fn a_change_that_keeps_the_size_and_the_time_is_seen_at_the_end() {
    let project = project(&[("a", 0)]);
    let file = project.path().join("a");
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let save = |text: &str| {
        fs::write(&file, text).unwrap();
        let file = fs::File::options().write(true).open(&file).unwrap();
        file.set_modified(long_ago).unwrap();
    };
    save("one");
    let before = look(project.path(), Earlier::None, LIMITS);
    save("two");
    let trusted = look(project.path(), Earlier::Unwritten(&before), LIMITS);
    assert!(before.changes(&trusted).is_empty());
    let read = look(project.path(), Earlier::Compared(&before), LIMITS);
    assert_eq!(paths(&before.changes(&read)), ["a"]);
}

#[test]
fn read_into_scratch_reuses_buffer_and_grows_geometrically() {
    let dir = tempfile::tempdir().unwrap();
    let f100 = dir.path().join("f100");
    let f40 = dir.path().join("f40");
    let f5000 = dir.path().join("f5000");
    let f3000 = dir.path().join("f3000");
    let data100 = vec![b'a'; 100];
    let data40 = vec![b'b'; 40];
    let data5000 = vec![b'c'; 5000];
    let data3000 = vec![b'd'; 3000];
    fs::write(&f100, &data100).unwrap();
    fs::write(&f40, &data40).unwrap();
    fs::write(&f5000, &data5000).unwrap();
    fs::write(&f3000, &data3000).unwrap();

    let limit = MAX_SINGLE_FILE_BYTES as usize;
    let mut scratch = Vec::new();

    let got = read_into_scratch(&f100, 100, limit, &mut scratch).unwrap();
    assert_eq!(got, data100.as_slice());
    assert_eq!(scratch.len(), 128);
    let (ptr_128, cap_128) = (scratch.as_ptr(), scratch.capacity());

    // Smaller file reuses the exact same allocation with no resize or stale-byte leak.
    let got = read_into_scratch(&f40, 40, limit, &mut scratch).unwrap();
    assert_eq!(got, data40.as_slice());
    assert_eq!(scratch.len(), 128);
    assert_eq!(scratch.as_ptr(), ptr_128);
    assert_eq!(scratch.capacity(), cap_128);

    // Larger file grows geometrically to the next power of two.
    let got = read_into_scratch(&f5000, 5000, limit, &mut scratch).unwrap();
    assert_eq!(got, data5000.as_slice());
    assert_eq!(scratch.len(), 8192);
    let (ptr_8192, cap_8192) = (scratch.as_ptr(), scratch.capacity());

    // Subsequent smaller file stays in the 8 KiB buffer without reallocating.
    let got = read_into_scratch(&f3000, 3000, limit, &mut scratch).unwrap();
    assert_eq!(got, data3000.as_slice());
    assert_eq!(scratch.len(), 8192);
    assert_eq!(scratch.as_ptr(), ptr_8192);
    assert_eq!(scratch.capacity(), cap_8192);
}

#[test]
fn read_into_scratch_handles_boundary_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    let one = dir.path().join("one");
    let exact_64 = dir.path().join("exact_64");
    let over_65 = dir.path().join("over_65");
    let exact_max = dir.path().join("exact_max");
    let over_max = dir.path().join("over_max");
    let max_bytes = vec![0x5a_u8; MAX_SINGLE_FILE_BYTES as usize];
    let mut over_max_bytes = vec![0x5a_u8; MAX_SINGLE_FILE_BYTES as usize + 1];
    over_max_bytes[MAX_SINGLE_FILE_BYTES as usize] = 0xff;
    fs::write(&empty, b"").unwrap();
    fs::write(&one, b"x").unwrap();
    fs::write(&exact_64, [b'k'; 64]).unwrap();
    fs::write(&over_65, [b'k'; 65]).unwrap();
    fs::write(&exact_max, &max_bytes).unwrap();
    fs::write(&over_max, &over_max_bytes).unwrap();

    let mut scratch = Vec::new();
    assert_eq!(
        read_into_scratch(&empty, 0, 0, &mut scratch),
        Some(b"".as_slice())
    );
    assert_eq!(read_into_scratch(&one, 1, 0, &mut scratch), None);
    assert_eq!(read_into_scratch(&one, 0, 0, &mut scratch), None);
    assert_eq!(
        read_into_scratch(&exact_64, 64, 64, &mut scratch),
        Some([b'k'; 64].as_slice())
    );
    assert_eq!(read_into_scratch(&over_65, 65, 64, &mut scratch), None);
    assert_eq!(read_into_scratch(&over_65, 64, 64, &mut scratch), None);

    let max_limit = MAX_SINGLE_FILE_BYTES as usize;
    let got =
        read_into_scratch(&exact_max, MAX_SINGLE_FILE_BYTES, max_limit, &mut scratch).unwrap();
    assert_eq!(got, max_bytes.as_slice());
    assert_eq!(scratch.len(), SCRATCH_CAP);

    assert_eq!(
        read_into_scratch(&over_max, MAX_SINGLE_FILE_BYTES, max_limit, &mut scratch),
        None
    );
    assert_eq!(
        read_into_scratch(
            &over_max,
            MAX_SINGLE_FILE_BYTES + 1,
            max_limit,
            &mut scratch
        ),
        None
    );
    // An oversize `limit` or `expected_size` is clamped to `MAX_SINGLE_FILE_BYTES` without panic.
    assert_eq!(
        read_into_scratch(&exact_max, u64::MAX, usize::MAX, &mut scratch).map(<[u8]>::len),
        Some(max_limit)
    );
    assert_eq!(
        read_into_scratch(&over_max, u64::MAX, usize::MAX, &mut scratch),
        None
    );
}

#[test]
fn read_into_scratch_handles_growth_and_shrink_past_expected_size() {
    let dir = tempfile::tempdir().unwrap();
    let grown = dir.path().join("grown");
    let overflowed = dir.path().join("overflowed");
    let shrunk = dir.path().join("shrunk");
    let pattern: Vec<u8> = (0..500u16).map(|i| (i % 251) as u8).collect();
    fs::write(&grown, &pattern).unwrap();
    fs::write(&overflowed, vec![0xab_u8; 1100]).unwrap();
    fs::write(&shrunk, b"shrunk-bytes").unwrap();

    let mut scratch = Vec::new();
    // File grew after stat (expected 10, actual 500) within limit 1024: phase 2 captures all bytes.
    let got = read_into_scratch(&grown, 10, 1024, &mut scratch).unwrap();
    assert_eq!(got, pattern.as_slice());

    // File grew from expected 0 within limit 1024.
    let mut fresh = Vec::new();
    let got = read_into_scratch(&grown, 0, 1024, &mut fresh).unwrap();
    assert_eq!(got, pattern.as_slice());

    // File grew after stat past limit 1024 (expected 10, actual 1100): rejected.
    assert_eq!(read_into_scratch(&overflowed, 10, 1024, &mut scratch), None);

    // File shrank after stat (expected 4096, actual 12): returns exact 12 bytes.
    let got = read_into_scratch(&shrunk, 4096, 8192, &mut scratch).unwrap();
    assert_eq!(got, b"shrunk-bytes".as_slice());

    // Missing file returns None.
    assert_eq!(
        read_into_scratch(&dir.path().join("missing"), 10, 1024, &mut scratch),
        None
    );
}

#[test]
fn zero_copy_shares_unchanged_arc_and_detects_in_place_overwrite_with_same_mtime() {
    let project = tempfile::tempdir().unwrap();
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let write_at = |name: &str, bytes: &[u8], mtime: Option<SystemTime>| {
        let path = project.path().join(name);
        fs::write(&path, bytes).unwrap();
        if let Some(ts) = mtime {
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(ts).unwrap();
        }
    };
    write_at("same.txt", b"alpha-beta", Some(long_ago));
    write_at("rewritten_same.txt", b"gamma-delta", Some(long_ago));
    write_at("in_place.txt", b"before-val", Some(long_ago));

    let before = look(project.path(), Earlier::None, LIMITS);

    // Rewrite with identical content and a newer mtime so `unwritten` fast-path misses,
    // verifying zero-copy `Arc::clone` also triggers on `Earlier::Unwritten` slow-path reads.
    write_at("rewritten_same.txt", b"gamma-delta", None);
    // Overwrite in place with same byte length and restored mtime (open-mmap / touch scenario).
    write_at("in_place.txt", b"after--val", Some(long_ago));

    let mid = look(project.path(), Earlier::Unwritten(&before), LIMITS);
    assert!(Arc::ptr_eq(
        before.content("same.txt").unwrap(),
        mid.content("same.txt").unwrap()
    ));
    assert!(Arc::ptr_eq(
        before.content("rewritten_same.txt").unwrap(),
        mid.content("rewritten_same.txt").unwrap()
    ));
    assert!(before.changes(&mid).is_empty());

    let after = look(project.path(), Earlier::Compared(&before), LIMITS);
    assert!(Arc::ptr_eq(
        before.content("same.txt").unwrap(),
        after.content("same.txt").unwrap()
    ));
    assert!(Arc::ptr_eq(
        before.content("rewritten_same.txt").unwrap(),
        after.content("rewritten_same.txt").unwrap()
    ));
    assert!(!Arc::ptr_eq(
        before.content("in_place.txt").unwrap(),
        after.content("in_place.txt").unwrap()
    ));
    assert_eq!(
        after.content("in_place.txt").unwrap().as_ref(),
        b"after--val"
    );
    assert_eq!(paths(&before.changes(&after)), ["in_place.txt"]);
}

#[test]
fn content_and_walk_enforce_room_limit() {
    // Direct `content` room check on both `Earlier::Unwritten` fast-path and `Earlier::Compared`.
    let small_proj = tempfile::tempdir().unwrap();
    let a = small_proj.path().join("a.txt");
    fs::write(&a, vec![b'q'; 100]).unwrap();
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    let before = look(small_proj.path(), Earlier::None, LIMITS);
    let stat = Stat::of(&fs::metadata(&a).unwrap());
    let mut scratch = Vec::new();
    assert!(
        content(
            &a,
            "a.txt",
            Earlier::Unwritten(&before),
            stat,
            50,
            &mut scratch
        )
        .is_none()
    );
    assert!(
        content(
            &a,
            "a.txt",
            Earlier::Compared(&before),
            stat,
            50,
            &mut scratch
        )
        .is_none()
    );
    let exact = content(
        &a,
        "a.txt",
        Earlier::Compared(&before),
        stat,
        100,
        &mut scratch,
    )
    .unwrap();
    assert!(Arc::ptr_eq(&exact, before.content("a.txt").unwrap()));

    // End-to-end `Walk` check at the 16 MiB `MAX_TOTAL_SNAPSHOT_BYTES` boundary.
    let full_proj = tempfile::tempdir().unwrap();
    let chunk = vec![b'm'; MAX_SINGLE_FILE_BYTES as usize];
    let full_count = MAX_TOTAL_SNAPSHOT_BYTES / MAX_SINGLE_FILE_BYTES as usize;
    for i in 0..=full_count {
        fs::write(full_proj.path().join(format!("f{i:02}.bin")), &chunk).unwrap();
    }
    fs::write(full_proj.path().join("z_empty.bin"), b"").unwrap();

    let first = look(full_proj.path(), Earlier::None, LIMITS);
    for i in 0..full_count {
        let name = format!("f{i:02}.bin");
        assert_eq!(
            first.content(&name).map(|b| b.len()),
            Some(MAX_SINGLE_FILE_BYTES as usize),
            "{name}"
        );
    }
    let overflow = format!("f{full_count:02}.bin");
    assert!(first.content(&overflow).is_none());
    assert!(first.is_uncaptured(&overflow));
    // A 0-byte file still fits when remaining room is 0.
    assert_eq!(first.content("z_empty.bin").unwrap().as_ref(), b"");

    let second = look(full_proj.path(), Earlier::Compared(&first), LIMITS);
    for i in 0..full_count {
        let name = format!("f{i:02}.bin");
        assert!(
            Arc::ptr_eq(
                first.content(&name).unwrap(),
                second.content(&name).unwrap()
            ),
            "{name}"
        );
    }
    assert!(second.content(&overflow).is_none());
    assert!(second.is_uncaptured(&overflow));
    assert!(first.changes(&second).is_empty());
    assert!(first.missed(&second).is_empty());
}

#[test]
fn targeted_capture_respects_bounds_symlinks_and_reuses_scratch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // Path normalization rejects traversal, `.git`, outside-root, and empty inputs.
    assert_eq!(
        normalize_targeted_rel(root, "./sub/./file.txt").as_deref(),
        Some("sub/file.txt")
    );
    assert_eq!(
        normalize_targeted_rel(root, root.join("sub/file.txt").to_str().unwrap()).as_deref(),
        Some("sub/file.txt")
    );
    for bad in [
        "",
        "   ",
        ".",
        "../escape.txt",
        ".git/HEAD",
        "a/.git/config",
    ] {
        assert_eq!(normalize_targeted_rel(root, bad), None, "{bad}");
    }
    let outside = tempfile::tempdir().unwrap();
    assert_eq!(
        normalize_targeted_rel(root, outside.path().join("x.txt").to_str().unwrap()),
        None
    );

    // `capture_pre_edit` respects missing files, room bounds, single-file cap, and directories.
    fs::create_dir_all(root.join("subdir")).unwrap();
    fs::write(root.join("f100.txt"), vec![b'p'; 100]).unwrap();
    fs::write(
        root.join("exact_max.bin"),
        vec![b'q'; MAX_SINGLE_FILE_BYTES as usize],
    )
    .unwrap();
    fs::write(
        root.join("too_big.bin"),
        vec![b'r'; MAX_SINGLE_FILE_BYTES as usize + 1],
    )
    .unwrap();

    assert!(matches!(
        capture_pre_edit(root, "does-not-exist.txt", 0),
        Some((PreEdit::Missing, 0))
    ));
    assert!(capture_pre_edit(root, "f100.txt", 99).is_none());
    let (pre, len) = capture_pre_edit(root, "f100.txt", 100).unwrap();
    assert_eq!(len, 100);
    assert!(matches!(pre, PreEdit::File(_, ref bytes) if bytes.len() == 100));
    let (_, max_len) = capture_pre_edit(root, "exact_max.bin", MAX_TARGETED_BYTES).unwrap();
    assert_eq!(max_len, MAX_SINGLE_FILE_BYTES as usize);
    assert!(capture_pre_edit(root, "too_big.bin", MAX_TARGETED_BYTES).is_none());
    assert!(capture_pre_edit(root, "subdir", MAX_TARGETED_BYTES).is_none());

    // `Scan::capture_targeted` reuses a single scratch buffer across keys, marks oversized
    // files uncaptured, and clears deleted paths.
    fs::write(root.join("t200.txt"), vec![b'1'; 200]).unwrap();
    fs::write(root.join("t50.txt"), vec![b'2'; 50]).unwrap();
    let mut scan = Scan::default();
    scan.note("gone.txt".into(), None, None);
    let mut scratch = Vec::new();

    scan.capture_targeted(root, "t200.txt", &mut scratch);
    assert_eq!(
        scan.content("t200.txt").unwrap().as_ref(),
        [b'1'; 200].as_slice()
    );
    assert_eq!(scratch.len(), 256);
    let (ptr, cap) = (scratch.as_ptr(), scratch.capacity());

    scan.capture_targeted(root, "t50.txt", &mut scratch);
    assert_eq!(
        scan.content("t50.txt").unwrap().as_ref(),
        [b'2'; 50].as_slice()
    );
    assert_eq!(scratch.as_ptr(), ptr);
    assert_eq!(scratch.capacity(), cap);

    scan.capture_targeted(root, "too_big.bin", &mut scratch);
    assert!(scan.content("too_big.bin").is_none());
    assert!(scan.is_uncaptured("too_big.bin"));

    scan.capture_targeted(root, "gone.txt", &mut scratch);
    assert!(!scan.names.contains_key("gone.txt"));

    // `diff_with_targeted` reports targeted files that became oversized as missed.
    let before = Scan::default();
    let mut after = Scan::default();
    let mut named = Named::default();
    named.files.insert("too_big.bin".to_owned(), pre);
    let blobs = outside.path().join("blobs");
    let (deltas, missed) = before.diff_with_targeted(&named, &mut after, root, &blobs, &blobs);
    assert!(deltas.is_empty());
    assert_eq!(missed, ["too_big.bin"]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, b"outside").unwrap();
        symlink(&secret, root.join("leaf_link.txt")).unwrap();
        symlink(outside.path(), root.join("dir_link")).unwrap();

        assert!(capture_pre_edit(root, "leaf_link.txt", MAX_TARGETED_BYTES).is_none());
        assert!(capture_pre_edit(root, "dir_link/secret.txt", MAX_TARGETED_BYTES).is_none());

        let mut link_scan = Scan::default();
        link_scan.capture_targeted(root, "leaf_link.txt", &mut scratch);
        assert!(link_scan.content("leaf_link.txt").is_none());
        assert!(link_scan.is_uncaptured("leaf_link.txt"));

        link_scan.capture_targeted(root, "dir_link/secret.txt", &mut scratch);
        assert!(link_scan.content("dir_link/secret.txt").is_none());
        assert!(link_scan.is_uncaptured("dir_link/secret.txt"));
    }
}

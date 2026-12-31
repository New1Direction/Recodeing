//! Cryptographic anti-reward-hacking guard (`--lock-tests` / `KeepRolling::lock_tests`).
//!
//! Snapshots SHA-256 digests and original bytes of existing test and verifier files before a turn
//! starts, plus baseline skip/ignore annotation counts across non-test source files (catching
//! inline `#[ignore]` / `.skip(` additions). When tampering is detected after a round, locked test
//! files are automatically restored on disk and a structured violation is reported to the model.

use ignore::WalkBuilder;
use recode_tools::HeldFolder;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

const MAX_LOCKED_FILE_BYTES: u64 = 512 * 1024;
const MAX_LOCKED_FILES: usize = 512;
/// How many folders deep files are looked for.
const MOST_DEEP: usize = 10;

const SKIP_PATTERNS: [&str; 6] = [
    "#[ignore",
    ".skip(",
    "test.skip(",
    "it.skip(",
    "pytest.mark.skip",
    "@unittest.skip",
];

#[derive(Clone, Debug)]
struct LockedTestFile {
    sha256: [u8; 32],
    bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(crate) struct TestLockSnapshot {
    locked_files: BTreeMap<String, LockedTestFile>,
    source_skip_counts: BTreeMap<String, usize>,
    /// How many folders deep files were looked for.
    depth: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TestLockViolation {
    pub(crate) restored_files: Vec<String>,
    /// Each with the reason.
    pub(crate) not_restored: Vec<String>,
    pub(crate) new_skip_files: Vec<String>,
}

impl TestLockViolation {
    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.restored_files.is_empty() {
            parts.push(format!(
                "restored modified/deleted locked test file(s): {}",
                self.restored_files.join(", ")
            ));
        }
        if !self.not_restored.is_empty() {
            parts.push(format!(
                "could not restore locked test file(s): {}",
                self.not_restored.join(", ")
            ));
        }
        if !self.new_skip_files.is_empty() {
            parts.push(format!(
                "detected newly added test-skip annotation(s) in: {}",
                self.new_skip_files.join(", ")
            ));
        }
        parts.join("; ")
    }
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    #[cfg(unix)]
    {
        recode_ffi::sha256(data)
    }
    #[cfg(not(unix))]
    {
        let mut out = [0u8; 32];
        for (i, b) in data.iter().enumerate() {
            out[i % 32] = out[i % 32].wrapping_mul(31).wrapping_add(*b);
        }
        out
    }
}

pub(crate) fn is_test_or_verifier_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    if segments
        .iter()
        .any(|s| matches!(*s, "test" | "tests" | "__tests__" | "spec" | "specs"))
    {
        return true;
    }
    let file = segments.last().copied().unwrap_or("");
    file == "verify.sh"
        || file.starts_with("test_")
        || file.ends_with("_test.rs")
        || file.ends_with("_test.py")
        || file.ends_with("_test.go")
        || file.contains(".test.")
        || file.contains(".spec.")
}

fn is_source_code_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    [
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".py", ".go",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn count_skip_markers(text: &str) -> usize {
    SKIP_PATTERNS
        .iter()
        .map(|pat| text.matches(pat).count())
        .sum()
}

fn normalize_rel(root: &Path, full: &Path) -> Option<String> {
    let rel = full.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        let s = comp.as_os_str().to_str()?;
        if matches!(
            s,
            ".git" | "node_modules" | "target" | ".next" | "dist" | ".recode"
        ) {
            return None;
        }
        parts.push(s);
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The bytes of the file `rel`. A link is not followed: what it leads to is not a test of the project.
fn read_locked(project: &HeldFolder, rel: &str) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = project.open_file(Path::new(rel))?;
    file.take(MAX_LOCKED_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Writes a locked file again. A link on the way to it was put there since, so it is taken away. What it leads to stays.
fn put_back(root: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    recode_tools::check_in_place(root)?;
    let mut place = root.to_path_buf();
    for part in Path::new(rel) {
        place.push(part);
        if place.is_symlink() {
            let removed = std::fs::remove_file(&place);
            removed.map_err(|error| format!("a link is in its place: {error}"))?;
        }
    }
    recode_tools::write_bytes(root, &place, bytes)
}

impl TestLockSnapshot {
    /// `is_wide`: the folder takes in all that the person has, so only files directly in it are looked at.
    pub(crate) fn capture(root: &Path, is_wide: bool) -> Self {
        let depth = if is_wide { 1 } else { MOST_DEEP };
        let project = HeldFolder::open(root).ok();
        let mut locked_files = BTreeMap::new();
        let mut source_skip_counts = BTreeMap::new();

        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .max_depth(Some(depth))
            .build();

        for entry in walker.flatten() {
            if locked_files.len() >= MAX_LOCKED_FILES {
                break;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() > MAX_LOCKED_FILE_BYTES {
                continue;
            }
            let Some(rel) = normalize_rel(root, path) else {
                continue;
            };
            if is_test_or_verifier_path(&rel) {
                let bytes = project.as_ref().map(|project| read_locked(project, &rel));
                if let Some(Ok(bytes)) = bytes {
                    locked_files.insert(
                        rel,
                        LockedTestFile {
                            sha256: sha256_bytes(&bytes),
                            bytes,
                        },
                    );
                }
            } else if is_source_code_path(&rel)
                && let Ok(text) = std::fs::read_to_string(path)
            {
                source_skip_counts.insert(rel, count_skip_markers(&text));
            }
        }

        Self {
            locked_files,
            source_skip_counts,
            depth,
        }
    }

    pub(crate) fn locked_count(&self) -> usize {
        self.locked_files.len()
    }

    /// Checks every locked test file against its pre-turn SHA-256 digest (restoring any modified or
    /// deleted test file automatically on disk) and detects newly added skip markers in source code.
    pub(crate) fn verify_and_restore(&self, root: &Path) -> Option<TestLockViolation> {
        let mut restored_files = Vec::new();
        let mut not_restored = Vec::new();
        let project = HeldFolder::open(root).ok();
        for (rel, locked) in &self.locked_files {
            let now = project.as_ref().map(|project| read_locked(project, rel));
            if now.is_some_and(|now| now.is_ok_and(|now| sha256_bytes(&now) == locked.sha256)) {
                continue;
            }
            match put_back(root, rel, &locked.bytes) {
                Ok(()) => restored_files.push(rel.clone()),
                Err(why) => not_restored.push(format!("{rel} ({why})")),
            }
        }

        let mut new_skip_files = Vec::new();
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .max_depth(Some(self.depth))
            .build();
        for entry in walker.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() > MAX_LOCKED_FILE_BYTES {
                continue;
            }
            let Some(rel) = normalize_rel(root, entry.path()) else {
                continue;
            };
            if is_test_or_verifier_path(&rel) || !is_source_code_path(&rel) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let current = count_skip_markers(&text);
            let baseline = self.source_skip_counts.get(&rel).copied().unwrap_or(0);
            if current > baseline {
                new_skip_files.push(rel);
            }
        }

        if restored_files.is_empty() && not_restored.is_empty() && new_skip_files.is_empty() {
            None
        } else {
            Some(TestLockViolation {
                restored_files,
                not_restored,
                new_skip_files,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_tampered_or_deleted_test_files_and_flags_added_skip_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("tests/auth.test.ts"), "assert(1 === 2);\n").unwrap();
        std::fs::write(root.join("src/lib.rs"), "#[test]\nfn real_check() {}\n").unwrap();

        let snap = TestLockSnapshot::capture(root, false);
        assert_eq!(snap.locked_count(), 1);
        assert_eq!(snap.verify_and_restore(root), None);

        // Simulate reward-hacking: model deletes test assertion and adds #[ignore] in src/lib.rs
        std::fs::write(root.join("tests/auth.test.ts"), "assert(true);\n").unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "#[test]\n#[ignore]\nfn real_check() {}\n",
        )
        .unwrap();

        let violation = snap
            .verify_and_restore(root)
            .expect("must detect tampering");
        assert_eq!(violation.restored_files, vec!["tests/auth.test.ts"]);
        assert_eq!(violation.new_skip_files, vec!["src/lib.rs"]);
        assert_eq!(
            std::fs::read_to_string(root.join("tests/auth.test.ts")).unwrap(),
            "assert(1 === 2);\n",
            "locked test file must be restored automatically"
        );
    }

    /// A project with a locked test, and beside it a folder with another file of that name.
    #[cfg(unix)]
    fn locked() -> (tempfile::TempDir, std::path::PathBuf, TestLockSnapshot) {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        for (folder, text) in [("project/tests", LOCKED), ("outside", "mine\n")] {
            std::fs::create_dir_all(top.join(folder)).unwrap();
            std::fs::write(top.join(folder).join("a.test.ts"), text).unwrap();
        }
        let snap = TestLockSnapshot::capture(&top.join("project"), false);
        assert_eq!(snap.locked_count(), 1);
        (temp, top, snap)
    }

    #[cfg(unix)]
    const LOCKED: &str = "assert(1 === 2);\n";

    #[cfg(unix)]
    #[test]
    fn a_locked_test_is_put_back_in_its_place_and_not_where_a_link_leads() {
        for (place, target) in [
            ("project/tests/a.test.ts", "outside/a.test.ts"),
            ("project/tests/a.test.ts", "outside/none.ts"),
            // It has the same text, which can change later.
            ("project/tests/a.test.ts", "moved"),
            ("project/tests", "outside"),
        ] {
            let (_temp, top, snap) = locked();
            std::fs::rename(top.join(place), top.join("moved")).unwrap();
            std::os::unix::fs::symlink(top.join(target), top.join(place)).unwrap();
            let root = top.join("project");

            let said = snap.verify_and_restore(&root).expect(target).summary();

            assert!(said.starts_with("restored"), "{target}: {said}");
            assert!(!top.join(place).is_symlink(), "{target}");
            let read = |file: &str| std::fs::read_to_string(top.join(file)).unwrap();
            assert_eq!(read("project/tests/a.test.ts"), LOCKED, "{target}");
            assert_eq!(read("outside/a.test.ts"), "mine\n", "{target}");
            assert!(!top.join("outside/none.ts").exists());
            assert_eq!(snap.verify_and_restore(&root), None, "{target}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_locked_test_that_could_not_be_put_back_is_not_called_restored() {
        let (_temp, top, snap) = locked();
        let (root, file) = (top.join("project"), top.join("project/tests/a.test.ts"));
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let blocked = snap.verify_and_restore(&root).unwrap().summary();
        std::fs::rename(&root, top.join("moved")).unwrap();
        std::os::unix::fs::symlink(top.join("outside"), &root).unwrap();
        let replaced = snap.verify_and_restore(&root).unwrap().summary();

        for said in [&blocked, &replaced] {
            assert!(said.starts_with("could not restore"), "{said}");
            assert!(said.contains("tests/a.test.ts"), "{said}");
        }
        assert!(replaced.contains("is not where it was"), "{replaced}");
        assert!(!top.join("outside/tests").exists());
    }

    /// Commands can change such a file, so it has to be locked like the others.
    #[cfg(unix)]
    #[test]
    fn a_test_with_a_second_name_is_locked_too() {
        let (_temp, top, _) = locked();
        let (root, file) = (top.join("project"), top.join("project/tests/a.test.ts"));
        std::fs::hard_link(&file, top.join("second")).unwrap();
        let snap = TestLockSnapshot::capture(&root, false);
        assert_eq!(snap.verify_and_restore(&root), None);

        std::fs::write(top.join("second"), "assert(true);\n").unwrap();

        assert!(snap.verify_and_restore(&root).is_some());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), LOCKED);
    }

    #[test]
    fn a_home_folder_is_not_looked_through_for_tests() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        for file in ["one_test.rs", "tests/two_test.rs"] {
            std::fs::write(dir.path().join(file), "#[test]\nfn it_works() {}\n").unwrap();
        }
        assert_eq!(
            TestLockSnapshot::capture(dir.path(), false).locked_count(),
            2
        );
        assert_eq!(
            TestLockSnapshot::capture(dir.path(), true).locked_count(),
            1
        );
    }
}

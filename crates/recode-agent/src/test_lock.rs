//! Cryptographic anti-reward-hacking guard (`--lock-tests` / `KeepRolling::lock_tests`).
//!
//! Snapshots SHA-256 digests and original bytes of existing test and verifier files before a turn
//! starts, plus baseline skip/ignore annotation counts across non-test source files (catching
//! inline `#[ignore]` / `.skip(` additions). When tampering is detected after a round, locked test
//! files are automatically restored on disk and a structured violation is reported to the model.

use ignore::WalkBuilder;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_LOCKED_FILE_BYTES: u64 = 512 * 1024;
const MAX_LOCKED_FILES: usize = 512;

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TestLockViolation {
    pub(crate) restored_files: Vec<String>,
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

impl TestLockSnapshot {
    pub(crate) fn capture(root: &Path) -> Self {
        let mut locked_files = BTreeMap::new();
        let mut source_skip_counts = BTreeMap::new();

        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .max_depth(Some(10))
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
                if let Ok(bytes) = std::fs::read(path) {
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
        }
    }

    pub(crate) fn locked_count(&self) -> usize {
        self.locked_files.len()
    }

    /// Checks every locked test file against its pre-turn SHA-256 digest (restoring any modified or
    /// deleted test file automatically on disk) and detects newly added skip markers in source code.
    pub(crate) fn verify_and_restore(&self, root: &Path) -> Option<TestLockViolation> {
        let mut restored_files = Vec::new();
        for (rel, locked) in &self.locked_files {
            let full: PathBuf = root.join(rel);
            let intact = std::fs::read(&full)
                .ok()
                .is_some_and(|cur| sha256_bytes(&cur) == locked.sha256);
            if !intact {
                if let Some(parent) = full.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&full, &locked.bytes);
                restored_files.push(rel.clone());
            }
        }

        let mut new_skip_files = Vec::new();
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .max_depth(Some(10))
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

        if restored_files.is_empty() && new_skip_files.is_empty() {
            None
        } else {
            Some(TestLockViolation {
                restored_files,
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

        let snap = TestLockSnapshot::capture(root);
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
}

//! Which existing files a patch needs read before it runs.
//!
//! - A preview (`dry_run`) writes nothing, so it needs none, and it does not count as a read.
//! - An apply by a `review_id` the caller saw previewed needs none for its replacements. They are
//!   exactly the regions the preview matched, and the apply refuses a file changed since, so the
//!   caller has seen what they replace. A file it deletes still needs a read: the model never wrote
//!   out that file's content.
//! - Any other apply needs every file it changes or deletes read.

use super::{EditKind, PreparedPatch};
use std::path::PathBuf;

impl PreparedPatch {
    /// `previewed` says whether the caller saw the preview a `review_id` came from.
    pub(in crate::files) fn requires_prior_read_paths(
        &self,
        previewed: impl Fn(&str) -> bool,
    ) -> Vec<PathBuf> {
        if self.dry_run {
            return Vec::new();
        }
        let by_preview = self.review_id.as_deref().is_some_and(previewed);
        self.edits
            .iter()
            .filter(|edit| match edit.kind {
                EditKind::Update(_) => !by_preview,
                EditKind::Delete => true,
                EditKind::Create(_) => false,
            })
            .map(|edit| edit.path.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::prepare;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};

    /// A project with `a.txt` and `b.txt`, and a preview that changes the first, deletes the
    /// second and creates `c.txt`. Returns the project and the preview's review id.
    fn previewed() -> (tempfile::TempDir, PathBuf, String, Value) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a.txt"), "old\n").unwrap();
        fs::write(root.join("b.txt"), "gone\n").unwrap();
        let edits = json!([
            {"path": "a.txt", "old_text": "old", "new_text": "new"},
            {"path": "b.txt", "op": "delete"},
            {"path": "c.txt", "op": "create", "content": "c\n"},
        ]);
        let preview = prepare(&json!({"dry_run": true, "edits": edits}), &root).unwrap();
        let output = preview.preview(&root, &Default::default());
        let id = output.data["review_id"].as_str().unwrap().to_owned();
        (dir, root, id, edits)
    }

    fn needs(input: &Value, root: &Path, previewed: &str) -> Vec<PathBuf> {
        let prepared = prepare(input, root).unwrap();
        prepared.requires_prior_read_paths(|id| id == previewed)
    }

    #[test]
    fn a_preview_needs_no_read() {
        let (_dir, root, _id, edits) = previewed();
        assert!(needs(&json!({"dry_run": true, "edits": edits}), &root, "").is_empty());
    }

    #[test]
    fn an_apply_by_a_seen_preview_needs_only_the_files_it_deletes_read() {
        let (_dir, root, id, _edits) = previewed();
        let apply = json!({"dry_run": false, "review_id": id});
        assert_eq!(needs(&apply, &root, &id), vec![root.join("b.txt")]);
    }

    #[test]
    fn an_apply_by_a_preview_not_seen_needs_every_changed_file_read() {
        let (_dir, root, id, _edits) = previewed();
        let apply = json!({"dry_run": false, "review_id": id});
        let every = vec![root.join("a.txt"), root.join("b.txt")];
        assert_eq!(needs(&apply, &root, "another id"), every);
    }
}

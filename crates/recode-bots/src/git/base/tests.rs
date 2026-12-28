use super::*;
use crate::git::tests::{in_bare, repo};
use crate::git::{commit_all, ensure_worktree, resolve_base};
use recode_core::Coded;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// A project on `main`, its `origin`, and a release that changes `README.md` and adds `fix.js`.
struct Bench {
    project: tempfile::TempDir,
    origin: tempfile::TempDir,
    folders: tempfile::TempDir,
    base: String,
    release: String,
}

impl Bench {
    fn new() -> Self {
        let project = repo();
        fs::write(project.path().join("other.js"), "other\n").unwrap();
        fs::write(project.path().join(".gitignore"), "*.log\n").unwrap();
        commit_all(project.path(), project.path(), "more")
            .unwrap()
            .unwrap();
        let origin = tempfile::tempdir().unwrap();
        git(origin.path(), &["init", "-q", "--bare"]).unwrap();
        let address = origin.path().to_str().unwrap();
        git(project.path(), &["remote", "add", "origin", address]).unwrap();
        let folders = tempfile::tempdir().unwrap();
        let base = resolve_base(project.path(), "main").unwrap();
        let mut bench = Self {
            project,
            origin,
            folders,
            release: base.clone(),
            base,
        };
        let worktree = bench.worktree();
        ensure_worktree(
            bench.project.path(),
            &worktree,
            "recode-bot/x/a",
            &bench.base,
        )
        .unwrap();
        fs::write(worktree.join("README.md"), "fixed\n").unwrap();
        fs::write(worktree.join("fix.js"), "fix\n").unwrap();
        bench.release = commit_all(bench.project.path(), &worktree, "fix")
            .unwrap()
            .unwrap();
        bench
    }

    fn worktree(&self) -> PathBuf {
        self.folders.path().join("release")
    }

    fn advance(&self) -> Result<()> {
        let project = self.project.path();
        advance_base_and_push(&self.worktree(), project, "main", &self.release)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.project.path().join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.project.path().join(name)).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        git(self.project.path(), args).unwrap()
    }

    fn pushed(&self) -> Option<String> {
        in_bare(self.origin.path(), "refs/heads/main")
    }

    /// The release was refused before anything went out, and what is in `name` stayed.
    fn is_refused(&self, reason: &str, name: &str, text: &str) {
        let error = self.advance().unwrap_err();
        assert_eq!(error.code(), "bots_base_in_use", "{error}");
        let told = error.to_string();
        assert!(told.contains(reason), "{told}");
        assert!(told.contains("nothing was pushed"), "{told}");
        assert_eq!(self.read(name), text);
        assert_eq!(
            resolve_base(self.project.path(), "main").unwrap(),
            self.base
        );
        assert_eq!(self.pushed(), None);
    }

    /// `origin` runs `script` while a push arrives there.
    fn during_the_push(&self, script: &str) {
        let hook = self.origin.path().join("hooks/pre-receive");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let project = self.project.path().display();
        let own = "unset $(env | grep -o '^GIT_[A-Z_]*')";
        fs::write(
            &hook,
            format!("#!/bin/sh\n{own}\ncd '{project}'\n{script}\n"),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn a_release_takes_the_checkout_of_its_branch_along() {
    let bench = Bench::new();
    bench.write("notes.txt", "mine\n");

    bench.advance().unwrap();

    assert_eq!(bench.git(&["rev-parse", "main"]).trim(), bench.release);
    assert_eq!(bench.pushed(), Some(bench.release.clone()));
    assert_eq!(bench.git(&["status", "--porcelain"]), "?? notes.txt\n");
    assert_eq!(bench.read("README.md"), "fixed\n");

    // What somebody does next: the fix stays in.
    commit_all(bench.project.path(), bench.project.path(), "my notes")
        .unwrap()
        .unwrap();
    assert_eq!(bench.git(&["show", "main:README.md"]), "fixed\n");
    assert_eq!(bench.git(&["show", "main:fix.js"]), "fix\n");
}

#[test]
fn a_linked_worktree_goes_along_and_a_branch_nobody_has_just_moves() {
    let bench = Bench::new();
    bench.git(&["switch", "-q", "-c", "work"]);
    let mine = bench.folders.path().join("mine");
    bench.git(&["worktree", "add", "-q", mine.to_str().unwrap(), "main"]);
    let more = bench.folders.path().join("more");
    let twice = [
        "worktree",
        "add",
        "-q",
        "-f",
        more.to_str().unwrap(),
        "main",
    ];
    bench.git(&twice);
    bench.is_refused("in 2 folders", "README.md", "hello\n");

    git(&more, &["switch", "-q", "--detach"]).unwrap();
    bench.advance().unwrap();
    assert_eq!(git(&mine, &["status", "--porcelain"]).unwrap(), "");
    assert_eq!(
        fs::read_to_string(mine.join("README.md")).unwrap(),
        "fixed\n"
    );
    assert_eq!(bench.read("README.md"), "hello\n");

    let other = Bench::new();
    other.git(&["switch", "-q", "-c", "work"]);
    other.write("README.md", "mine\n");
    other.advance().unwrap();
    assert_eq!(other.git(&["rev-parse", "main"]).trim(), other.release);
    assert_eq!(other.read("README.md"), "mine\n");
}

#[test]
fn changes_that_are_not_committed_stop_a_release_before_it_is_pushed() {
    for (name, is_staged) in [
        ("README.md", false),
        ("other.js", false),
        ("other.js", true),
    ] {
        let bench = Bench::new();
        bench.write(name, "mine\n");
        if is_staged {
            bench.git(&["add", name]);
        }
        bench.is_refused("changes that are not committed", name, "mine\n");

        bench.git(&["stash", "-q"]);
        bench.advance().unwrap();
        assert_eq!(bench.git(&["status", "--porcelain"]), "");
        assert_eq!(bench.read("README.md"), "fixed\n");
    }
}

#[test]
fn a_new_file_of_the_same_name_is_not_written_over() {
    for ignored in ["*.log\n", "fix.js\n"] {
        let bench = Bench::new();
        fs::write(bench.project.path().join(".git/info/exclude"), ignored).unwrap();
        bench.write("fix.js", "mine\n");
        bench.is_refused("1 file(s) there that Git does not know", "fix.js", "mine\n");

        fs::remove_file(bench.project.path().join("fix.js")).unwrap();
        bench.advance().unwrap();
        assert_eq!(bench.read("fix.js"), "fix\n");
    }
}

#[test]
fn a_release_that_moves_a_submodule_stops_where_its_folder_is_filled() {
    let mut bench = Bench::new();
    let library = bench.folders.path().join("library");
    let clone = ["clone", "-q", ".", library.to_str().unwrap()];
    bench.git(&clone);
    let link = |commit: &str| format!("160000,{commit},sub");
    let first = bench.git(&["rev-parse", "main~1"]).trim().to_owned();
    git(&library, &["checkout", "-q", &first]).unwrap();
    fs::rename(&library, bench.project.path().join("sub")).unwrap();
    bench.git(&["update-index", "--add", "--cacheinfo", &link(&first)]);
    let project = bench.project.path().to_path_buf();
    git(&project, &["commit", "-q", "-m", "a submodule"]).unwrap();
    // What is changed inside it is no change of the project.
    fs::write(project.join("sub/README.md"), "inside\n").unwrap();
    let worktree = bench.worktree();
    git(&worktree, &["reset", "-q", "--hard", "main"]).unwrap();
    let index = ["update-index", "--cacheinfo", &link(&bench.base)];
    git(&worktree, &index).unwrap();
    git(&worktree, &["commit", "-q", "-m", "move it"]).unwrap();
    bench.release = rev_parse(&worktree, "HEAD").unwrap();
    bench.base = bench.git(&["rev-parse", "main"]).trim().to_owned();

    bench.is_refused("moves the submodule sub", "sub/README.md", "inside\n");

    bench.git(&["switch", "-q", "--detach"]);
    bench.advance().unwrap();
    assert_eq!(bench.git(&["rev-parse", "main"]).trim(), bench.release);
}

#[test]
fn a_branch_that_is_being_rebased_is_not_moved() {
    let bench = Bench::new();
    bench.git(&["switch", "-q", "-c", "work", "main~1"]);
    bench.write("other.js", "work\n");
    commit_all(bench.project.path(), bench.project.path(), "work")
        .unwrap()
        .unwrap();
    bench.git(&["switch", "-q", "main"]);
    assert!(git(bench.project.path(), &["rebase", "work"]).is_err());
    let half = bench.read("other.js");
    assert!(half.contains("<<<<<<<"), "{half}");

    bench.is_refused("is being rebased", "other.js", &half);
}

#[test]
fn a_change_made_during_the_push_is_kept() {
    let bench = Bench::new();
    bench.during_the_push("echo mine > README.md");

    let error = bench.advance().unwrap_err();

    assert_eq!(error.code(), "bots_base_in_use", "{error}");
    let told = error.to_string();
    assert!(told.contains("was pushed to `origin`"), "{told}");
    assert!(told.contains("was not moved"), "{told}");
    assert_eq!(bench.read("README.md"), "mine\n");
    assert_eq!(bench.pushed(), Some(bench.release.clone()));
    assert_eq!(bench.git(&["rev-parse", "main"]).trim(), bench.base);
    assert_eq!(bench.git(&["status", "--porcelain"]), " M README.md\n");
}

#[test]
fn somebody_who_goes_to_the_branch_during_the_push_gets_the_release() {
    let bench = Bench::new();
    bench.git(&["switch", "-q", "-c", "work"]);
    bench.during_the_push("git switch -q main");

    bench.advance().unwrap();

    assert_eq!(bench.git(&["rev-parse", "HEAD"]).trim(), bench.release);
    assert_eq!(bench.git(&["symbolic-ref", "HEAD"]), "refs/heads/main\n");
    assert_eq!(bench.git(&["status", "--porcelain"]), "");
    assert_eq!(bench.read("README.md"), "fixed\n");
}

#[test]
fn the_folders_that_git_lists_are_read_with_their_branches() {
    let listed = "worktree /srv/a b\nHEAD 11\nbranch refs/heads/main\n\n\
        worktree /srv/c\nHEAD 22\ndetached\n\nworktree /srv/bare.git\nbare\n\n\
        worktree /srv/d\nHEAD 11\nbranch refs/heads/main2\nlocked away\n\n";
    let folders = checkouts(listed);
    assert_eq!(folders.len(), 4);
    let main = with_branch(folders, "refs/heads/main");
    assert_eq!(main, [PathBuf::from("/srv/a b")]);

    let changes = ":100644 100644 1 2 M\x00160000 a\0:160000 160000 1 2 M\0sub\0\
        :000000 160000 0 2 A\0new sub\0:160000 000000 1 0 D\0old\0";
    assert_eq!(links(changes), ["sub", "new sub", "old"]);
    assert!(links("").is_empty());
}

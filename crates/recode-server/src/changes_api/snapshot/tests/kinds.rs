//! Projects in which Git has less than all files, or changes them on the way in and out.

use super::*;

/// `git` with its output, for a person of no name.
fn git(dir: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let mut git = std::process::Command::new("git");
    let ran = git.args(who).args(args).current_dir(dir).output().unwrap();
    let error = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "git {args:?}: {error}");
    String::from_utf8(ran.stdout).unwrap()
}

/// A repository with two commits to clone from, and folders `docs` and `src/deep`.
fn origin(dir: &Path) -> String {
    let origin = dir.join("origin");
    std::fs::create_dir_all(origin.join("src/deep")).unwrap();
    std::fs::create_dir(origin.join("docs")).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    git(
        &origin,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    for text in ["zero\n", "one\n"] {
        for name in ["top", "docs/file", "src/file", "src/deep/file"] {
            write(&origin.join(name), &format!("{name} {text}"));
        }
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-q", "-m", text]);
    }
    format!("file://{}", origin.display())
}

/// Save `project`, edit `files`, go back, and take that back.
async fn there_and_back(dir: &Path, project: &Path, files: &[&str]) {
    let store = Store::open(&dir.join("data"), project).await.unwrap();
    let was: Vec<String> = files.iter().map(|name| read(&project.join(name))).collect();
    let before = git(project, &["status", "--porcelain"]);
    let saved = save(&store, &[]).await.unwrap();
    for name in files {
        write(&project.join(name), "two\n");
    }
    let back = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    assert_eq!((back.written(), back.removed()), (files.len(), 0));
    unchanged(&store, &back).unwrap();
    go(&store, &back).await.unwrap();
    for (name, was) in files.iter().zip(&was) {
        assert_eq!(&read(&project.join(name)), was, "{name}");
    }
    assert_eq!(git(project, &["status", "--porcelain"]), before);

    let copy = &back.before;
    let undo = plan(&store, &copy.tree, &copy.modes, Some(&saved.tree));
    go(&store, &undo.await.unwrap()).await.unwrap();
    for name in files {
        assert_eq!(read(&project.join(name)), "two\n", "{name}");
    }
}

#[tokio::test]
async fn a_partial_clone_goes_back_without_fetching() {
    for filter in ["blob:none", "tree:0"] {
        let dir = tempfile::tempdir().unwrap();
        let from = origin(dir.path());
        let project = dir.path().join("project");
        let clone = ["clone", "-q", "--filter", filter, &from, "project"];
        git(dir.path(), &clone);
        let missing = git(
            &project,
            &["rev-list", "--objects", "--all", "--missing=print"],
        );
        assert!(missing.contains('?'), "{filter} leaves something out");
        // From here on there is nothing to fetch from.
        std::fs::rename(dir.path().join("origin"), dir.path().join("gone")).unwrap();
        there_and_back(dir.path(), &project, &["top", "src/deep/file"]).await;
    }
}

/// Only `docs` is checked out, and Git has not even fetched what is in the others.
#[tokio::test]
async fn a_sparse_checkout_of_a_partial_clone_goes_back() {
    for filter in ["blob:none", "tree:0"] {
        for index in ["--no-sparse-index", "--sparse-index"] {
            let dir = tempfile::tempdir().unwrap();
            let from = origin(dir.path());
            let project = dir.path().join("project");
            let clone = [
                "clone", "-q", "--sparse", "--filter", filter, &from, "project",
            ];
            git(dir.path(), &clone);
            git(&project, &["sparse-checkout", "set", index, "docs"]);
            assert!(!project.join("src").exists());
            std::fs::rename(dir.path().join("origin"), dir.path().join("gone")).unwrap();
            there_and_back(dir.path(), &project, &["top", "docs/file"]).await;
            assert!(!project.join("src").exists(), "{filter} {index}");
        }
    }
}

/// Bytes are kept, whatever Git would make of line ends and encodings.
#[tokio::test]
async fn files_that_git_converts_come_back_byte_for_byte() {
    let rules = "*.auto text=auto\n*.crlf text eol=crlf\n*.lf text eol=lf\n*.wide working-tree-encoding=UTF-16LE eol=crlf text\n";
    let files: [(&str, &[u8]); 8] = [
        ("unix.auto", b"one\ntwo\n"),
        ("windows.auto", b"one\r\ntwo\r\n"),
        ("mixed.auto", b"one\r\ntwo\n"),
        ("binary.auto", b"one\r\n\0two\n"),
        ("unix.crlf", b"one\ntwo\n"),
        ("windows.lf", b"one\r\ntwo\r\n"),
        ("text.wide", b"o\0\r\0\n\0"),
        ("plain", b"one\r\ntwo\n"),
    ];
    for (name, value) in [
        ("core.autocrlf", "true"),
        ("core.autocrlf", "input"),
        ("core.eol", "crlf"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (project, store) = project_with(dir.path(), &[(".gitattributes", rules)]).await;
        git(&project, &["config", name, value]);
        for (file, bytes) in files {
            std::fs::write(project.join(file), bytes).unwrap();
        }
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-q", "-m", "one"]);
        let saved = save(&store, &[]).await.unwrap();
        for (file, _) in files {
            std::fs::write(project.join(file), b"t\0w\0o\0\r\0\n\0").unwrap();
        }
        let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
        unchanged(&store, &plan).unwrap();
        go(&store, &plan).await.unwrap();
        for (file, bytes) in files {
            let there = std::fs::read(project.join(file)).unwrap();
            assert_eq!(there, bytes, "{file} with {name}={value}");
        }
    }
}

/// In a process of its own for each umask, because a process has only one.
#[tokio::test]
async fn the_umask_decides_nothing_about_files_and_folders_that_come_back() {
    const CHILD: &str = "RECODE_TEST_UMASK";
    if std::env::var_os(CHILD).is_none() {
        let test = format!(
            "{}::the_umask_decides_nothing_about_files_and_folders_that_come_back",
            module_path!()
        );
        let (_, test) = test.split_once("::").unwrap();
        for umask in ["002", "022", "077"] {
            let run = std::process::Command::new("sh")
                .args(["-c", "umask \"$0\" && exec \"$@\"", umask])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", test])
                .env(CHILD, umask)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(said.contains("1 passed"), "umask {umask}: {said}");
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[]).await;
    let given = [
        ("open", 0o775, 0o664),
        ("usual", 0o755, 0o644),
        ("private", 0o700, 0o600),
    ];
    for (folder, bits, of_file) in given {
        std::fs::create_dir(project.join(folder)).unwrap();
        write(&project.join(folder).join("file"), "one\n");
        set_mode(&project.join(folder).join("file"), of_file);
        set_mode(&project.join(folder), bits);
    }
    let saved = save(&store, &[]).await.unwrap();
    for (folder, ..) in given {
        std::fs::remove_dir_all(project.join(folder)).unwrap();
    }
    let plan = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    go(&store, &plan).await.unwrap();
    for (folder, bits, of_file) in given {
        assert_eq!(mode(&project.join(folder)), bits, "{folder}");
        assert_eq!(
            mode(&project.join(folder).join("file")),
            of_file,
            "{folder}/file"
        );
    }
    assert_eq!(
        mode(store.file("").as_path()),
        0o700,
        "only the person can open the copies"
    );
}

/// Only where `Readme` and `README` are the same file: then going back gives it the other name.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_file_with_two_spellings_goes_back_and_forth() {
    let dir = tempfile::tempdir().unwrap();
    let (project, store) = project_with(dir.path(), &[("Readme", "one\n")]).await;
    std::fs::create_dir(project.join("Folder")).unwrap();
    write(&project.join("Folder/file"), "one\n");
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-q", "-m", "one"]);
    let saved = save(&store, &[]).await.unwrap();
    for (from, to) in [("Readme", "README"), ("Folder", "FOLDER")] {
        git(&project, &["mv", from, "between"]);
        git(&project, &["mv", "between", to]);
    }
    let files = ["README", "FOLDER/file"].map(|name| project.join(name));
    files.iter().for_each(|file| write(file, "two\n"));

    let back = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    assert_eq!((back.written(), back.removed(), back.left_alone), (2, 0, 0));
    go(&store, &back).await.unwrap();
    let is_back = || {
        assert_eq!(files.each_ref().map(|file| read(file)), ["one\n", "one\n"]);
        assert_eq!(names(&project), [".git", "Folder", "Readme", "locked"]);
    };
    is_back();
    let copy = &back.before;
    let undo = plan(&store, &copy.tree, &copy.modes, Some(&saved.tree));
    let undo = undo.await.unwrap();

    // Also when it stops at the last file, or at the last name, and has to put them back.
    for last in [Moment::Writing, Moment::Naming] {
        act(move |moment, path| match path.to_str() {
            Some("README") if moment == last => Err(std::io::ErrorKind::StorageFull.into()),
            _ => Ok(()),
        });
        let error = go(&store, &undo).await.unwrap_err();
        assert!(matches!(error, SnapshotError::PutBack(_)), "{error}");
        is_back();
    }
    act(|_, _| Ok(()));
    go(&store, &undo).await.unwrap();
    assert_eq!(files.each_ref().map(|file| read(file)), ["two\n", "two\n"]);
    assert_eq!(names(&project), [".git", "FOLDER", "README", "locked"]);
}

/// Without a repository each file is held by the name that its folder lists.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_file_gets_the_spelling_back_that_it_had() {
    let (one, two) = ("caf\u{e9}", "cafe\u{301}");
    for (was, is) in [("Readme", "README"), (one, two), (two, one)] {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        write(&project.join(was), "one\n");
        set_mode(&project.join(was), 0o600);
        let store = Store::open_plain(&dir.path().join("data"), &project, None).await;
        let store = store.unwrap();
        let saved = save(&store, &[]).await.unwrap();
        std::fs::rename(project.join(was), project.join(is)).unwrap();
        for (text, bits) in [("one\n", 0o600), ("one\n", 0o644), ("two\n", 0o644)] {
            write(&project.join(is), text);
            set_mode(&project.join(is), bits);
            let back = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
            assert_eq!((back.written(), back.removed(), back.left_alone), (1, 0, 0));
            let mut paths: Vec<&Path> = back.paths().collect();
            paths.sort_unstable();
            let mut both = [Path::new(is), Path::new(was)];
            both.sort_unstable();
            assert_eq!(paths, both);
            go(&store, &back).await.unwrap();
            assert_eq!(names(&project), [was]);
            let file = project.join(was);
            assert_eq!((read(&file).as_str(), mode(&file)), ("one\n", 0o600));

            let copy = &back.before;
            let undo = plan(&store, &copy.tree, &copy.modes, Some(&saved.tree));
            go(&store, &undo.await.unwrap()).await.unwrap();
            assert_eq!(names(&project), [is]);
            let file = project.join(is);
            assert_eq!((read(&file).as_str(), mode(&file)), (text, bits));
        }
    }
}

/// A hard link has the number of the file as well, and is a file of its own.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_hard_link_of_a_file_with_two_spellings_stays() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    write(&project.join("Readme"), "one\n");
    let store = Store::open_plain(&dir.path().join("data"), &project, None).await;
    let store = store.unwrap();
    let saved = save(&store, &[]).await.unwrap();
    std::fs::rename(project.join("Readme"), project.join("README")).unwrap();
    write(&project.join("README"), "two\n");
    for link in ["A", "Z"] {
        std::fs::hard_link(project.join("README"), project.join(link)).unwrap();
    }

    let back = plan(&store, &saved.tree, &saved.modes, None).await.unwrap();
    assert_eq!((back.written(), back.removed(), back.left_alone), (1, 0, 2));
    let paths: std::collections::BTreeSet<&Path> = back.paths().collect();
    assert_eq!(paths, ["README", "Readme"].map(Path::new).into());
    go(&store, &back).await.unwrap();
    let texts = || ["A", "README", "Z"].map(|name| read(&project.join(name)));
    assert_eq!(names(&project), ["A", "Readme", "Z"]);
    assert_eq!(texts(), ["two\n", "one\n", "two\n"]);

    let copy = &back.before;
    let undo = plan(&store, &copy.tree, &copy.modes, Some(&saved.tree));
    go(&store, &undo.await.unwrap()).await.unwrap();
    assert_eq!(names(&project), ["A", "README", "Z"]);
    assert_eq!(texts(), ["two\n", "two\n", "two\n"]);
}

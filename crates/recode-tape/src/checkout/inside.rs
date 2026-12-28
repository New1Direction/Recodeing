//! Git repositories inside a checkout.
//!
//! Git takes only a link to one, with a warning and without an error, so a commit of the checkout does not have its
//! files. Once the checkout is removed they are nowhere.
//!
//! A submodule is one too. What it has can be fetched again, unless somebody worked in it.
//!
//! # Limits
//!
//! - One in a folder that Git ignores is not looked for: what Git ignores counts as no work.

use super::{Checkout, CheckoutError, CommitError, git_at_top};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;

/// Project-anchored [`refuse_inner_work`] that never trusts `<worktree>/.git` or
/// `<worktree>/<submodule>/.git`.
pub(super) fn refuse_inner_work_in(checkout: &Checkout) -> Result<(), CommitError> {
    let unknown = |why: CheckoutError| {
        CommitError::Git(format!("Git cannot tell what is uncommitted: {why}"))
    };
    let inner = repositories_in_checkout(checkout).map_err(unknown)?;
    let submodules = submodules_of_checkout(checkout);
    let (submodules, others): (Vec<_>, Vec<_>) = inner
        .into_iter()
        .partition(|path| submodules.contains_key(path));
    if !others.is_empty() {
        return Err(CommitError::Repository {
            folder: checkout.work_tree_path().to_path_buf(),
            names: quoted(&others),
        });
    }
    let mut worked_in = Vec::new();
    let mut sub_map = submodules_of_checkout(checkout);
    for path in submodules {
        let Some(name) = sub_map.remove(&path) else {
            worked_in.push(path);
            continue;
        };
        let resolved = checkout
            .resolve_submodule(&name, Path::new(&path))
            .map_err(unknown)?;
        match resolved {
            Some(sub_checkout) => {
                if !can_be_fetched_in(&sub_checkout).map_err(unknown)? {
                    worked_in.push(path);
                }
            }
            // Submodule git dir not found on the project side: treat conservatively as unverified.
            None => worked_in.push(path),
        }
    }
    if worked_in.is_empty() {
        return Ok(());
    }
    Err(CommitError::Submodule {
        folder: checkout.work_tree_path().to_path_buf(),
        names: quoted(&worked_in),
    })
}

/// Project-anchored [`clean_submodules`] using module Git directories from `<admin_dir>/modules/`
/// or `<common_dir>/modules/`.
pub(super) fn clean_submodules_in(checkout: &Checkout) -> Result<(), CheckoutError> {
    let submodules = submodules_of_checkout(checkout);
    for path in repositories_in_checkout(checkout)? {
        let Some(name) = submodules.get(&path) else {
            continue;
        };
        let Some(sub_checkout) = checkout.resolve_submodule(name, Path::new(&path))? else {
            continue;
        };
        sub_checkout.git(&["reset", "-q", "--hard"])?;
        sub_checkout.git(&["clean", "-q", "-ffd"])?;
        clean_submodules_in(&sub_checkout)?;
    }
    Ok(())
}

fn repositories_in_checkout(checkout: &Checkout) -> Result<Vec<String>, CheckoutError> {
    let mut candidates = BTreeSet::new();
    let known = checkout.git(&["ls-files", "--stage", "-z"])?;
    for (about, path) in known.split('\0').filter_map(|entry| entry.split_once('\t')) {
        if about.starts_with("160000") {
            candidates.insert(path.to_owned());
        }
        for parent in Path::new(path).ancestors().skip(1) {
            if parent.as_os_str().is_empty() || !candidates.insert(parent.display().to_string()) {
                break;
            }
        }
    }
    let status = ["status", "--porcelain=v2", "-z", "--untracked-files=all"];
    let unknown = checkout.git(&status)?;
    let unknown = unknown
        .split('\0')
        .filter_map(|line| line.strip_prefix("? "));
    candidates.extend(unknown.filter_map(|path| path.strip_suffix('/').map(str::to_owned)));
    candidates.retain(|name| is_repository_in(checkout, Path::new(name)));
    Ok(candidates.into_iter().collect())
}

/// Detects an embedded `.git` directory or `gitdir:` pointer file structurally via open descriptors
/// without executing `git` on untrusted repository config.
fn is_repository_in(checkout: &Checkout, rel: &Path) -> bool {
    let Ok(dir) = checkout.work_tree_pin().open_dir_rel(rel) else {
        return false;
    };
    if let Ok(dot_git) = dir.open_child_dir(OsStr::new(".git")) {
        return dot_git.open_file(Path::new("HEAD")).is_ok();
    }
    if let Ok(raw) = dir.read_file_bounded(Path::new(".git"), 8 * 1024) {
        return std::str::from_utf8(&raw)
            .ok()
            .and_then(|s| s.lines().next())
            .is_some_and(|line| line.starts_with("gitdir:"));
    }
    false
}

fn can_be_fetched_in(submodule: &Checkout) -> Result<bool, CheckoutError> {
    let status = [
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--ignore-submodules=none",
    ];
    if !submodule.git(&status)?.trim().is_empty() {
        return Ok(false);
    }
    let own = [
        "rev-list",
        "--count",
        "--ignore-missing",
        "HEAD",
        "--all",
        "--not",
        "--remotes",
        "--tags",
        "FETCH_HEAD",
    ];
    Ok(submodule.git(&own)?.trim() == "0")
}

/// Maps `submodule_path -> submodule_name` from a verified regular `.gitmodules` file.
fn submodules_of_checkout(checkout: &Checkout) -> BTreeMap<String, String> {
    if checkout.open_work_file(Path::new(".gitmodules")).is_err() {
        return BTreeMap::new();
    }
    let names = ["config", "--file", ".gitmodules", "-z", "--get-regexp"];
    let listed = checkout.git(&[&names[..], &[r"^submodule\..*\.path$"]].concat());
    let listed = listed.unwrap_or_default();
    let mut out = BTreeMap::new();
    for entry in listed.split('\0') {
        let Some((key, path)) = entry.split_once('\n') else {
            continue;
        };
        let Some(name) = key
            .strip_prefix("submodule.")
            .and_then(|rest| rest.strip_suffix(".path"))
        else {
            continue;
        };
        if !path.is_empty() && !name.is_empty() {
            out.insert(path.to_owned(), name.to_owned());
        }
    }
    out
}

/// Refuses a checkout with work that a commit of it would not have, because it is in a repository of its own.
///
/// # Errors
///
/// There is such work, or Git cannot tell.
pub fn refuse_inner_work(folder: &Path) -> Result<(), CommitError> {
    let unknown = |why| CommitError::Git(format!("Git cannot tell what is uncommitted: {why}"));
    let inner = repositories_in(folder).map_err(unknown)?;
    let submodules = submodules_of(folder);
    let (submodules, others): (Vec<_>, Vec<_>) = inner
        .into_iter()
        .partition(|name| submodules.contains(name));
    if !others.is_empty() {
        return Err(CommitError::Repository {
            folder: folder.to_path_buf(),
            names: quoted(&others),
        });
    }
    let mut worked_in = Vec::new();
    for name in submodules {
        if !can_be_fetched(&folder.join(&name)).map_err(unknown)? {
            worked_in.push(name);
        }
    }
    if worked_in.is_empty() {
        return Ok(());
    }
    Err(CommitError::Submodule {
        folder: folder.to_path_buf(),
        names: quoted(&worked_in),
    })
}

/// Discards what is uncommitted in the submodules of `folder` and in those inside them. What Git ignores stays, and so
/// does every commit.
///
/// # Errors
///
/// Git refuses.
pub fn clean_submodules(folder: &Path) -> Result<(), String> {
    let submodules = submodules_of(folder);
    // Not `git submodule foreach`: it ends with an error where a commit has a link that `.gitmodules` does not name.
    for name in repositories_in(folder)? {
        if !submodules.contains(&name) {
            continue;
        }
        let submodule = folder.join(name);
        git_at_top(&submodule, &["reset", "-q", "--hard"])?;
        git_at_top(&submodule, &["clean", "-q", "-ffd"])?;
        clean_submodules(&submodule)?;
    }
    Ok(())
}

fn quoted(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    quoted.join(", ")
}

/// The folders in `folder` with a repository of their own. A submodule that was never fetched has none.
fn repositories_in(folder: &Path) -> Result<Vec<String>, String> {
    let mut candidates = BTreeSet::new();
    let known = git_at_top(folder, &["ls-files", "--stage", "-z"])?;
    for (about, path) in known.split('\0').filter_map(|entry| entry.split_once('\t')) {
        if about.starts_with("160000") {
            candidates.insert(path.to_owned());
        }
        // `git init` can also have run in a folder whose files Git already had.
        for parent in Path::new(path).ancestors().skip(1) {
            if parent.as_os_str().is_empty() || !candidates.insert(parent.display().to_string()) {
                break;
            }
        }
    }
    let status = ["status", "--porcelain=v2", "-z", "--untracked-files=all"];
    let unknown = git_at_top(folder, &status)?;
    let unknown = unknown
        .split('\0')
        .filter_map(|line| line.strip_prefix("? "));
    // Git names every new file, and a folder only when it does not look inside.
    candidates.extend(unknown.filter_map(|path| path.strip_suffix('/').map(str::to_owned)));
    candidates.retain(|name| is_repository(&folder.join(name)));
    Ok(candidates.into_iter().collect())
}

fn is_repository(folder: &Path) -> bool {
    folder.join(".git").symlink_metadata().is_ok()
        && git_at_top(folder, &["rev-parse", "--git-dir"]).is_ok()
}

/// Whether everything in a submodule is as its remote has it.
fn can_be_fetched(submodule: &Path) -> Result<bool, String> {
    let status = [
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--ignore-submodules=none",
    ];
    if !git_at_top(submodule, &status)?.trim().is_empty() {
        return Ok(false);
    }
    // `FETCH_HEAD` is where a commit is that was fetched on its own. Most have none.
    let own = [
        "rev-list",
        "--count",
        "--ignore-missing",
        "HEAD",
        "--all",
        "--not",
        "--remotes",
        "--tags",
        "FETCH_HEAD",
    ];
    Ok(git_at_top(submodule, &own)?.trim() == "0")
}

/// The folders that `.gitmodules` names.
fn submodules_of(folder: &Path) -> BTreeSet<String> {
    let names = ["config", "--file", ".gitmodules", "-z", "--get-regexp"];
    // Without the file, or with one that Git cannot read, there are none.
    let listed = git_at_top(folder, &[&names[..], &[r"^submodule\..*\.path$"]].concat());
    let listed = listed.unwrap_or_default();
    let paths = listed
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'));
    paths.map(|(_, path)| path.to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::super::git;
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn run(folder: &Path, args: &[&str]) -> String {
        let settings = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "protocol.file.allow=always",
        ];
        git(folder, &[&settings[..], args].concat()).unwrap()
    }

    fn commit(folder: &Path, file: &str) {
        fs::write(folder.join(file), "work\n").unwrap();
        run(folder, &["add", "-A"]);
        run(folder, &["commit", "-q", "--no-gpg-sign", "-m", file]);
    }

    fn repository(folder: PathBuf) -> PathBuf {
        fs::create_dir_all(&folder).unwrap();
        run(&folder, &["init", "-q"]);
        commit(&folder, "first.txt");
        folder
    }

    fn code_of(folder: &Path) -> Option<(&'static str, String)> {
        let refused = refuse_inner_work(folder).err()?;
        Some((recode_core::Coded::code(&refused), refused.to_string()))
    }

    #[test]
    fn a_repository_inside_is_found_new_committed_or_begun_around_known_files() {
        let temp = tempfile::tempdir().unwrap();
        let folder = repository(temp.path().join("checkout"));
        fs::create_dir(folder.join("known")).unwrap();
        commit(&folder, "known/a.txt");
        assert_eq!(code_of(&folder), None);

        repository(folder.join("deep/site"));
        let (code, said) = code_of(&folder).expect("a new one");
        assert_eq!(code, "own_repository");
        assert!(said.contains("`deep/site`"), "{said}");
        commit(&folder, "b.txt");
        assert!(
            code_of(&folder).is_some(),
            "one that was committed as a link"
        );

        fs::remove_dir_all(folder.join("deep/site/.git")).unwrap();
        assert_eq!(code_of(&folder), None);
        run(&folder.join("known"), &["init", "-q"]);
        let (_, said) = code_of(&folder).expect("one around known files");
        assert!(said.contains("`known`"), "{said}");
    }

    #[test]
    fn a_submodule_is_no_reason_to_refuse_until_somebody_works_in_it() {
        let temp = tempfile::tempdir().unwrap();
        let library = repository(temp.path().join("library"));
        let project = repository(temp.path().join("project"));
        let address = library.display().to_string();
        run(&project, &["submodule", "--quiet", "add", &address, "lib"]);
        commit(&project, "b.txt");
        assert_eq!(code_of(&project), None);

        let checkout = temp.path().join("checkout");
        let folder = checkout.display().to_string();
        run(&project, &["worktree", "add", "-q", "-b", "work", &folder]);
        assert_eq!(code_of(&checkout), None, "not fetched");
        run(&checkout, &["submodule", "--quiet", "update", "--init"]);
        assert_eq!(code_of(&checkout), None, "fetched");

        fs::write(checkout.join("lib/new.txt"), "work\n").unwrap();
        let (code, said) = code_of(&checkout).expect("a new file");
        assert_eq!(code, "submodule_work");
        assert!(said.contains("`lib`"), "{said}");

        // What a build leaves there goes with the rest that is uncommitted.
        fs::write(checkout.join("lib/first.txt"), "built\n").unwrap();
        clean_submodules(&checkout).unwrap();
        assert_eq!(code_of(&checkout), None);
        let first = fs::read_to_string(checkout.join("lib/first.txt"));
        assert_eq!(first.unwrap(), "work\n");
        fs::write(checkout.join("lib/new.txt"), "work\n").unwrap();
        commit(&checkout.join("lib"), "new.txt");
        commit(&checkout, "c.txt");
        clean_submodules(&checkout).unwrap();
        assert!(code_of(&checkout).is_some(), "a commit of its own");

        repository(checkout.join("link"));
        run(&checkout, &["add", "link"]);
        assert_eq!(clean_submodules(&checkout), Ok(()), "a link beside it");
    }
}

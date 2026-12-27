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

use super::{CommitError, git};
use std::collections::BTreeSet;
use std::path::Path;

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
        git(&submodule, &["reset", "-q", "--hard"])?;
        git(&submodule, &["clean", "-q", "-ffd"])?;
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
    let known = git(folder, &["ls-files", "--stage", "-z"])?;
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
    let unknown = git(folder, &status)?;
    let unknown = unknown
        .split('\0')
        .filter_map(|line| line.strip_prefix("? "));
    // Git names every new file, and a folder only when it does not look inside.
    candidates.extend(unknown.filter_map(|path| path.strip_suffix('/').map(str::to_owned)));
    candidates.retain(|name| is_repository(&folder.join(name)));
    Ok(candidates.into_iter().collect())
}

fn is_repository(folder: &Path) -> bool {
    // Named, because Git would otherwise go on to the repository around it.
    folder.join(".git").symlink_metadata().is_ok()
        && git(folder, &["--git-dir", ".git", "rev-parse", "--git-dir"]).is_ok()
}

/// Whether everything in a submodule is as its remote has it.
fn can_be_fetched(submodule: &Path) -> Result<bool, String> {
    let status = [
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--ignore-submodules=none",
    ];
    if !git(submodule, &status)?.trim().is_empty() {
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
    Ok(git(submodule, &own)?.trim() == "0")
}

/// The folders that `.gitmodules` names.
fn submodules_of(folder: &Path) -> BTreeSet<String> {
    let names = ["config", "--file", ".gitmodules", "-z", "--get-regexp"];
    // Without the file, or with one that Git cannot read, there are none.
    let listed = git(folder, &[&names[..], &[r"^submodule\..*\.path$"]].concat());
    let listed = listed.unwrap_or_default();
    let paths = listed
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'));
    paths.map(|(_, path)| path.to_owned()).collect()
}

#[cfg(test)]
mod tests {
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

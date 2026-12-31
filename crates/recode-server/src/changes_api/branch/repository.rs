//! A repository of its own for the folder that branches are copied from.
//!
//! It has the project's history up to the commit that was checked out, read from the project's own objects, on a branch
//! of its own, [`BRANCH`]. What an agent commits there stays there. Nothing else comes along from the project's
//! repository: no settings, no hooks, no other branches and no addresses that something could be sent to.
//!
//! Git writes down of each file when it was changed, so that it need not read the file again. A copy of the folder keeps
//! those times but has other file numbers, so Git is told to go by the times alone.
//!
//! # Limits
//!
//! - What was staged is not known: every change counts as one that is not.
//! - A project in a subfolder of its repository has one commit there, of that subfolder and without a history.
//! - When the project's Git has deleted the commit meanwhile, the repository begins without one. When it deletes it later,
//!   Git does not work in the folder any more.
//! - A submodule is an empty folder. Settings in the project's own repository that change how files look to Git, such as
//!   one for line ends, do not come along, and neither does which files a sparse checkout leaves out.

use super::super::snapshot::{
    SnapshotError, ask_new, ask_project, files, first_line, git_path, paths, quoted,
};
use std::fs;
use std::io::Write as _;
use std::path::Path;

/// What the branch is called.
const BRANCH: &str = "refs/heads/recode/fork";
const SETTINGS: &str = "[core]\n\tcheckStat = minimal\n\ttrustctime = false\n";
/// What Git calls a submodule in a list of files.
const SUBMODULE: &[u8] = b"160000 ";

/// Make a repository in `folder`, which has the files of `project` as they were when `commit` was checked out.
pub(super) async fn make(
    project: &Path,
    commit: Option<&str>,
    folder: &Path,
) -> Result<(), SnapshotError> {
    let asked = |args: &'static [&'static str]| async move {
        let said = ask_project(project, args, Vec::new()).await;
        said.map(|said| first_line(&said))
    };
    // The objects can only be shared in the same format. Older Git knows one format.
    let format = asked(&["rev-parse", "--show-object-format"]).await;
    let format = format.ok().filter(|format| format != "sha1");
    let format = format.map(|format| format!("--object-format={format}"));
    let mut init = vec!["init", "--quiet", "--template="];
    init.extend(format.as_deref());
    ask_new(folder, &init, Vec::new()).await?;
    ask_new(folder, &["symbolic-ref", "HEAD", BRANCH], Vec::new()).await?;

    let own = folder.join(".git");
    let objects = git_path(project, "objects").await?;
    let objects = objects.canonicalize().map_err(files)?;
    let mut borrowed = quoted(&objects).into_encoded_bytes();
    borrowed.push(b'\n');
    fs::create_dir_all(own.join("objects/info")).map_err(files)?;
    fs::write(own.join("objects/info/alternates"), borrowed).map_err(files)?;
    let settings = fs::OpenOptions::new().append(true).open(own.join("config"));
    let settings = settings.and_then(|mut file| file.write_all(SETTINGS.as_bytes()));
    settings.map_err(files)?;
    // What the person has Git pass over in this project alone, and where a history that was not fetched whole ends.
    fs::create_dir_all(own.join("info")).map_err(files)?;
    for name in ["info/exclude", "shallow"] {
        let theirs = git_path(project, name).await?;
        if theirs.is_file() {
            fs::copy(theirs, own.join(name)).map_err(files)?;
        }
    }

    let Some(commit) = commit else { return Ok(()) };
    let is_there = ["cat-file", "-e", &format!("{commit}^{{commit}}")];
    if ask_new(folder, &is_there, Vec::new()).await.is_err() {
        return Ok(());
    }
    let above = asked(&["rev-parse", "--show-prefix"]).await?;
    let tip = match above.is_empty() {
        true => commit.to_owned(),
        false => {
            let part = format!("{commit}:{}", above.trim_end_matches('/'));
            // The folder may not have been in that commit.
            let Ok(tree) = ask_new(folder, &["rev-parse", "--verify", &part], Vec::new()).await
            else {
                return Ok(());
            };
            let said = format!("The files of this folder in {commit}\n").into_bytes();
            let made = ask_new(folder, &["commit-tree", &first_line(&tree)], said).await?;
            first_line(&made)
        }
    };
    ask_new(folder, &["update-ref", BRANCH, &tip], Vec::new()).await?;
    ask_new(folder, &["read-tree", &tip], Vec::new()).await?;
    let listed = ask_new(folder, &["ls-files", "-z", "--stage"], Vec::new()).await?;
    let submodules = listed.split(|byte| *byte == 0);
    let submodules = submodules.filter(|line| line.starts_with(SUBMODULE));
    let submodules = submodules.filter_map(|line| line.splitn(2, |byte| *byte == b'\t').nth(1));
    for submodule in submodules.flat_map(paths) {
        // Without the folder Git would take it for deleted. Something else can have its place.
        let _ = fs::create_dir_all(folder.join(submodule));
    }
    let look = ["update-index", "-q", "--refresh"];
    ask_new(folder, &look, Vec::new()).await.map(|_| ())
}

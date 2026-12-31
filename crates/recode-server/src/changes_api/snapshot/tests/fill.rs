//! Writing the files of a tree into an empty folder.

use super::*;
use crate::changes_api::moment::{Was, write_out};

/// The id under which the store has `text`, or with `mktree` a folder that is listed in it.
async fn stored(store: &Store, how: &[&str], text: &str) -> String {
    let said = store.git_with(how, text.into()).await.unwrap();
    String::from_utf8(said).unwrap().trim().to_owned()
}

#[tokio::test]
async fn no_file_is_written_through_a_link_with_the_name_of_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (_, store) = project_with(dir.path(), &[]).await;
    let [outside, into] = ["outside", "into"].map(|name| dir.path().join(name));
    std::fs::create_dir(&outside).unwrap();
    std::fs::create_dir(&into).unwrap();
    // Where upper and lower case are the same, `A` leads out of the folder and `a/x.txt` with it.
    let file = ["hash-object", "-w", "--stdin"];
    let text = stored(&store, &file, "text\n").await;
    let link = stored(&store, &file, outside.to_str().unwrap()).await;
    let list = format!("100644 blob {text}\tx.txt\n");
    let folder = stored(&store, &["mktree"], &list).await;
    let list = format!("120000 blob {link}\tA\n040000 tree {folder}\ta\n");
    let was = Was {
        tree: stored(&store, &["mktree"], &list).await,
        modes: Modes::default(),
        missing: Vec::new(),
    };
    let written = write_out(&store, was, &into).await;
    assert_eq!(names(&outside), [""; 0]);
    match written {
        Err(error) => {
            assert!(error.to_string().contains("has the place of"), "{error}");
            assert_eq!(names(&into), [""; 0], "nothing stays");
        }
        Ok(()) => assert_eq!(names(&into), ["A", "a"]),
    }
}

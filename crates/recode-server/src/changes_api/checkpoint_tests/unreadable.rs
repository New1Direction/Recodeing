//! What the answers and the list say about files that cannot be read.

use super::Project;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

impl Project {
    fn close(&self, name: &str) {
        let nobody = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(self.root().join(name), nobody).unwrap();
    }
}

#[tokio::test]
async fn a_file_that_cannot_be_read_is_named_in_the_list_and_in_the_answer() {
    let project = Project::open().await;
    let saved = project.checkpoint("good").await;
    project.write("db.lock", "x");
    project.close("db.lock");
    project.write("a.txt", "a2\n");
    project.checkpoint("beside a closed file").await;
    let named = json!({ "count": 1, "names": ["db.lock"] });
    let list = project.view().await["checkpoints"].clone();
    assert_eq!(list[0]["unreadable"], named, "{list}");
    assert_eq!(list[0]["left_out"], 0, "{list}");

    let after = project.rewind(&saved).await;
    assert_eq!(after["rewind"]["unreadable"], named, "{after}");
    assert_eq!(after["rewind"]["not_in_checkpoint"], 0, "{after}");
    assert_eq!(project.read("a.txt").unwrap(), "a1\n");
}

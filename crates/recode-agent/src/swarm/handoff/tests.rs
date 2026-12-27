//! Plans made from, and applied to, folders in a temporary directory.

use super::{HandoffError, Plan, plan};
use crate::swarm::progress;
use std::fs;
use std::path::PathBuf;

mod applying;
mod check;
mod context;
mod planning;

struct Fixture {
    temp: tempfile::TempDir,
    workspace: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new(check: Option<bool>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("swarm");
        let project = temp.path().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&project).unwrap();
        fs::create_dir(workspace.join("base")).unwrap();
        fs::create_dir(workspace.join("work")).unwrap();
        let mut writer = progress::Writer::create(&workspace).unwrap();
        writer
            .record(progress::Phase::Build, progress::Status::Started)
            .unwrap();
        writer
            .record(progress::Phase::Build, progress::Status::Finished)
            .unwrap();
        if let Some(passed) = check {
            writer
                .record(progress::Phase::Check, progress::Status::Started)
                .unwrap();
            writer
                .record(
                    progress::Phase::Check,
                    if passed {
                        progress::Status::Finished
                    } else {
                        progress::Status::Failed
                    },
                )
                .unwrap();
        }
        writer
            .record(progress::Phase::Review, progress::Status::Started)
            .unwrap();
        writer
            .record(progress::Phase::Review, progress::Status::Finished)
            .unwrap();
        writer
            .record(progress::Phase::Run, progress::Status::Complete)
            .unwrap();
        Self {
            temp,
            workspace,
            project,
        }
    }
    fn put(&self, directory: &str, name: &str, text: &str) {
        let root = match directory {
            "project" => self.project.clone(),
            other => self.workspace.join(other),
        };
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn plan(&self) -> Result<Plan, HandoffError> {
        plan(&self.workspace, &self.project, self.temp.path(), None)
    }
}

fn checked_fixture() -> Fixture {
    let f = Fixture::new(Some(true));
    f.put("base", "file.c", "old\n");
    f.put("project", "file.c", "old\n");
    f.put("work", "file.c", "checked\n");
    f.put("check-reference", "file.c", "checked\n");
    let role = serde_json::json!({
        "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
    });
    let summary = serde_json::json!({
        "format": "recode-swarm-summary@v2", "investigator": role,
        "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
        "check": {"is_error": false, "completed": true, "stale": false,
                  "snapshot_stage": "initial"}
    });
    fs::write(f.workspace.join("summary.json"), summary.to_string()).unwrap();
    f
}

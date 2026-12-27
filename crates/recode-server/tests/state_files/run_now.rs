//! Run now must refer to the project and the command the person reviewed.
use super::*;

const LIST: &str = "/api/automations";
const RUN: &str = "/api/automations/health/run";

fn write_check(place: &Place, command: &str) {
    let jobs = json!([{
        "id": "health", "name": "Health", "prompt": "", "command": command,
        "schedule_label": "Manual", "interval_minutes": 0, "enabled": false,
        "mode": "smart", "last_run_at_ms": 0, "last_status": "idle"
    }]);
    let dir = place.project.join(".recode");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("automations.json"), jobs.to_string()).unwrap();
}

async fn review(place: &Place) -> Value {
    let listed = place.ok(get(LIST)).await;
    json!({"run_revision": listed["automations"][0]["run_revision"]})
}

#[tokio::test]
async fn run_now_requires_the_command_and_project_on_the_reviewed_row() {
    let launcher = native_launcher();
    let place = Place::open_with(&launcher.path().join("test_jail")).await;
    write_check(&place, "echo original");
    let first = review(&place).await;
    let next = "echo current >> result.txt";
    write_check(&place, next);

    let other = Place::open().await;
    write_check(&other, next);
    let other_project = review(&other).await;
    for body in [
        first,
        other_project,
        json!({}),
        json!({"run_revision": null}),
    ] {
        let (status, answer) = place.call(post(RUN, body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "stale row accepted: {answer}");
        assert_eq!(answer["error"], "automation_changed");
        assert!(!place.project.join("result.txt").exists());
        let listed = place.ok(get(LIST)).await;
        assert_eq!(listed["automations"][0]["approved"], false);
        assert_eq!(listed["runs"], json!([]));
    }
    let current = review(&place).await;
    let ran = place.ok(post(RUN, current.clone())).await;
    assert_eq!(ran["run"]["status"], "ok", "{ran}");
    assert_eq!(
        fs::read_to_string(place.project.join("result.txt")).unwrap(),
        "current\n"
    );
    let listed = place.ok(get(LIST)).await;
    assert_eq!(listed["automations"][0]["approved"], true);
    assert_eq!(listed["runs"].as_array().unwrap().len(), 1);
    assert_eq!(
        current,
        review(&place).await,
        "run history is not a command edit"
    );
}

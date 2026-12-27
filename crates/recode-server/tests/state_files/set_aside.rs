//! The way out of a damaged file, for every store there is.

use super::*;

/// Files that only a build with the labs features reads.
const OF_LABS: &[&str] = if cfg!(feature = "labs") {
    &["orb-fleet.json", "orb-fleet-secrets.json"]
} else {
    &[]
};

/// One of every kind of state file.
async fn every_state_file(place: &Place) -> Vec<PathBuf> {
    let job = json!({"name": "Check", "command": "true"});
    let job = place.ok(post("/api/automations", job)).await;
    let run = format!(
        "/api/automations/{}/run",
        job["automation"]["id"].as_str().unwrap()
    );
    for (path, body) in [
        (
            &*run,
            json!({"run_revision":job["automation"]["run_revision"]}),
        ),
        ("/api/pins", json!({"kind": "shell_cmd", "target": "true"})),
        (
            "/api/runtime/telemetry",
            json!({"kind": "console_error", "message": "x"}),
        ),
        (
            "/api/memory/lessons",
            json!({"topic": "a", "lesson": "Use b."}),
        ),
        (
            "/api/field/routines",
            json!({"name": "look", "steps": [{"action": "snapshot"}]}),
        ),
        ("/api/ship/publish-app", json!({"slug": "board"})),
        ("/api/bakeoff", json!({"prompt": "x", "auto_run": false})),
        ("/app-db/workspace/cards", json!({"title": "x"})),
        ("/api/traces/vault/config", json!({"cadence_days": 7})),
        (
            "/api/wallpapers/selection",
            json!({"source": "none", "dim": 1, "blur": 0, "reactive": true}),
        ),
        (
            "/api/appearance/materials",
            json!({"scope": "global", "state": {"glass": 1}}),
        ),
    ] {
        place.ok(post(path, body)).await;
    }
    let (data, home) = (place.home.join("data"), &place.home);
    for name in [
        "secrets.json",
        "mcp-secrets.json",
        "mcp-approvals.json",
        "mcp-project-trust.json",
    ]
    .iter()
    .chain(OF_LABS)
    {
        fs::write(data.join(name), "{}").unwrap();
    }
    fs::write(data.join("labs.json"), "{\"enabled\": false}").unwrap();
    let allowed = "{\"version\": 1, \"projects\": {}}";
    fs::write(data.join("outside-sandbox.json"), allowed).unwrap();
    fs::write(data.join("published-apps/confirmed-keys.json"), "[]").unwrap();
    let undo = data.join("undo");
    let guard = recode_ext::turn_undo::TurnUndoGuard::capture(&place.project, &undo, "Header");
    // Another page each time: a turn that changes nothing is not entered.
    let page = place.project.join("index.html");
    let more = fs::read_to_string(&page).unwrap() + "<h2>More</h2>";
    fs::write(&page, more).unwrap();
    drop(guard);
    let in_project = [
        "automations.json",
        "automation_runs.json",
        "field/routines.json",
    ]
    .map(|name| place.project.join(".recode").join(name));
    let known = [
        "automation-approvals.json",
        "bakeoffs.json",
        "confirmed-keys.json",
        "journal.json",
        "labs.json",
        "materials.json",
        "mcp-approvals.json",
        "mcp-project-trust.json",
        "mcp-secrets.json",
        "outside-sandbox.json",
        "secrets.json",
        "selection.json",
        "team-board.json",
        "vault_state.json",
    ]
    .iter()
    .chain(OF_LABS)
    .map(|name| find(home, name).unwrap_or_else(|| panic!("there is no `{name}`")));
    let by_project = [
        "data/behavioral-pins",
        "data/lessons",
        "data/runtime-telemetry",
    ]
    .map(|folder| place.only_file(folder));
    let index = data.join("published-apps/index.json");
    let files = in_project.into_iter().chain(known).chain(by_project);
    files.chain([index]).collect()
}

#[tokio::test]
async fn every_damaged_file_can_be_set_aside_and_nothing_else_can() {
    const CUT_SHORT: &str = "{\"cut\": ";
    let place = Place::open().await;
    // Looking for damage does not move the folder that an earlier version made.
    let earlier = place.project.join(".recode/aside");
    fs::create_dir_all(&earlier).unwrap();
    place.ok(get("/api/state-files")).await;
    assert!(earlier.is_dir());

    let files = every_state_file(&place).await;
    let set_aside = |file: &str| post("/api/state-files/set-aside", json!({"file": file}));
    let listed = place.ok(get("/api/state-files")).await;
    assert_eq!(listed["damaged"], json!([]));
    let page = place.project.join("index.html");
    for (file, status) in [(&page, 404), (&place.home.join("data/secrets.json"), 409)] {
        let before = fs::read(file).unwrap();
        let (answered, _) = place.call(set_aside(file.to_str().unwrap())).await;
        assert_eq!(answered.as_u16(), status, "{}", file.display());
        assert_eq!(fs::read(file).unwrap(), before);
    }

    for file in &files {
        fs::write(file, CUT_SHORT).unwrap();
    }
    let listed = place.ok(get("/api/state-files")).await;
    let damaged = listed["damaged"].as_array().unwrap();
    assert_eq!(damaged.len(), files.len(), "{listed}");
    let mut stranger = place.caller.clone();
    stranger.token = "wrong".into();
    for entry in damaged {
        let file = entry["file"].as_str().unwrap();
        assert!(says_where(
            entry["message"].as_str().unwrap(),
            Path::new(file)
        ));
        let (refused, _) = stranger.call(set_aside(file)).await;
        assert_eq!(refused, StatusCode::FORBIDDEN);
        let moved = place.ok(set_aside(file)).await;
        let moved = Path::new(moved["moved_to"].as_str().unwrap());
        assert_eq!(moved.parent(), Path::new(file).parent());
        assert_eq!(fs::read_to_string(moved).unwrap(), CUT_SHORT);
    }
    let listed = place.ok(get("/api/state-files")).await;
    assert_eq!(listed["damaged"], json!([]));
    // Every feature works again, from the start.
    every_state_file(&place).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_damaged_file_outside_the_project_is_reported_and_stays() {
    let place = Place::open().await;
    let other = place.home.join("other-program");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("automations.json"), "its settings").unwrap();
    std::os::unix::fs::symlink(&other, place.project.join(".recode")).unwrap();

    let listed = place.ok(get("/api/state-files")).await;
    let file = &listed["damaged"][0]["file"];
    let call = post("/api/state-files/set-aside", json!({ "file": file }));
    let (_, answer) = place.call(call).await;
    assert_eq!(answer["error"], "state_file_elsewhere", "{answer}");
    let names = fs::read_dir(&other).unwrap();
    let names: Vec<_> = names.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names, ["automations.json"]);
}

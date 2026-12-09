//! One server per data folder, its saved port, and its token.

use crate::serve::start;
use recode_press::{Press, instance, ops, serve};
use serde_json::json;
use std::time::Duration;
use tempfile::TempDir;

#[tokio::test(flavor = "multi_thread")]
async fn a_second_server_steps_aside() {
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let second = tokio::time::timeout(
        Duration::from_secs(5),
        serve::run(data.path().to_path_buf()),
    );
    second.await.expect("the second server returned").unwrap();
    let running = instance::running(data.path())
        .unwrap()
        .expect("the first still runs");
    assert_eq!(running.port, server.port);
    let health = reqwest::get(server.url("/healthz")).await.unwrap();
    assert_eq!(health.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_port_moves_the_server_and_links_follow() {
    let data = TempDir::new().unwrap();
    let paths = instance::paths(data.path());
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    std::fs::create_dir_all(&paths.dir).unwrap();
    std::fs::write(&paths.server_json, format!(r#"{{"port":{port},"pid":1}}"#)).unwrap();
    let server = start(data.path()).await;
    assert_ne!(server.port, port);
    assert_eq!(instance::saved_port(&paths.dir), Some(server.port));
    let press = Press::open(data.path()).unwrap();
    let published = ops::call(
        &press,
        "publish_pressing",
        json!({"title": "Moved", "content": "<!DOCTYPE html><p>x</p>"}),
        "test",
    )
    .unwrap();
    let local = published["url"]["local"].as_str().unwrap();
    assert!(local.contains(&format!(":{}/", server.port)), "{local}");
    drop(taken);
}

#[test]
fn the_token_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let data = TempDir::new().unwrap();
    let dir = instance::paths(data.path()).dir;
    std::fs::create_dir_all(&dir).unwrap();
    let token = instance::gallery_token(&dir).unwrap();
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    let mode = std::fs::metadata(dir.join("gallery.token"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(instance::gallery_token(&dir).unwrap(), token);
}

/// Links agents already handed out name the port, so a clean stop and start must keep it.
#[tokio::test(flavor = "multi_thread")]
async fn a_clean_restart_keeps_the_port() {
    let data = TempDir::new().unwrap();
    let first = start(data.path()).await;
    let port = first.port;
    reqwest::Client::new()
        .post(first.url("/api/stop"))
        .bearer_auth(&first.token)
        .header("origin", first.origin())
        .send()
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), first.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let second = start(data.path()).await;
    assert_eq!(second.port, port);
}

/// `running` probes the lock by taking it for a moment; a server starting in that moment must
/// not mistake the probe for another server.
#[tokio::test(flavor = "multi_thread")]
async fn a_probe_during_start_does_not_turn_the_server_away() {
    let data = TempDir::new().unwrap();
    let paths = instance::paths(data.path());
    std::fs::create_dir_all(&paths.dir).unwrap();
    let probe = std::fs::File::create(&paths.lock).unwrap();
    probe.try_lock().unwrap();
    let task = tokio::spawn(serve::run(data.path().to_path_buf()));
    tokio::time::sleep(Duration::from_millis(60)).await;
    drop(probe);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while instance::running(data.path()).unwrap().is_none() {
        assert!(!task.is_finished(), "the server stepped aside for a probe");
        assert!(
            std::time::Instant::now() < deadline,
            "the server did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A server whose data folder is deleted, such as one started for a test's temporary home, can
/// never be reached again: it stops on its own instead of running until the machine restarts.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_stops_once_its_data_folder_is_gone() {
    let data = TempDir::new().unwrap();
    let task = tokio::spawn(serve::run_checking_every(
        data.path().to_path_buf(),
        Duration::from_millis(50),
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while instance::running(data.path()).unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the server did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !task.is_finished(),
        "a server with its folder in place keeps running"
    );

    std::fs::remove_dir_all(data.path()).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), task).await;
    let result = ended.expect("the server did not stop").unwrap();
    assert!(result.is_ok(), "{result:?}");
}

/// A server whose folder was replaced, so that a newer server's record names another process,
/// stops, and leaves that record alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_server_stops_without_removing_the_newer_record() {
    let data = TempDir::new().unwrap();
    let task = tokio::spawn(serve::run_checking_every(
        data.path().to_path_buf(),
        Duration::from_millis(50),
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while instance::running(data.path()).unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the server did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let record = instance::paths(data.path()).server_json;
    let newer = r#"{"port":1,"pid":1}"#;
    std::fs::write(&record, newer).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), task).await;
    let result = ended.expect("the server did not stop").unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(std::fs::read_to_string(&record).unwrap(), newer);
}

/// A record that cannot be read for a moment is not taken for a lost folder.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_record_does_not_stop_the_server() {
    let data = TempDir::new().unwrap();
    let task = tokio::spawn(serve::run_checking_every(
        data.path().to_path_buf(),
        Duration::from_millis(50),
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while instance::running(data.path()).unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the server did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let record = instance::paths(data.path()).server_json;
    let saved = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, "{not json").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!task.is_finished(), "a garbled record stopped the server");
    std::fs::write(&record, saved).unwrap();
    task.abort();
}

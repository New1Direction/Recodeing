//! Swarms on disk, one JSON file each under `<data_dir>/swarms/`.

use super::{MAX_SWARMS, MemberState, SwarmRecord, SwarmStatus};
use std::fs;
use std::path::Path;

pub(super) fn save_swarm_to_disk(data_dir: &Path, record: &SwarmRecord) {
    let dir = data_dir.join("swarms");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("{}.json", record.id));
    let Ok(bytes) = serde_json::to_vec(record) else {
        return;
    };
    if path.exists() {
        let _ = crate::atomic_file::replace(&path, &bytes);
    } else {
        let _ = crate::atomic_file::create(&path, &bytes);
    }
}

pub(super) fn delete_swarm_from_disk(data_dir: &Path, swarm_id: &str) {
    let path = data_dir.join("swarms").join(format!("{swarm_id}.json"));
    let _ = fs::remove_file(path);
    crate::swarm_api::jam::forget(data_dir, swarm_id);
}

pub(super) fn load_swarms_from_disk(data_dir: &Path) -> Vec<SwarmRecord> {
    let dir = data_dir.join("swarms");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        if let Ok(mut record) = serde_json::from_slice::<SwarmRecord>(&raw) {
            // Any worker left `Working` across a server restart becomes `Stopped` cleanly.
            let mut changed = false;
            for member in &mut record.members {
                if member.state == MemberState::Working {
                    member.state = MemberState::Stopped;
                    member.current_activity.clear();
                    changed = true;
                }
            }
            if record.status == SwarmStatus::Running && changed {
                record.status = SwarmStatus::Stopped;
            }
            out.push(record);
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.updated_at_ms));
    out.truncate(MAX_SWARMS);
    out
}

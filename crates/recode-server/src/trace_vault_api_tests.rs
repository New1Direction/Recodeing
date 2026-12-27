use super::*;
use crate::tests::{spawn_test_server, temp_dirs, test_state};
use flate2::read::DeflateDecoder;
use recode_core::{Gain, Message, ModelRef};
use recode_store::NewTake;
use std::collections::HashMap;
use std::io::Read;

#[test]
fn scrub_context_redacts_secrets_paths_emails_and_ips() {
    let ctx = ScrubContext::with_home(true, true, "/Users/alice", "alice");
    let raw = "Key sk-ant-api03-1234567890abcdef1234567890abcdef in /Users/alice/secret-repo/main.rs, email alice@example.com, host 192.168.1.42 and local 127.0.0.1";
    let (clean, hits) = ctx.scrub_str(raw, Some("/Users/alice/secret-repo"));
    assert!(
        hits >= 4,
        "expected multiple redactions, got {hits}: {clean}"
    );
    assert!(!clean.contains("sk-ant-api03"));
    assert!(!clean.contains("/Users/alice"));
    assert!(!clean.contains("alice@example.com"));
    assert!(!clean.contains("192.168.1.42"));
    assert!(clean.contains("/workspace/main.rs"), "cleaned: {clean}");
    assert!(clean.contains("<EMAIL>"), "cleaned: {clean}");
    assert!(clean.contains("<IP>"), "cleaned: {clean}");
    assert!(clean.contains("127.0.0.1"), "preserve loopback: {clean}");
}

fn parse_and_verify_zip(zip_bytes: &[u8]) -> HashMap<String, Vec<u8>> {
    assert!(
        zip_bytes.starts_with(b"PK\x03\x04"),
        "missing local header magic"
    );
    let eocd_pos = zip_bytes
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .expect("missing EOCD magic");
    let entry_count =
        u16::from_le_bytes([zip_bytes[eocd_pos + 8], zip_bytes[eocd_pos + 9]]) as usize;
    let cd_offset =
        u32::from_le_bytes(zip_bytes[eocd_pos + 16..eocd_pos + 20].try_into().unwrap()) as usize;

    let mut cursor = cd_offset;
    let mut out = HashMap::new();
    for _ in 0..entry_count {
        assert_eq!(&zip_bytes[cursor..cursor + 4], b"PK\x01\x02");
        let crc_expected =
            u32::from_le_bytes(zip_bytes[cursor + 16..cursor + 20].try_into().unwrap());
        let comp_size =
            u32::from_le_bytes(zip_bytes[cursor + 20..cursor + 24].try_into().unwrap()) as usize;
        let uncomp_size =
            u32::from_le_bytes(zip_bytes[cursor + 24..cursor + 28].try_into().unwrap()) as usize;
        let name_len =
            u16::from_le_bytes([zip_bytes[cursor + 28], zip_bytes[cursor + 29]]) as usize;
        let extra_len =
            u16::from_le_bytes([zip_bytes[cursor + 30], zip_bytes[cursor + 31]]) as usize;
        let comment_len =
            u16::from_le_bytes([zip_bytes[cursor + 32], zip_bytes[cursor + 33]]) as usize;
        let local_off =
            u32::from_le_bytes(zip_bytes[cursor + 42..cursor + 46].try_into().unwrap()) as usize;
        let name =
            String::from_utf8(zip_bytes[cursor + 46..cursor + 46 + name_len].to_vec()).unwrap();
        cursor += 46 + name_len + extra_len + comment_len;

        assert_eq!(&zip_bytes[local_off..local_off + 4], b"PK\x03\x04");
        let l_name_len =
            u16::from_le_bytes([zip_bytes[local_off + 26], zip_bytes[local_off + 27]]) as usize;
        let l_extra_len =
            u16::from_le_bytes([zip_bytes[local_off + 28], zip_bytes[local_off + 29]]) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let compressed = &zip_bytes[data_start..data_start + comp_size];

        let mut decoder = DeflateDecoder::new(compressed);
        let mut decompressed = Vec::new();
        decoder.read_to_end(&mut decompressed).unwrap();
        assert_eq!(decompressed.len(), uncomp_size);
        assert_eq!(crc32_ieee(&decompressed), crc_expected);
        out.insert(name, decompressed);
    }
    out
}

#[test]
fn zip_writer_produces_valid_deflate_archive() {
    let mut builder = ZipArchiveBuilder::new(1_760_000_000_000).unwrap();
    builder
        .add_file("hello.txt", b"hello trace market world!")
        .unwrap();
    builder
        .add_file("nested/data.json", br#"{"ok":true,"count":42}"#)
        .unwrap();
    let bytes = builder.finish().unwrap();
    let extracted = parse_and_verify_zip(&bytes);
    assert_eq!(extracted["hello.txt"], b"hello trace market world!");
    assert_eq!(extracted["nested/data.json"], br#"{"ok":true,"count":42}"#);
}

#[tokio::test]
async fn vault_api_end_to_end_export_dedup_and_download() {
    let temp = tempfile::tempdir().unwrap();
    let dirs = temp_dirs(temp.path());
    fs::create_dir_all(&dirs.data).unwrap();
    let db_path = dirs.db_file();
    let store = Store::open(&db_path).unwrap();

    let project_root = "/Users/bob/app";
    let model = ModelRef::parse("anthropic/claude-sonnet-5-5").unwrap();
    let mut new1 = NewTake::new(project_root, project_root, Gain::Warm, model.clone());
    new1.title = Some("Fix auth bug for bob@corp.io".into());
    let take1 = store.create_take(&new1).unwrap();
    store
        .append_message(
            &take1.id,
            &Message::user(
                "Inspect /Users/bob/app with token ghp_1234567890abcdef1234567890abcdef123456",
            ),
        )
        .unwrap();
    store
        .append_message(
            &take1.id,
            &Message::assistant(vec![
                Block::ToolCall {
                    id: "call_1".into(),
                    name: "read_file".into(),
                    input: json!({ "path": "/Users/bob/app/Cargo.toml" }),
                },
                Block::Text {
                    text: "Reach bob@corp.io or 10.20.30.40".into(),
                },
            ]),
        )
        .unwrap();

    let new2 = NewTake::new(project_root, project_root, Gain::Warm, model);
    let take2 = store.create_take(&new2).unwrap();
    store
        .append_message(&take2.id, &Message::user("Write unit tests"))
        .unwrap();
    drop(store);

    let mut shared =
        Arc::try_unwrap(test_state("demo", Some(db_path))).unwrap_or_else(|_| panic!("unique"));
    shared.dirs_override = Some(dirs.clone());
    let (base, token, server) = spawn_test_server(shared).await;
    let client = reqwest::Client::new();

    // 1. Unauthenticated request returns 403
    let unauth = client
        .get(format!("{base}/api/traces/vault"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::FORBIDDEN);

    // 2. Authenticated status reports 2 pending takes
    let status_res = client
        .get(format!("{base}/api/traces/vault"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(status_res.status(), StatusCode::OK);
    let status_json: Value = status_res.json().await.unwrap();
    assert_eq!(status_json["stats"]["total_takes"], 2);
    assert_eq!(status_json["stats"]["pending_takes"], 2);

    // 3. Export now
    let export_res = client
        .post(format!("{base}/api/traces/vault/export"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(export_res.status(), StatusCode::OK);
    let export_json: Value = export_res.json().await.unwrap();
    assert_eq!(export_json["exported"], true);
    assert_eq!(export_json["bundle"]["trace_count"], 2);
    let filename = export_json["bundle"]["filename"]
        .as_str()
        .unwrap()
        .to_string();

    // 4. Download bundle & inspect zip contents
    let dl_res = client
        .get(format!("{base}/api/traces/vault/download/{filename}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(dl_res.status(), StatusCode::OK);
    assert_eq!(
        dl_res.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/zip"
    );
    let zip_bytes = dl_res.bytes().await.unwrap();
    let files = parse_and_verify_zip(&zip_bytes);
    let traj_text = String::from_utf8(files["trajectories.jsonl"].clone()).unwrap();
    let sft_text = String::from_utf8(files["sft_messages.jsonl"].clone()).unwrap();
    let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
    assert_eq!(manifest["trace_count"], 2);
    assert_eq!(manifest["unverified_count"], 2);
    let first_traj: Value = serde_json::from_str(traj_text.lines().next().unwrap()).unwrap();
    assert_eq!(first_traj["verification"]["rl_grade"], "unverified");
    // No reply was ever counted in these conversations, so their tokens are unknown, not zero.
    let unknown = json!({"input": null, "output": null, "cache_read": null, "cache_write": null});
    assert_eq!(first_traj["tokens"], unknown);
    let first_sft: Value = serde_json::from_str(sft_text.lines().next().unwrap()).unwrap();
    assert_eq!(first_sft["metadata"]["total_tokens"], Value::Null);
    assert_eq!(manifest["total_input_tokens"], Value::Null);
    assert_eq!(
        manifest["files"]["trajectories.jsonl"]["sha256"],
        sha256_hex(&files["trajectories.jsonl"])
    );
    for text in [&traj_text, &sft_text] {
        assert!(!text.contains("ghp_1234567890"), "leaked token: {text}");
        assert!(!text.contains("bob@corp.io"), "leaked email: {text}");
        assert!(
            !text.contains("/Users/bob/app"),
            "leaked project path: {text}"
        );
        assert!(!text.contains("10.20.30.40"), "leaked ip: {text}");
    }
    assert!(
        traj_text.contains("/workspace"),
        "expected anonymized /workspace path"
    );
    assert!(files.contains_key("DATASET_CARD.md"));

    // 5. Reject bad filename
    let bad_dl = client
        .get(format!("{base}/api/traces/vault/download/evil.zip"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_dl.status(), StatusCode::BAD_REQUEST);

    // 6. Second export with only_new skips unchanged takes
    let second_res = client
        .post(format!("{base}/api/traces/vault/export"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({ "only_new": true }))
        .send()
        .await
        .unwrap();
    let second_json: Value = second_res.json().await.unwrap();
    assert_eq!(second_json["exported"], false);
    assert_eq!(second_json["reason"], "no_new_traces");

    // 7. Export all (only_new: false) succeeds
    let all_res = client
        .post(format!("{base}/api/traces/vault/export"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({ "only_new": false }))
        .send()
        .await
        .unwrap();
    let all_json: Value = all_res.json().await.unwrap();
    assert_eq!(all_json["exported"], true);
    assert_eq!(all_json["bundle"]["trace_count"], 2);

    server.abort();
}

#[tokio::test]
async fn vault_bundle_includes_scrubbed_preference_pairs_jsonl_and_manifest_sha256() {
    use recode_tape::preference::{
        CandidateTrace, PREFERENCE_SCHEMA, PreferencePair, append_preference_pair, make_pair_id,
    };

    let temp = tempfile::tempdir().unwrap();
    let dirs = temp_dirs(temp.path());
    fs::create_dir_all(&dirs.data).unwrap();
    let pref_dir = dirs.data.join("preferences");
    let leaked_token = "ghp_secretpref1234567890abcdefghijklmnop";
    let pair = PreferencePair {
        schema: PREFERENCE_SCHEMA.to_string(),
        id: make_pair_id("vault-pref-test", 1_760_000_000_123),
        created_ms: 1_760_000_000_123,
        source: "cascade_escalation".to_string(),
        prompt: "Fix bob@corp.io parser at 10.20.30.40".to_string(),
        repo_fingerprint: "abc123:def456".to_string(),
        verify_command: "pytest -q".to_string(),
        chosen: CandidateTrace {
            label: "strong".to_string(),
            verify_ok: true,
            diff: "+def ok(): return 1\n".to_string(),
            changed_files: vec!["calc.py".to_string()],
            diff_added: 1,
            ..CandidateTrace::default()
        },
        rejected: CandidateTrace {
            label: "fast".to_string(),
            verify_ok: false,
            verify_output: format!("Failed on /Users/alice/repo with {leaked_token}"),
            ..CandidateTrace::default()
        },
        human_verdict: Some("merged".to_string()),
    };
    append_preference_pair(&pref_dir, &pair).unwrap();

    let mut shared = Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
    shared.dirs_override = Some(dirs.clone());
    let (base, token, server) = spawn_test_server(shared).await;
    let client = reqwest::Client::new();

    let status_json: Value = client
        .get(format!("{base}/api/traces/vault"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status_json["stats"]["total_preference_pairs"], 1);
    assert_eq!(status_json["stats"]["pending_preference_pairs"], 1);

    let exp: Value = client
        .post(format!("{base}/api/traces/vault/export"))
        .bearer_auth(&token)
        .header("origin", &base)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exp["exported"], true);
    assert_eq!(exp["bundle"]["preference_pair_count"], 1);

    let filename = exp["bundle"]["filename"].as_str().unwrap();
    let zip_bytes = client
        .get(format!("{base}/api/traces/vault/download/{filename}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let files = parse_and_verify_zip(&zip_bytes);
    assert!(files.contains_key("preference_pairs.jsonl"));
    let pref_text = String::from_utf8(files["preference_pairs.jsonl"].clone()).unwrap();
    assert!(!pref_text.contains(leaked_token));
    assert!(!pref_text.contains("bob@corp.io"));
    assert!(!pref_text.contains("10.20.30.40"));
    assert!(!pref_text.contains("/Users/alice"));

    let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
    assert_eq!(manifest["preference_pair_count"], 1);
    assert_eq!(
        manifest["files"]["preference_pairs.jsonl"]["sha256"],
        sha256_hex(&files["preference_pairs.jsonl"])
    );

    server.abort();
}

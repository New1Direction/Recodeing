//! Local CPU Voice Orb API (`/api/voice/status`, `/api/voice/transcribe`, `/api/voice/speak`,
//! `/voice-orb.js`, `/voice-orb.css`).
//!
//! Automatically discovers local on-device STT (`whisper-cli`, `whisper-cpp`, `parakeet`,
//! `mlx_whisper`) and TTS (`say` on macOS, `piper`, `espeak-ng`) binaries with zero cloud keys
//! required, and cleanly signals browser Web Speech fallback when no local binary is present.

use crate::{CachedAsset, Shared, api_authenticated, asset_cached, json_response, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine as _;
use recode_gate::programs;
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const MAX_AUDIO_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_SPEAK_BODY_BYTES: usize = 16 * 1024;
const MAX_SPEAK_CHARS: usize = 800;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/voice/status", get(voice_status))
        .route("/api/voice/transcribe", post(voice_transcribe))
        .route("/api/voice/speak", post(voice_speak))
        .route("/voice-orb.js", get(voice_orb_js))
        .route("/voice-orb.css", get(voice_orb_css))
}

fn detect_stt_engine(project: &std::path::Path) -> Option<(&'static str, PathBuf)> {
    for bin in ["whisper-cli", "whisper-cpp", "parakeet", "mlx_whisper"] {
        if let Some(path) = recode_tools::installed_program(bin, project) {
            return Some((bin, path));
        }
    }
    None
}

fn detect_tts_engine(project: &std::path::Path) -> Option<(&'static str, PathBuf)> {
    #[cfg(target_os = "macos")]
    {
        let mac_say = PathBuf::from("/usr/bin/say");
        if mac_say.is_file() {
            return Some(("say", mac_say));
        }
    }
    for bin in ["piper", "espeak-ng", "espeak"] {
        if let Some(path) = recode_tools::installed_program(bin, project) {
            return Some((bin, path));
        }
    }
    None
}

async fn voice_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let stt = detect_stt_engine(&project);
    let tts = detect_tts_engine(&project);
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "local_stt": stt.as_ref().map(|(name, _)| *name),
            "local_tts": tts.as_ref().map(|(name, _)| *name),
            "browser_fallback": true,
            "barge_in_supported": true,
            "wake_lock_supported": true,
        }),
    )
}

#[derive(Debug, Deserialize)]
struct TranscribeReq {
    audio_base64: String,
    #[serde(default)]
    model_path: Option<String>,
}

async fn voice_transcribe(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_AUDIO_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<TranscribeReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let Ok(audio_bytes) = base64::engine::general_purpose::STANDARD.decode(req.audio_base64.trim())
    else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_base64" }),
        );
    };
    let project = state.current_project();
    let Some((engine, bin_path)) = detect_stt_engine(&project) else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "engine": "browser_speech",
                "fallback": true,
                "text": "",
                "note": "No local whisper-cli/parakeet binary found; use browser Web Speech recognition.",
            }),
        );
    };
    let Ok(work) = state.work_folder("recode-voice-") else {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    let wav_path = work.path().join("clip.wav");
    if std::fs::write(&wav_path, &audio_bytes).is_err() {
        return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
    }
    let mut cmd = Command::new(&bin_path);
    match engine {
        "whisper-cli" | "whisper-cpp" => {
            if let Some(model) = req
                .model_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let Some(dirs) = state.resolve_dirs() else {
                    return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
                };
                let models_root = dirs.data.join("models");
                let mp = std::path::Path::new(model);
                let canon_root = std::fs::canonicalize(&models_root).ok();
                let canon_mp = std::fs::canonicalize(mp).ok();
                let ok_model = !model.starts_with('-')
                    && !model.chars().any(char::is_control)
                    && std::fs::symlink_metadata(mp)
                        .map(|m| m.is_file() && !m.file_type().is_symlink())
                        .unwrap_or(false)
                    && matches!((&canon_root, &canon_mp), (Some(r), Some(p)) if p.starts_with(r));
                if !ok_model {
                    return json_response(
                        &state,
                        StatusCode::BAD_REQUEST,
                        json!({
                            "ok": false,
                            "error": "invalid_model_path",
                            "message": "model_path must be a regular file inside <data_dir>/models",
                        }),
                    );
                }
                cmd.arg("-m").arg(mp);
            }
            cmd.args(["-nt", "-f"]).arg(&wav_path);
        }
        _ => {
            cmd.arg(&wav_path);
        }
    }
    let out = match programs::output_within(&mut cmd, Duration::from_secs(20)).await {
        Ok(o) => o,
        Err(_) => {
            return json_response(
                &state,
                StatusCode::GATEWAY_TIMEOUT,
                json!({ "ok": false, "error": "stt_timeout" }),
            );
        }
    };
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": out.status.success(),
            "engine": engine,
            "fallback": false,
            "text": text,
        }),
    )
}

#[derive(Debug, Deserialize)]
struct SpeakReq {
    text: String,
    #[serde(default)]
    voice: Option<String>,
}

async fn voice_speak(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_SPEAK_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<SpeakReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "invalid_json" }),
        );
    };
    let text: String = req.text.trim().chars().take(MAX_SPEAK_CHARS).collect();
    if text.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "empty_text" }),
        );
    }
    let project = state.current_project();
    let Some((engine, bin_path)) = detect_tts_engine(&project) else {
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "engine": "browser_tts",
                "fallback": true,
                "audio_base64": null,
            }),
        );
    };
    if engine == "say" {
        let Ok(work) = state.work_folder("recode-tts-") else {
            return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
        };
        let out_path = work.path().join("reply.m4a");
        let mut cmd = Command::new(&bin_path);
        if let Some(voice) = req
            .voice
            .as_deref()
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' '))
        {
            cmd.args(["-v", voice]);
        }
        // Feed spoken text over stdin (`-f -`) so leading dashes in `text` can never be parsed
        // as `say` command-line options.
        cmd.args(["--data-format=aac", "-o"])
            .arg(&out_path)
            .args(["-f", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut child) = programs::Program::start(&mut cmd, Stdio::piped()) {
            if let Some(mut stdin) = child.take_stdin() {
                let _ = stdin.write_all(text.as_bytes()).await;
                let _ = stdin.shutdown().await;
            }
            let finished = tokio::time::timeout(Duration::from_secs(12), child.wait()).await;
            if let Ok(Ok(status)) = finished {
                if status.success()
                    && let Ok(bytes) = std::fs::read(&out_path)
                {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                    return json_response(
                        &state,
                        StatusCode::OK,
                        json!({
                            "ok": true,
                            "engine": "say",
                            "fallback": false,
                            "mime": "audio/mp4",
                            "audio_base64": b64,
                        }),
                    );
                }
            } else {
                child.stop().await;
            }
        }
    }
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "ok": true,
            "engine": "browser_tts",
            "fallback": true,
            "audio_base64": null,
        }),
    )
}

async fn voice_orb_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset =
        CachedAsset::new("voice-orb.js", include_bytes!("../ui/voice-orb.js"));
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &ASSET)
}

async fn voice_orb_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset =
        CachedAsset::new("voice-orb.css", include_bytes!("../ui/voice-orb.css"));
    asset_cached(&headers, &state, "text/css; charset=utf-8", &ASSET)
}

#[cfg(test)]
mod tests {
    use crate::tests::{spawn_test_server, test_state};
    use serde_json::Value;
    use std::sync::Arc;

    #[tokio::test]
    async fn voice_status_and_assets_work_with_auth() {
        let state = Arc::try_unwrap(test_state("demo", None)).ok().unwrap();
        let (base, token, server) = spawn_test_server(state).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let unauth = client
            .get(format!("{base}/api/voice/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), reqwest::StatusCode::FORBIDDEN);

        let st: Value = client
            .get(format!("{base}/api/voice/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st["ok"], true);
        assert_eq!(st["browser_fallback"], true);

        let js = client
            .get(format!("{base}/voice-orb.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(js.status(), reqwest::StatusCode::OK);

        server.abort();
    }
}

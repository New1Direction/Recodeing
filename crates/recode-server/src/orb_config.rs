//! Where remote agents run: the settings under **Connect**, the keys, and which ways are ready.

use super::orb_store::{StoreError, change_secrets, change_store, load_secrets, load_store};
use super::{FleetStore, MAX_BODY_BYTES};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::process::Stdio;
use std::sync::Arc;
use tokio::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct FleetConfig {
    #[serde(default = "default_driver")]
    pub default_driver: String,
    #[serde(default)]
    pub fly_app: String,
    #[serde(default = "default_region")]
    pub fly_region: String,
    #[serde(default)]
    pub ssh_host: String,
    #[serde(default)]
    pub hosted_endpoint: String,
    #[serde(default = "default_image")]
    pub orb_image: String,
}

impl Default for FleetConfig {
    fn default() -> Self {
        Self {
            default_driver: default_driver(),
            fly_app: String::new(),
            fly_region: default_region(),
            ssh_host: String::new(),
            hosted_endpoint: String::new(),
            orb_image: default_image(),
        }
    }
}

impl FleetConfig {
    /// Up to 1.31.0 a first start saved these three empty, and an empty image starts nothing.
    pub(super) fn fill_empty(&mut self) {
        for (value, usual) in [
            (&mut self.default_driver, default_driver()),
            (&mut self.fly_region, default_region()),
            (&mut self.orb_image, default_image()),
        ] {
            if value.trim().is_empty() {
                *value = usual;
            }
        }
    }
}

fn default_driver() -> String {
    "auto".into()
}
fn default_region() -> String {
    "iad".into()
}
pub(super) fn default_image() -> String {
    "debian:bookworm-slim".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct FleetSecrets {
    #[serde(default)]
    pub fly_api_token: String,
    #[serde(default)]
    pub hosted_api_token: String,
    #[serde(default)]
    pub linear_api_key: String,
}

pub(super) async fn bin_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

pub(super) async fn detect_drivers(
    store: &FleetStore,
    secrets: &FleetSecrets,
) -> serde_json::Value {
    let has_flyctl = bin_exists("flyctl").await || bin_exists("fly").await;
    let has_fly_tok = !secrets.fly_api_token.is_empty()
        || std::env::var_os("FLY_API_TOKEN").is_some_and(|v| !v.is_empty());
    let fly_ready = (has_flyctl || has_fly_tok) && !store.config.fly_app.trim().is_empty();

    let ssh_ready = !store.config.ssh_host.trim().is_empty();
    let hosted_ready = !store.config.hosted_endpoint.trim().is_empty()
        || std::env::var_os("RECODE_FLEET_URL").is_some_and(|v| !v.is_empty());
    let has_docker = bin_exists("docker").await;
    let has_gh = bin_exists("gh").await;

    json!({
        "fly": {
            "ready": fly_ready,
            "cli_installed": has_flyctl,
            "token_configured": has_fly_tok,
            "app": store.config.fly_app,
            "region": store.config.fly_region,
            "close_laptop_safe": true,
        },
        "ssh_docker": {
            "ready": ssh_ready,
            "host": store.config.ssh_host,
            "close_laptop_safe": true,
        },
        "hosted_fleet": {
            "ready": hosted_ready,
            "endpoint": store.config.hosted_endpoint,
            "token_configured": !secrets.hosted_api_token.is_empty(),
            "close_laptop_safe": true,
        },
        "local_orb": {
            "ready": true,
            "docker_available": has_docker,
            "close_laptop_safe": false,
        },
        "integrations": {
            "gh_cli": has_gh,
            "linear_key_configured": !secrets.linear_api_key.is_empty()
                || std::env::var_os("LINEAR_API_KEY").is_some_and(|v| !v.is_empty()),
        }
    })
}

pub(super) fn pick_driver(
    requested: Option<&str>,
    store: &FleetStore,
    secrets: &FleetSecrets,
) -> String {
    let want = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&store.config.default_driver);
    if matches!(want, "fly" | "ssh_docker" | "hosted_fleet" | "local_orb") {
        return want.to_owned();
    }
    if !store.config.hosted_endpoint.trim().is_empty() {
        return "hosted_fleet".into();
    }
    let has_fly_tok = !secrets.fly_api_token.is_empty()
        || std::env::var_os("FLY_API_TOKEN").is_some_and(|v| !v.is_empty());
    if has_fly_tok && !store.config.fly_app.trim().is_empty() {
        return "fly".into();
    }
    if !store.config.ssh_host.trim().is_empty() {
        return "ssh_docker".into();
    }
    "local_orb".into()
}

#[derive(Debug, Deserialize)]
struct SaveConfigReq {
    #[serde(default)]
    default_driver: Option<String>,
    #[serde(default)]
    fly_app: Option<String>,
    #[serde(default)]
    fly_region: Option<String>,
    #[serde(default)]
    fly_api_token: Option<String>,
    #[serde(default)]
    ssh_host: Option<String>,
    #[serde(default)]
    orb_image: Option<String>,
    #[serde(default)]
    hosted_endpoint: Option<String>,
    #[serde(default)]
    hosted_api_token: Option<String>,
    #[serde(default)]
    linear_api_key: Option<String>,
}

impl SaveConfigReq {
    /// The keys that were given: Fly.io, the hosted fleet, Linear.
    fn secrets(&self) -> [Option<String>; 3] {
        let keys = [
            &self.fly_api_token,
            &self.hosted_api_token,
            &self.linear_api_key,
        ];
        keys.map(|key| {
            let key = key.as_deref().map(str::trim);
            key.filter(|key| !key.is_empty()).map(str::to_owned)
        })
    }

    fn apply(self, config: &mut FleetConfig) {
        if let Some(driver) = self.default_driver.as_deref().map(str::trim)
            && matches!(
                driver,
                "auto" | "fly" | "ssh_docker" | "hosted_fleet" | "local_orb"
            )
        {
            config.default_driver = driver.to_owned();
        }
        if let Some(app) = self.fly_app {
            config.fly_app = clean_token(&app);
        }
        if let Some(region) = self.fly_region {
            config.fly_region = clean_token(&region);
        }
        if let Some(host) = self.ssh_host {
            config.ssh_host = kept_chars(&host, "@.-_:", 120);
        }
        if let Some(image) = self.orb_image {
            config.orb_image = kept_chars(&image, "@.-_:/", 240);
        }
        if let Some(endpoint) = self.hosted_endpoint.as_deref().map(str::trim)
            && (endpoint.is_empty()
                || endpoint.starts_with("https://")
                || endpoint.starts_with("http://"))
        {
            config.hosted_endpoint = endpoint.chars().take(240).collect();
        }
        config.fill_empty();
    }
}

/// Saves the settings and the keys that were given. Both files are read first, so when one is damaged
/// neither is changed.
fn save_config(
    state: &Shared,
    req: SaveConfigReq,
) -> Result<(FleetStore, FleetSecrets), StoreError> {
    load_store(state)?;
    load_secrets(state)?;
    let [fly, hosted, linear] = req.secrets();
    if fly.is_some() || hosted.is_some() || linear.is_some() {
        change_secrets(state, |kept| {
            for (kept, given) in [
                (&mut kept.fly_api_token, fly),
                (&mut kept.hosted_api_token, hosted),
                (&mut kept.linear_api_key, linear),
            ] {
                if let Some(given) = given {
                    *kept = given;
                }
            }
        })?;
    }
    let store = change_store(state, |store| {
        req.apply(&mut store.config);
        store.clone()
    })?;
    Ok((store, load_secrets(state)?))
}

/// The ASCII letters and digits of `raw` and what is in `also`, up to `most` of them.
fn kept_chars(raw: &str, also: &str, most: usize) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || also.contains(*c))
        .take(most)
        .collect()
}

pub(super) async fn save_fleet_config(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let Ok(req) = serde_json::from_slice::<SaveConfigReq>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid fleet config JSON." }),
        );
    };
    let (store, secrets) = match save_config(&state, req) {
        Ok(saved) => saved,
        Err(error) => return error.answer(&state),
    };

    let drivers = detect_drivers(&store, &secrets).await;
    json_response(
        &state,
        StatusCode::OK,
        json!({ "ok": true, "config": store.config, "drivers": drivers }),
    )
}

pub(super) fn clean_token(raw: &str) -> String {
    kept_chars(raw, "-_.", 80)
}

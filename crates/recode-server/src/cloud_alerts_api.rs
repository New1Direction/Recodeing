//! 1-click Phone Push Alerts (`ntfy`, Discord, Slack, generic webhook) setup & live test ping.
//!
//! Stores webhook URLs/tokens strictly in `~/.config/recode/cloud.env` (`0600`) — never in SQLite
//! or Git — and wires `RECODE_NOTIFY_URL` across all Project Rebots immediately with zero restart.

use crate::bots_api::{blocking, guard, parse, read_allowed};
use crate::bots_cloud_api::puck_api::{active_routing_for, ensure_default_bot_sync};
use crate::{Shared, json_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_bots::cloud_model::{NotifyConfig, NotifyFormat, valid_http_url};
use recode_bots::commands;
use recode_bots::model::BotState;
use recode_bots::notify;
use recode_bots::store::bots::{self, BotUpdate};
use recode_bots::store::notifications;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const NOTIFY_URL_ENV: &str = "RECODE_NOTIFY_URL";
const NOTIFY_TOKEN_ENV: &str = "RECODE_NOTIFY_TOKEN";

fn resolve_notify_var(name: &str) -> Option<String> {
    notify::read_cloud_env_var(name)
        .or_else(|| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
}

fn parse_format(raw: Option<&str>) -> NotifyFormat {
    match raw.map(str::trim).unwrap_or("ntfy") {
        "discord" => NotifyFormat::Discord,
        "slack" => NotifyFormat::Slack,
        "generic_json" => NotifyFormat::GenericJson,
        _ => NotifyFormat::Ntfy,
    }
}

fn format_str(fmt: NotifyFormat) -> &'static str {
    match fmt {
        NotifyFormat::Ntfy => "ntfy",
        NotifyFormat::Discord => "discord",
        NotifyFormat::Slack => "slack",
        NotifyFormat::GenericJson => "generic_json",
    }
}

/// `GET /api/bots/cloud/alerts` — inspect alert configuration (masked URL only) and recent log.
pub(crate) async fn get_alerts(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    guard!(read_allowed(&state, &headers));
    let current_url = resolve_notify_var(NOTIFY_URL_ENV);
    let has_token = resolve_notify_var(NOTIFY_TOKEN_ENV).is_some();
    let masked_url = current_url.as_deref().map(notify::mask_url_for_display);
    let configured = current_url.is_some();

    blocking(&state, move |conn| {
        let live_bots: Vec<_> = bots::list(conn)?
            .into_iter()
            .filter(|b| b.state != BotState::Archived)
            .collect();
        let active_cfg = live_bots
            .iter()
            .find(|b| {
                b.cloud
                    .notify
                    .url_env
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
            })
            .map(|b| b.cloud.notify.clone());
        let bots_wired = live_bots
            .iter()
            .filter(|b| {
                b.cloud
                    .notify
                    .url_env
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
            })
            .count();

        let mut recent = Vec::new();
        for b in live_bots.iter().take(4) {
            if let Ok(items) = notifications::list_recent(conn, &b.id, 6) {
                for item in items {
                    recent.push(json!({
                        "id": item.id,
                        "bot_name": b.name,
                        "event_kind": item.event_kind,
                        "title": item.title,
                        "state": item.state,
                        "last_error": item.last_error,
                        "updated_at_ms": item.updated_at_ms,
                    }));
                }
            }
        }
        recent.sort_by(|a, b| {
            b["updated_at_ms"]
                .as_i64()
                .cmp(&a["updated_at_ms"].as_i64())
        });
        recent.truncate(10);

        Ok(json!({
            "configured": configured && bots_wired > 0,
            "host_url_set": configured,
            "masked_url": masked_url,
            "has_token": has_token,
            "format": active_cfg.as_ref().map(|c| format_str(c.format)).unwrap_or("ntfy"),
            "dashboard_url": active_cfg.and_then(|c| c.dashboard_url),
            "bots_wired": bots_wired,
            "recent": recent,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct SaveAlertsBody {
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    clear_token: Option<bool>,
    #[serde(default)]
    dashboard_url: Option<String>,
    #[serde(default)]
    disable: Option<bool>,
}

/// `POST /api/bots/cloud/alerts` — save phone alert webhook into `0600` `cloud.env` and wire all Bots.
pub(crate) async fn save_alerts(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req: SaveAlertsBody = guard!(parse(&state, &headers, &body));

    if req.disable.unwrap_or(false) {
        if let Err(e) =
            notify::upsert_cloud_env_vars(&[(NOTIFY_URL_ENV, None), (NOTIFY_TOKEN_ENV, None)])
        {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": e.to_string() }),
            );
        }
        return blocking(&state, move |conn| {
            let mut updated = 0usize;
            for bot in bots::list(conn)?
                .into_iter()
                .filter(|b| b.state != BotState::Archived)
            {
                let mut cloud = bot.cloud.clone();
                cloud.notify = NotifyConfig::default();
                let patch = BotUpdate {
                    cloud: Some(cloud),
                    ..BotUpdate::default()
                };
                commands::update_bot(conn, &bot.id, &patch)?;
                updated += 1;
            }
            Ok(json!({
                "configured": false,
                "bots_wired": 0,
                "bots_updated": updated,
            }))
        })
        .await;
    }

    let provided_url = req
        .url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let effective_url = if let Some(u) = provided_url.clone() {
        if !valid_http_url(&u) {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "Alert URL must start with https:// (for example https://ntfy.sh/recode-...)." }),
            );
        }
        u
    } else if let Some(existing) = resolve_notify_var(NOTIFY_URL_ENV) {
        existing
    } else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Enter your ntfy topic URL or Discord/Slack webhook URL." }),
        );
    };

    let dashboard_url = req
        .dashboard_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(ref d) = dashboard_url
        && !valid_http_url(d)
    {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Dashboard URL must start with https://." }),
        );
    }

    let mut pairs: Vec<(&str, Option<&str>)> = Vec::new();
    if let Some(ref u) = provided_url {
        pairs.push((NOTIFY_URL_ENV, Some(u.as_str())));
    }
    let clean_token = req
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let has_token = if req.clear_token.unwrap_or(false) {
        pairs.push((NOTIFY_TOKEN_ENV, None));
        false
    } else if let Some(ref t) = clean_token {
        pairs.push((NOTIFY_TOKEN_ENV, Some(t.as_str())));
        true
    } else {
        resolve_notify_var(NOTIFY_TOKEN_ENV).is_some()
    };

    if !pairs.is_empty()
        && let Err(e) = notify::upsert_cloud_env_vars(&pairs)
    {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        );
    }

    let format = parse_format(req.format.as_deref());
    let notify_cfg = NotifyConfig {
        url_env: Some(NOTIFY_URL_ENV.into()),
        token_env: if has_token {
            Some(NOTIFY_TOKEN_ENV.into())
        } else {
            None
        },
        format,
        dashboard_url: dashboard_url.clone(),
    };
    let masked = notify::mask_url_for_display(&effective_url);
    let (project_path, provider, model) = active_routing_for(&state);

    blocking(&state, move |conn| {
        let mut live_bots: Vec<_> = bots::list(conn)?
            .into_iter()
            .filter(|b| b.state != BotState::Archived)
            .collect();
        if live_bots.is_empty() {
            live_bots.push(ensure_default_bot_sync(
                conn,
                &project_path,
                provider,
                model,
            )?);
        }
        let mut wired = 0usize;
        for bot in live_bots {
            let mut cloud = bot.cloud.clone();
            cloud.notify = notify_cfg.clone();
            let patch = BotUpdate {
                cloud: Some(cloud),
                ..BotUpdate::default()
            };
            commands::update_bot(conn, &bot.id, &patch)?;
            wired += 1;
        }
        Ok(json!({
            "configured": true,
            "format": format_str(format),
            "masked_url": masked,
            "has_token": has_token,
            "dashboard_url": dashboard_url,
            "bots_wired": wired,
        }))
    })
    .await
}

#[derive(Deserialize, Default)]
struct TestAlertsBody {
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    dashboard_url: Option<String>,
}

/// `POST /api/bots/cloud/alerts/test` — send a real test ping right now to confirm phone delivery.
pub(crate) async fn test_alerts(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req: TestAlertsBody = if body.is_empty() {
        let empty = Bytes::from_static(b"{}");
        let _: Value = guard!(parse(&state, &headers, &empty));
        TestAlertsBody::default()
    } else {
        guard!(parse(&state, &headers, &body))
    };

    let Some(url) = resolve_notify_var(NOTIFY_URL_ENV) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Save your ntfy, Discord, or Slack alert URL first." }),
        );
    };
    let has_token = resolve_notify_var(NOTIFY_TOKEN_ENV).is_some();
    let masked = notify::mask_url_for_display(&url);
    let project_name = state
        .current_project()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Cloud")
        .to_owned();

    // Pick format & dashboard URL from saved bot config unless overridden in the test payload.
    let saved_cfg = if let Some(runtime) = state.bots.clone() {
        tokio::task::spawn_blocking(move || {
            let conn = runtime.open().ok()?;
            bots::list(&conn)
                .ok()?
                .into_iter()
                .find(|b| b.state != BotState::Archived && b.cloud.notify.url_env.is_some())
                .map(|b| b.cloud.notify)
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let cfg = NotifyConfig {
        url_env: Some(NOTIFY_URL_ENV.into()),
        token_env: if has_token {
            Some(NOTIFY_TOKEN_ENV.into())
        } else {
            None
        },
        format: req
            .format
            .as_deref()
            .map(|f| parse_format(Some(f)))
            .or_else(|| saved_cfg.as_ref().map(|c| c.format))
            .unwrap_or(NotifyFormat::Ntfy),
        dashboard_url: req
            .dashboard_url
            .filter(|s| !s.trim().is_empty())
            .or_else(|| saved_cfg.and_then(|c| c.dashboard_url)),
    };

    let res =
        tokio::task::spawn_blocking(move || notify::send_test_notification(&cfg, &project_name))
            .await;

    match res {
        Ok(Ok(())) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "ok": true,
                "masked_url": masked,
                "message": format!("Test alert sent to {masked}"),
            }),
        ),
        Ok(Err(e)) => json_response(
            &state,
            StatusCode::BAD_GATEWAY,
            json!({ "error": e.to_string() }),
        ),
        Err(e) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        ),
    }
}

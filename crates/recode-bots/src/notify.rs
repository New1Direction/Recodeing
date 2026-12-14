//! Outbound push notification dispatcher (`ntfy`, `Discord`, `Slack`, `generic_json`).
//!
//! Reads the webhook URL and optional bearer token from host environment variables by name so
//! secrets never enter `bots.db`. Backed by the durable `bot_notifications` outbox with retry caps.

use crate::cloud_model::{Notification, NotifyConfig, NotifyFormat, valid_http_url};
use crate::error::{BotsError, Result};
use crate::store::{bots, notifications};
use rusqlite::Connection;
use std::process::{Command, Stdio};

pub const MAX_NOTIFY_ATTEMPTS: u32 = 3;
const BATCH_LIMIT: u32 = 8;

/// Transport boundary for sending one push alert (injectable for deterministic tests).
pub trait NotifyTransport: Send + Sync {
    fn send(&self, cfg: &NotifyConfig, notification: &Notification) -> Result<()>;
}

/// Production transport using `curl` with a strict 10-second timeout.
#[derive(Clone, Debug, Default)]
pub struct CurlNotifyTransport;

impl CurlNotifyTransport {
    fn resolve_url(cfg: &NotifyConfig) -> Result<Option<String>> {
        let Some(env_name) = cfg
            .url_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let url = std::env::var(env_name).map_err(|_| {
            BotsError::Denied(format!(
                "notification URL env var `{env_name}` is not set on this host"
            ))
        })?;
        if !valid_http_url(&url) {
            return Err(BotsError::Invalid(format!(
                "notification URL in `{env_name}` must be an https:// URL"
            )));
        }
        Ok(Some(url))
    }

    fn resolve_token(cfg: &NotifyConfig) -> Option<String> {
        let env_name = cfg
            .token_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        std::env::var(env_name)
            .ok()
            .filter(|v| !v.trim().is_empty())
    }
}

/// Build the JSON or text payload for `format`.
pub fn format_payload(cfg: &NotifyConfig, n: &Notification) -> (String, &'static str) {
    let link = n
        .url
        .as_deref()
        .or(cfg.dashboard_url.as_deref())
        .filter(|u| !u.trim().is_empty());
    match cfg.format {
        NotifyFormat::Ntfy => {
            let body = match link {
                Some(u) => format!("{}\n{u}", n.body),
                None => n.body.clone(),
            };
            (body, "text/plain; charset=utf-8")
        }
        NotifyFormat::Discord => {
            let content = match link {
                Some(u) => format!("**{}**\n{}\n{u}", n.title, n.body),
                None => format!("**{}**\n{}", n.title, n.body),
            };
            (
                serde_json::json!({ "content": content }).to_string(),
                "application/json",
            )
        }
        NotifyFormat::Slack => {
            let text = match link {
                Some(u) => format!("*{}*\n{}\n{u}", n.title, n.body),
                None => format!("*{}*\n{}", n.title, n.body),
            };
            (
                serde_json::json!({ "text": text }).to_string(),
                "application/json",
            )
        }
        NotifyFormat::GenericJson => (
            serde_json::json!({
                "id": n.id,
                "bot_id": n.bot_id,
                "task_id": n.task_id,
                "event_kind": n.event_kind,
                "title": n.title,
                "body": n.body,
                "url": link,
                "created_at_ms": n.created_at_ms,
            })
            .to_string(),
            "application/json",
        ),
    }
}

impl NotifyTransport for CurlNotifyTransport {
    fn send(&self, cfg: &NotifyConfig, n: &Notification) -> Result<()> {
        let Some(url) = Self::resolve_url(cfg)? else {
            // Notification channel not configured for this bot: treat as delivered no-op.
            return Ok(());
        };
        let (payload, content_type) = format_payload(cfg, n);
        let mut cmd = Command::new("curl");
        cmd.args([
            "-fsS",
            "--max-time",
            "10",
            "--connect-timeout",
            "5",
            "-X",
            "POST",
            "-H",
            &format!("Content-Type: {content_type}"),
        ]);
        if cfg.format == NotifyFormat::Ntfy {
            cmd.args(["-H", &format!("Title: {}", n.title)]);
            if let Some(link) = n.url.as_deref().or(cfg.dashboard_url.as_deref()) {
                cmd.args(["-H", &format!("Click: {link}")]);
            }
            if matches!(
                n.event_kind.as_str(),
                "release_failed" | "release_rolled_back" | "task_failed"
            ) {
                cmd.args(["-H", "Priority: high"]);
            }
        }
        if let Some(token) = Self::resolve_token(cfg) {
            cmd.args(["-H", &format!("Authorization: Bearer {token}")]);
        }
        cmd.args(["--data-binary", "@-", &url])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| BotsError::Process(format!("could not spawn curl for notify: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(payload.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| BotsError::Process(format!("notify curl failed: {e}")))?;
        if !out.status.success() {
            let err = crate::store::clean(&String::from_utf8_lossy(&out.stderr));
            return Err(BotsError::Process(format!("push notify failed: {err}")));
        }
        Ok(())
    }
}

/// Deliver due notifications from `bot_notifications` with backoff and retry caps.
pub fn flush_pending(conn: &Connection, transport: &dyn NotifyTransport, now: i64) -> Result<u32> {
    let mut sent = 0u32;
    for item in notifications::list_pending(conn, BATCH_LIMIT)? {
        if item.attempts > 0 && now < item.updated_at_ms + crate::controller::backoff(item.attempts)
        {
            continue;
        }
        let Ok(bot) = bots::get(conn, &item.bot_id) else {
            notifications::mark_failed_attempt(conn, &item.id, "bot not found", 1)?;
            continue;
        };
        if bot
            .cloud
            .notify
            .url_env
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            // No channel configured; mark sent so the outbox does not accumulate forever.
            notifications::mark_sent(conn, &item.id)?;
            continue;
        }
        match transport.send(&bot.cloud.notify, &item) {
            Ok(()) => {
                notifications::mark_sent(conn, &item.id)?;
                sent += 1;
            }
            Err(e) => {
                notifications::mark_failed_attempt(
                    conn,
                    &item.id,
                    &e.to_string(),
                    MAX_NOTIFY_ATTEMPTS,
                )?;
            }
        }
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_model::CloudConfig;
    use crate::db::open_in_memory;
    use crate::store::notifications::NewNotification;
    use std::sync::Mutex;

    struct FakeTransport {
        sent: Mutex<Vec<String>>,
        fail: bool,
    }

    impl NotifyTransport for FakeTransport {
        fn send(&self, _cfg: &NotifyConfig, n: &Notification) -> Result<()> {
            if self.fail {
                return Err(BotsError::Process("offline".into()));
            }
            self.sent.lock().unwrap().push(n.title.clone());
            Ok(())
        }
    }

    #[test]
    fn dedupes_and_flushes_notifications() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let mut new_bot = crate::testutil::new_bot(dir.path());
        new_bot.cloud = Some(CloudConfig {
            notify: NotifyConfig {
                url_env: Some("RECODE_TEST_NOTIFY_URL".into()),
                format: NotifyFormat::Ntfy,
                dashboard_url: Some("https://box.tail.ts.net".into()),
                ..NotifyConfig::default()
            },
            ..CloudConfig::default()
        });
        let bot = bots::create(&conn, &new_bot).unwrap();
        let n = NewNotification {
            bot_id: &bot.id,
            task_id: Some("task_1"),
            event_kind: "release_staged",
            dedupe_key: "release_staged:rel_1",
            title: "Preview ready",
            body: "Tap to promote",
            url: Some("https://staged.vercel.app"),
        };
        assert!(notifications::enqueue(&conn, &n).unwrap());
        assert!(!notifications::enqueue(&conn, &n).unwrap());

        let transport = FakeTransport {
            sent: Mutex::new(Vec::new()),
            fail: false,
        };
        let count = flush_pending(&conn, &transport, 10_000).unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            transport.sent.lock().unwrap().as_slice(),
            &["Preview ready"]
        );
        assert_eq!(notifications::count_pending(&conn).unwrap(), 0);
    }
}

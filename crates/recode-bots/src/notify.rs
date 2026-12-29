//! Outbound push notification dispatcher (`ntfy`, `Discord`, `Slack`, `generic_json`).
//!
//! Reads the webhook URL and optional bearer token from host environment variables by name so
//! secrets never enter `bots.db`. Backed by the durable `bot_notifications` outbox with retry caps.

use crate::cloud_model::{Notification, NotifyConfig, NotifyFormat, valid_http_url};
use crate::error::{BotsError, Result};
use crate::store::{bots, notifications};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const MAX_NOTIFY_ATTEMPTS: u32 = 3;
const BATCH_LIMIT: u32 = 8;

/// Default host config file holding cloud webhook/API secrets (`0600`, never in SQLite or Git).
pub fn cloud_env_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("recode").join("cloud.env"));
    }
    std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| {
        PathBuf::from(h)
            .join(".config")
            .join("recode")
            .join("cloud.env")
    })
}

fn parse_env_line(line: &str) -> Option<(&str, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let body = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
    let (key, raw_val) = body.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let val = raw_val.trim();
    let unquoted = if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
        || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
    {
        &val[1..val.len() - 1]
    } else {
        val
    };
    Some((key, unquoted.to_owned()))
}

/// Read one variable from `path` (if present and non-empty).
pub fn read_env_var_from_file(path: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut found = None;
    for line in text.lines() {
        if let Some((k, v)) = parse_env_line(line)
            && k == name
            && !v.trim().is_empty()
        {
            found = Some(v);
        }
    }
    found
}

/// Read one variable from `~/.config/recode/cloud.env` so UI updates take effect without restart.
pub fn read_cloud_env_var(name: &str) -> Option<String> {
    let path = cloud_env_path()?;
    read_env_var_from_file(&path, name)
}

/// Atomically upsert or remove key/value pairs in a `0600` env file while preserving other lines.
pub fn upsert_env_file_vars(path: &Path, pairs: &[(&str, Option<&str>)]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| BotsError::Process(format!("create config dir failed: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut out_lines: Vec<String> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for line in existing.lines() {
        if let Some((k, _)) = parse_env_line(line)
            && let Some((_, replacement)) = pairs.iter().find(|(name, _)| *name == k)
        {
            if !seen.contains(&k) {
                seen.push(k);
                if let Some(val) = replacement {
                    let clean = val.replace(['\r', '\n'], "");
                    out_lines.push(format!("{k}={clean}"));
                }
            }
            continue;
        }
        out_lines.push(line.to_owned());
    }
    for (k, replacement) in pairs {
        if !seen.contains(k)
            && let Some(val) = replacement
        {
            let clean = val.replace(['\r', '\n'], "");
            out_lines.push(format!("{k}={clean}"));
        }
    }
    let mut body = out_lines.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let tmp = path.with_extension(format!("env.tmp.{}", std::process::id()));
    std::fs::write(&tmp, body.as_bytes())
        .map_err(|e| BotsError::Process(format!("write cloud.env failed: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| BotsError::Process(format!("chmod cloud.env failed: {e}")))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| BotsError::Process(format!("replace cloud.env failed: {e}")))?;
    Ok(())
}

/// Upsert variables into `~/.config/recode/cloud.env` (`0600`).
pub fn upsert_cloud_env_vars(pairs: &[(&str, Option<&str>)]) -> Result<PathBuf> {
    let path = cloud_env_path()
        .ok_or_else(|| BotsError::Process("HOME / XDG_CONFIG_HOME is not set".into()))?;
    upsert_env_file_vars(&path, pairs)?;
    Ok(path)
}

/// Mask a webhook or topic URL so secret path segments never leak in API GET responses.
pub fn mask_url_for_display(url: &str) -> String {
    let trimmed = url.trim();
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        if let Some((host, path)) = rest.split_once('/') {
            let tail: String = path
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if tail.is_empty() {
                return format!("{scheme}://{host}/");
            }
            return format!("{scheme}://{host}/••••{tail}");
        }
        return format!("{scheme}://{rest}");
    }
    "••••".into()
}

/// Send an immediate test push notification to verify phone/webhook connectivity end-to-end.
pub fn send_test_notification(cfg: &NotifyConfig, project_name: &str) -> Result<()> {
    let n = Notification {
        id: "test_ping".into(),
        bot_id: "rebot".into(),
        task_id: None,
        event_kind: "test_ping".into(),
        dedupe_key: "test_ping".into(),
        title: format!("Recodeing ({project_name}) — Phone Alerts Connected"),
        body: "You will now be pinged here when the assistant finishes a job, opens a preview link, or needs your answer.".into(),
        url: cfg.dashboard_url.clone(),
        state: "pending".into(),
        attempts: 0,
        last_error: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    CurlNotifyTransport.send(cfg, &n)
}

/// Transport boundary for sending one push alert (injectable for deterministic tests).
pub trait NotifyTransport: Send + Sync {
    fn send(&self, cfg: &NotifyConfig, notification: &Notification) -> Result<()>;
}

/// Production transport using `curl` with a strict 10-second timeout.
#[derive(Clone, Debug, Default)]
pub struct CurlNotifyTransport;

impl CurlNotifyTransport {
    fn resolve_var(env_name: &str) -> Option<String> {
        read_cloud_env_var(env_name).or_else(|| {
            std::env::var(env_name)
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
    }

    fn resolve_url(cfg: &NotifyConfig) -> Result<Option<String>> {
        let Some(env_name) = cfg
            .url_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let url = Self::resolve_var(env_name).ok_or_else(|| {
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
        Self::resolve_var(env_name)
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
        let mut cmd = recode_tape::checkout::curl_command();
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

    #[test]
    fn cloud_env_upsert_preserves_comments_and_masks_urls() {
        let dir = tempfile::tempdir().unwrap();
        let env_path = dir.path().join("cloud.env");
        std::fs::write(&env_path, "# keep comment\nVERCEL_TOKEN=tok_keep\n").unwrap();
        upsert_env_file_vars(
            &env_path,
            &[
                (
                    "RECODE_NOTIFY_URL",
                    Some("https://ntfy.sh/recode-secret-9f2a"),
                ),
                ("RECODE_NOTIFY_TOKEN", Some("tk_123")),
            ],
        )
        .unwrap();
        assert_eq!(
            read_env_var_from_file(&env_path, "RECODE_NOTIFY_URL").as_deref(),
            Some("https://ntfy.sh/recode-secret-9f2a")
        );
        assert_eq!(
            read_env_var_from_file(&env_path, "VERCEL_TOKEN").as_deref(),
            Some("tok_keep")
        );
        assert_eq!(
            mask_url_for_display("https://ntfy.sh/recode-secret-9f2a"),
            "https://ntfy.sh/••••9f2a"
        );
        upsert_env_file_vars(&env_path, &[("RECODE_NOTIFY_TOKEN", None)]).unwrap();
        assert!(read_env_var_from_file(&env_path, "RECODE_NOTIFY_TOKEN").is_none());
    }
}

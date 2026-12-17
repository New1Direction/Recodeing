//! The Slack boundary. The `slack_mentions` trigger reads a channel and replies in threads only
//! through [`Slack`], so tests use [`FakeSlack`] and never touch the network. [`SlackHttp`] calls
//! Slack's Web API with a bot token read from the environment variable the trigger names (see
//! [`crate::http::secret`]). The token is never stored, logged or put on a command line.

use crate::error::{BotsError, Result};
use crate::http::{self, Method, Request};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

pub const API_BASE: &str = "https://slack.com/api";
/// Messages read per poll.
pub const MAX_MESSAGES: usize = 100;

/// One top-level message in a channel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackMessage {
    /// Slack's id for the message, such as `1765000000.000100`.
    pub ts: String,
    /// The author's user id, when a person wrote it.
    pub user: String,
    pub text: String,
    /// Written by an app or bot (including this one).
    pub from_bot: bool,
}

pub trait Slack: Send + Sync {
    /// The user id the token belongs to (`auth.test`), to recognise mentions of it.
    fn bot_user(&self, secret_env: &str) -> Result<String>;
    /// Top-level messages in `channel` newer than `oldest` (a Slack timestamp), newest first,
    /// at most [`MAX_MESSAGES`]. Replies inside threads are not included.
    fn history(&self, secret_env: &str, channel: &str, oldest: &str) -> Result<Vec<SlackMessage>>;
    /// Post `text` in the thread of message `thread_ts`. The caller sends it once and reports a
    /// failure; it is not retried, because a failed post may still have arrived.
    fn reply(&self, secret_env: &str, channel: &str, thread_ts: &str, text: &str) -> Result<()>;
}

/// A Slack conversation id such as `C0123ABCD` (public) or `G0123ABCD` (private).
pub fn valid_channel(channel: &str) -> bool {
    (9..=24).contains(&channel.len())
        && channel.starts_with(['C', 'G'])
        && channel
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Whether `text` mentions user `user_id` (`<@U123>` or `<@U123|name>`).
pub fn mentions(text: &str, user_id: &str) -> bool {
    !user_id.is_empty()
        && (text.contains(&format!("<@{user_id}>")) || text.contains(&format!("<@{user_id}|")))
}

/// A time in milliseconds as a Slack timestamp (`seconds.micros`).
pub fn ts_from_ms(ms: i64) -> String {
    let ms = ms.max(0);
    format!("{}.{:06}", ms / 1000, (ms % 1000) * 1000)
}

fn valid_ts(ts: &str) -> bool {
    !ts.is_empty() && ts.len() <= 32 && ts.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// Slack's error, or the HTTP status when it says nothing.
fn check(status: u16, body: &str) -> Result<serde_json::Value> {
    let value: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let ok = value
        .as_ref()
        .and_then(|v| v.get("ok"))
        .and_then(|o| o.as_bool())
        .unwrap_or(false);
    match value {
        Some(v) if status == 200 && ok => Ok(v),
        other => {
            let error = other
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(|e| e.as_str())
                .map(crate::store::clean);
            Err(BotsError::Slack(match (error, status) {
                (Some(e), _) => e,
                (None, 429) => {
                    "Slack is limiting requests (HTTP 429); trying again next check".into()
                }
                (None, s) => format!("Slack answered HTTP {s}"),
            }))
        }
    }
}

#[derive(Deserialize)]
struct RawMessage {
    #[serde(default)]
    ts: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    text: String,
    bot_id: Option<String>,
    subtype: Option<String>,
}

pub(crate) fn parse_auth(status: u16, body: &str) -> Result<String> {
    let value = check(status, body)?;
    value
        .get("user_id")
        .and_then(|u| u.as_str())
        .filter(|u| !u.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| BotsError::Slack("auth.test returned no user id".into()))
}

pub(crate) fn parse_history(status: u16, body: &str) -> Result<Vec<SlackMessage>> {
    let value = check(status, body)?;
    let raw: Vec<RawMessage> = serde_json::from_value(
        value
            .get("messages")
            .cloned()
            .unwrap_or(serde_json::Value::Array(Vec::new())),
    )?;
    Ok(raw
        .into_iter()
        // Joins, topic changes and similar carry a subtype; a broadcast thread reply is a message.
        .filter(|m| {
            matches!(
                m.subtype.as_deref(),
                None | Some("thread_broadcast") | Some("bot_message")
            )
        })
        .filter(|m| valid_ts(&m.ts))
        .take(MAX_MESSAGES)
        .map(|m| SlackMessage {
            from_bot: m.bot_id.is_some() || m.subtype.as_deref() == Some("bot_message"),
            ts: m.ts,
            user: m.user,
            text: m.text,
        })
        .collect())
}

/// Slack's Web API over HTTPS (through `curl`; see [`crate::http`]).
#[derive(Clone, Debug, Default)]
pub struct SlackHttp;

impl SlackHttp {
    fn call(
        secret_env: &str,
        method: Method,
        url: &str,
        json: Option<&str>,
    ) -> Result<http::Response> {
        let token = http::secret(secret_env).map_err(BotsError::Slack)?;
        let authorization = format!("Bearer {token}");
        http::send(&Request {
            method,
            url,
            authorization: &authorization,
            json,
        })
        .map_err(BotsError::Slack)
    }
}

impl Slack for SlackHttp {
    fn bot_user(&self, secret_env: &str) -> Result<String> {
        let answer = Self::call(
            secret_env,
            Method::Get,
            &format!("{API_BASE}/auth.test"),
            None,
        )?;
        parse_auth(answer.status, &answer.body)
    }

    fn history(&self, secret_env: &str, channel: &str, oldest: &str) -> Result<Vec<SlackMessage>> {
        if !valid_channel(channel) || !valid_ts(oldest) {
            return Err(BotsError::invalid("a Slack channel id and time are needed"));
        }
        let url = format!(
            "{API_BASE}/conversations.history?channel={channel}&oldest={oldest}&limit={MAX_MESSAGES}"
        );
        let answer = Self::call(secret_env, Method::Get, &url, None)?;
        parse_history(answer.status, &answer.body)
    }

    fn reply(&self, secret_env: &str, channel: &str, thread_ts: &str, text: &str) -> Result<()> {
        if !valid_channel(channel) || !valid_ts(thread_ts) {
            return Err(BotsError::invalid(
                "a Slack channel id and thread are needed",
            ));
        }
        let body = serde_json::to_string(&serde_json::json!({
            "channel": channel,
            "thread_ts": thread_ts,
            "text": text,
            "unfurl_links": false,
        }))?;
        let answer = Self::call(
            secret_env,
            Method::Post,
            &format!("{API_BASE}/chat.postMessage"),
            Some(&body),
        )?;
        check(answer.status, &answer.body).map(|_| ())
    }
}

/// In-memory Slack for tests.
#[derive(Debug, Default)]
pub struct FakeSlack {
    pub state: Mutex<FakeSlackState>,
}

#[derive(Debug, Default)]
pub struct FakeSlackState {
    /// The bot's own user id (`UBOT` when empty).
    pub user_id: String,
    /// `(channel, message)`, oldest first.
    pub messages: Vec<(String, SlackMessage)>,
    /// `(channel, thread_ts, text)` for every reply posted.
    pub replies: Vec<(String, String, String)>,
    pub fail_history: bool,
    pub fail_reply: bool,
}

impl FakeSlack {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, FakeSlackState>> {
        self.state
            .lock()
            .map_err(|_| BotsError::Slack("fake Slack lock poisoned".into()))
    }

    pub fn post(&self, channel: &str, message: SlackMessage) -> Result<()> {
        self.lock()?.messages.push((channel.to_owned(), message));
        Ok(())
    }

    pub fn replies(&self) -> Result<Vec<(String, String, String)>> {
        Ok(self.lock()?.replies.clone())
    }

    pub fn set_fail_reply(&self, fail: bool) -> Result<()> {
        self.lock()?.fail_reply = fail;
        Ok(())
    }
}

impl Slack for FakeSlack {
    fn bot_user(&self, _secret_env: &str) -> Result<String> {
        let state = self.lock()?;
        Ok(if state.user_id.is_empty() {
            "UBOT".to_owned()
        } else {
            state.user_id.clone()
        })
    }

    fn history(&self, _secret_env: &str, channel: &str, oldest: &str) -> Result<Vec<SlackMessage>> {
        let state = self.lock()?;
        if state.fail_history {
            return Err(BotsError::Slack("simulated history failure".into()));
        }
        let oldest: f64 = oldest.parse().unwrap_or(0.0);
        Ok(state
            .messages
            .iter()
            .rev()
            .filter(|(c, m)| c == channel && m.ts.parse::<f64>().unwrap_or(0.0) > oldest)
            .map(|(_, m)| m.clone())
            .take(MAX_MESSAGES)
            .collect())
    }

    fn reply(&self, _secret_env: &str, channel: &str, thread_ts: &str, text: &str) -> Result<()> {
        let mut state = self.lock()?;
        if state.fail_reply {
            return Err(BotsError::Slack("simulated reply failure".into()));
        }
        state
            .replies
            .push((channel.to_owned(), thread_ts.to_owned(), text.to_owned()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_channels_and_times() {
        assert!(mentions("hey <@UBOT> fix the build", "UBOT"));
        assert!(mentions("<@UBOT|keeper> look", "UBOT"));
        assert!(!mentions("hey <@UOTHER>", "UBOT"));
        assert!(!mentions("anything", ""));
        assert!(valid_channel("C0123ABCD"));
        assert!(valid_channel("G0123ABCD"));
        assert!(!valid_channel("#general"));
        assert!(!valid_channel("C01&x=1"));
        assert_eq!(ts_from_ms(1_765_000_000_123), "1765000000.123000");
    }

    #[test]
    fn answers_parse_and_slack_errors_are_kept() {
        assert_eq!(
            parse_auth(200, r#"{"ok": true, "user_id": "UBOT", "bot_id": "B1"}"#).unwrap(),
            "UBOT"
        );
        let err = parse_auth(200, r#"{"ok": false, "error": "invalid_auth"}"#).unwrap_err();
        assert!(err.to_string().contains("invalid_auth"), "{err}");
        assert!(parse_history(429, "").is_err());
        let body = r#"{"ok": true, "messages": [
            {"type": "message", "user": "U1", "text": "<@UBOT> fix it", "ts": "1765000001.000100"},
            {"type": "message", "subtype": "channel_join", "user": "U2", "text": "joined", "ts": "1765000002.000100"},
            {"type": "message", "bot_id": "B9", "text": "<@UBOT> from a bot", "ts": "1765000003.000100"}]}"#;
        let messages = parse_history(200, body).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(!messages[0].from_bot);
        assert!(messages[1].from_bot);
    }
}

//! Model gateway: the only place the API key exists.

use super::excerpt;
use crate::host::Host;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub(super) fn provider() -> Result<(&'static str, &'static str)> {
    match std::env::var("ORBD_MODEL_PROVIDER")
        .as_deref()
        .unwrap_or("openrouter")
    {
        "openrouter" => Ok(("OPENROUTER_API_KEY", "https://openrouter.ai/api/v1")),
        "anthropic" => Ok(("ANTHROPIC_API_KEY", "https://api.anthropic.com/v1")),
        other => bail!("unknown model provider {other:?}; expected openrouter or anthropic"),
    }
}

pub fn base_url() -> Result<String> {
    let (_, default) = provider()?;
    Ok(std::env::var("ORBD_MODEL_BASE_URL").unwrap_or_else(|_| default.to_string()))
}

/// The provider key lives only on the host: agentd's environment or the
/// host credential store (never the orb secret store, never an orb).
fn api_key(home: &Path, name: &str) -> Option<String> {
    if let Ok(k) = std::env::var(name)
        && !k.is_empty()
    {
        return Some(k);
    }
    Host::open(home).ok()?.credential(name)
}

fn key_allowed_for(base: &str, trusted: &str) -> bool {
    base == trusted
        || base.starts_with(&format!("{trusted}/"))
        || std::env::var("ORBD_ALLOW_KEY_TO_CUSTOM_BASE").as_deref() == Ok("1")
}

static PRICES: OnceLock<Mutex<std::collections::HashMap<String, Option<(f64, f64)>>>> =
    OnceLock::new();

/// USD per token (prompt, completion): ORBD_PRICE_*_PER_MTOK overrides,
/// else the provider's public model list (`GET {base}/models`).
pub fn pricing(model: &str) -> Option<(f64, f64)> {
    let env = |k: &str| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
    };
    if let (Some(i), Some(o)) = (
        env("ORBD_PRICE_IN_PER_MTOK"),
        env("ORBD_PRICE_OUT_PER_MTOK"),
    ) {
        return Some((i / 1e6, o / 1e6));
    }
    // Anthropic's compatibility API reports tokens, not prices or USD cost.
    // Require explicit prices for both reservations and usage accounting.
    if provider().ok()?.0 == "ANTHROPIC_API_KEY" {
        return None;
    }
    let cache = PRICES.get_or_init(|| Mutex::new(Default::default()));
    if let Some(p) = cache.lock().unwrap().get(model) {
        return *p;
    }
    let fetched = (|| -> Option<(f64, f64)> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        let mut r = agent
            .get(format!("{}/models", base_url().ok()?.trim_end_matches('/')))
            .call()
            .ok()?;
        let v: Value = serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()?;
        let m = v["data"].as_array()?.iter().find(|m| m["id"] == model)?;
        let num = |x: &Value| {
            x.as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or(x.as_f64())
        };
        Some((
            num(&m["pricing"]["prompt"])?,
            num(&m["pricing"]["completion"])?,
        ))
    })();
    cache.lock().unwrap().insert(model.to_string(), fetched);
    fetched
}

pub fn call(home: &Path, body: &Value) -> Result<Value> {
    if std::env::var("ORBD_MODEL_ONLY")
        .is_ok_and(|model| body["model"].as_str() != Some(model.as_str()))
    {
        bail!(
            "model differs from the workbench's priced model; select it in Setup before starting work"
        );
    }
    let (credential, trusted) = provider()?;
    if credential == "ANTHROPIC_API_KEY" && pricing(body["model"].as_str().unwrap_or("")).is_none()
    {
        bail!(
            "Anthropic requires ORBD_PRICE_IN_PER_MTOK and ORBD_PRICE_OUT_PER_MTOK; refusing unpriced model calls"
        );
    }
    let base = base_url()?;
    let key = api_key(home, credential).filter(|_| key_allowed_for(&base, trusted));
    if key.is_none() && (base == trusted || base.starts_with(&format!("{trusted}/"))) {
        bail!("no provider API key configured (orbd host credential set {credential})");
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut req = agent
        .post(format!("{}/chat/completions", base.trim_end_matches('/')))
        .header("X-Title", "orbd")
        .header("HTTP-Referer", "https://github.com/orbd");
    if let Some(k) = key {
        req = req.header("Authorization", format!("Bearer {k}"));
        if credential == "ANTHROPIC_API_KEY"
            && let Ok(workspace) = std::env::var("ANTHROPIC_WORKSPACE_ID")
            && !workspace.is_empty()
        {
            req = req.header("anthropic-workspace-id", workspace);
        }
    }
    let mut resp = req
        .send_json(body)
        .map_err(|e| anyhow!("model request failed: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| anyhow!("reading model response: {e}"))?;
    if status != 200 {
        bail!("model upstream HTTP {status}: {}", excerpt(&text, 500));
    }
    let v: Value = serde_json::from_str(&text)
        .with_context(|| format!("model response is not JSON: {}", excerpt(&text, 200)))?;
    if let Some(err) = v.get("error") {
        bail!("model upstream error: {err}");
    }
    if v["choices"][0]["message"].is_null() {
        bail!("model response has no message: {}", excerpt(&text, 300));
    }
    Ok(v)
}

/// Cost from OpenRouter's `usage.cost`, else optional per-Mtok prices.
pub fn cost(usage: &Value) -> f64 {
    if let Some(c) = usage["cost"].as_f64() {
        return c;
    }
    let p_in: f64 = std::env::var("ORBD_PRICE_IN_PER_MTOK")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let p_out: f64 = std::env::var("ORBD_PRICE_OUT_PER_MTOK")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    usage["prompt_tokens"].as_f64().unwrap_or(0.0) * p_in / 1e6
        + usage["completion_tokens"].as_f64().unwrap_or(0.0) * p_out / 1e6
}

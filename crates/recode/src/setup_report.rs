//! What `recode setup --check` prints: the keys that are set, the model servers on this machine and
//! the commands to start with.

use crate::optional::Feature;
use crate::providers::non_empty_env;
use recode_core::paths::Dirs;

/// The names of the models a local server lists, or `None` when nothing answers.
pub(crate) async fn probe_loopback_models(
    host_port: &str,
    path: &str,
    array_key: &str,
    name_key: &str,
) -> Option<Vec<String>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let timeout = std::time::Duration::from_millis(750);
    let mut stream = tokio::time::timeout(timeout, tokio::net::TcpStream::connect(host_port))
        .await
        .ok()?
        .ok()?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    tokio::time::timeout(timeout, stream.write_all(request.as_bytes()))
        .await
        .ok()?
        .ok()?;
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(
        timeout,
        (&mut stream).take(128 * 1024).read_to_end(&mut raw),
    )
    .await;
    let text = std::str::from_utf8(&raw).ok()?;
    let body = text.split_once("\r\n\r\n")?.1;
    let parsed: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    let models = parsed.get(array_key)?.as_array()?;
    Some(
        models
            .iter()
            .filter_map(|model| model.get(name_key)?.as_str().map(str::to_owned))
            .collect(),
    )
}

/// Models shown on one line of the setup report before the rest are counted.
const SETUP_MODELS_SHOWN: usize = 3;

/// Quick-start commands are padded to one column up to this width.
const SETUP_COMMAND_COLUMN: usize = 44;

/// The longest model name the setup report prints.
const SETUP_MODEL_NAME_MAX: usize = 128;

/// A model name a local server reported that is safe to print and to paste into a shell: letters,
/// digits and `._:/@+-` only. Others are counted, never shown.
fn is_plain_model_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= SETUP_MODEL_NAME_MAX
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/@+-".contains(c))
}

/// The first model in `models` that can chat: plain, and not an embedding model.
fn first_chat_model(models: &[String]) -> Option<&str> {
    models
        .iter()
        .map(String::as_str)
        .find(|name| is_plain_model_name(name) && !name.to_ascii_lowercase().contains("embed"))
}

/// "running on …: a, b, c and 2 more", or how to get a first model.
fn local_server_line(name: &str, host_port: &str, models: Option<&[String]>, pull: &str) -> String {
    let Some(models) = models else {
        return format!("  {name:<15} not detected on {host_port}");
    };
    if models.is_empty() {
        return format!("  {name:<15} running on {host_port}, no models yet ({pull})");
    }
    let shown: Vec<&str> = models
        .iter()
        .map(String::as_str)
        .filter(|model| is_plain_model_name(model))
        .take(SETUP_MODELS_SHOWN)
        .collect();
    let rest = models.len() - shown.len();
    match (shown.is_empty(), rest) {
        (true, _) => format!("  {name:<15} running on {host_port}: {rest} models"),
        (false, 0) => format!("  {name:<15} running on {host_port}: {}", shown.join(", ")),
        (false, _) => format!(
            "  {name:<15} running on {host_port}: {} and {rest} more",
            shown.join(", ")
        ),
    }
}

fn secret_status(
    dirs: Option<&Dirs>,
    lockbox: &std::collections::BTreeMap<String, String>,
    keys: &[&str],
) -> &'static str {
    for key in keys {
        if non_empty_env(key).is_some() {
            return "configured (env)";
        }
        if lockbox.get(*key).is_some_and(|v| !v.trim().is_empty())
            || recode_ext::secrets::resolve(dirs, key).is_some()
        {
            return "configured (lockbox)";
        }
    }
    "missing"
}

pub(crate) fn format_setup_report(
    dirs: Option<&Dirs>,
    ollama_models: Option<&[String]>,
    lmstudio_models: Option<&[String]>,
) -> String {
    let lockbox = dirs.map(recode_ext::secrets::load).unwrap_or_default();
    let providers = [
        (
            "Anthropic",
            &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"][..],
        ),
        ("OpenAI", &["OPENAI_API_KEY"][..]),
        ("Google Gemini", &["GEMINI_API_KEY", "GOOGLE_API_KEY"][..]),
        ("DeepSeek", &["DEEPSEEK_API_KEY"][..]),
        ("OpenRouter", &["OPENROUTER_API_KEY"][..]),
    ];
    let mut lines = Vec::new();
    lines.push("Recodeing Setup Check".to_string());
    lines.push("---------------------".to_string());
    lines.push("Cloud Providers:".to_string());
    for (name, keys) in providers {
        let status = secret_status(dirs, &lockbox, keys);
        lines.push(format!("  {name:<15} {status}  ({})", keys.join(" / ")));
    }
    lines.push(String::new());
    lines.push("Local Model Servers:".to_string());
    lines.push(local_server_line(
        "Ollama",
        "127.0.0.1:11434",
        ollama_models,
        "ollama pull <model>",
    ));
    lines.push(local_server_line(
        "LM Studio",
        "127.0.0.1:1234",
        lmstudio_models,
        "load one in LM Studio",
    ));
    let window = recode_llm::SUGGESTED_LOCAL_CONTEXT_TOKENS;
    if ollama_models.is_some() {
        lines.push(format!(
            "  Ollama often gives a model only 4096 tokens of context, too few for Recodeing: start it with OLLAMA_CONTEXT_LENGTH={window}, or set the context length in the Ollama app's settings."
        ));
    }
    if lmstudio_models.is_some() {
        lines.push(format!(
            "  In LM Studio, raise the model's context length to at least {window} tokens."
        ));
    }
    // The local connection asks Ollama's port unless RECODE_LOCAL_CHAT_URL names another.
    let local_command = match (
        ollama_models.and_then(first_chat_model),
        lmstudio_models.and_then(first_chat_model),
    ) {
        (Some(model), _) => format!("recode --provider local --model {model}"),
        (None, Some(model)) => format!(
            "RECODE_LOCAL_CHAT_URL=http://127.0.0.1:1234/v1 recode --provider local --model {model}"
        ),
        (None, None) => "recode --provider local --model <m>".to_string(),
    };
    let mut quick_start = vec![
        ("recode --provider anthropic".to_string(), "Claude"),
        ("recode --provider openai".to_string(), "OpenAI"),
        ("recode --provider gemini".to_string(), "Google Gemini"),
        (local_command, "Ollama / LM Studio"),
    ];
    if Feature::Dashboard.is_built() {
        quick_start.push((
            "recode dashboard --demo".to_string(),
            "Instant Browser OS walkthrough",
        ));
    }
    let width = quick_start
        .iter()
        .map(|(command, _)| command.len())
        .filter(|&len| len <= SETUP_COMMAND_COLUMN)
        .max()
        .unwrap_or(0);
    lines.push(String::new());
    lines.push("Quick Start:".to_string());
    for (command, what) in &quick_start {
        lines.push(format!("  {command:<width$}  # {what}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quick_start_names_the_demo_only_when_the_dashboard_is_built() {
        let report = format_setup_report(None, None, None);
        assert_eq!(
            report.contains("recode dashboard"),
            Feature::Dashboard.is_built(),
            "{report}"
        );
        assert!(report.contains("recode --provider anthropic"), "{report}");
    }

    #[test]
    fn setup_check_names_local_models_and_the_command_to_start_one() {
        let models = ["qwen3:8b".to_string(), "llama3.2:3b".to_string()];
        let report = format_setup_report(None, Some(&models), None);
        assert!(report.contains("running on 127.0.0.1:11434: qwen3:8b, llama3.2:3b"));
        assert!(report.contains("recode --provider local --model qwen3:8b "));
        assert!(report.contains("OLLAMA_CONTEXT_LENGTH=32768"), "{report}");

        let studio = format_setup_report(None, None, Some(&["qwen/qwen3-8b".to_string()]));
        assert!(
                studio.contains(
                    "RECODE_LOCAL_CHAT_URL=http://127.0.0.1:1234/v1 recode --provider local --model qwen/qwen3-8b "
                ),
                "the local connection defaults to Ollama's port: {studio}"
            );
        assert!(
            studio.contains("raise the model's context length"),
            "{studio}"
        );

        let empty = format_setup_report(None, Some(&[]), None);
        assert!(empty.contains("running on 127.0.0.1:11434, no models yet (ollama pull <model>)"));
        assert!(empty.contains("recode --provider local --model <m>"));

        let many: Vec<String> = (1..=5).map(|n| format!("m{n}")).collect();
        let report = format_setup_report(None, Some(&many), None);
        assert!(report.contains(": m1, m2, m3 and 2 more"), "{report}");

        let with_embedder = [
            "nomic-embed-text:latest".to_string(),
            "qwen3:8b".to_string(),
        ];
        let report = format_setup_report(None, Some(&with_embedder), None);
        assert!(report.contains("nomic-embed-text:latest, qwen3:8b"));
        assert!(
            report.contains("--model qwen3:8b "),
            "an embedding model cannot chat: {report}"
        );

        // A server's model names reach the terminal and a command to paste: only plain ones do.
        let odd = [
            "evil\u{1b}[2J".to_string(),
            "a b;rm".to_string(),
            "ok:1".to_string(),
        ];
        let report = format_setup_report(None, Some(&odd), None);
        assert!(
            !report.contains('\u{1b}') && !report.contains(";rm"),
            "{report}"
        );
        assert!(report.contains(": ok:1 and 2 more"), "{report}");
        assert!(report.contains("--model ok:1 "), "{report}");

        let nothing = format_setup_report(None, None, None);
        assert!(
            !nothing.contains("context window"),
            "no local server, no advice: {nothing}"
        );
    }
}

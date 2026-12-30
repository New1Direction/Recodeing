//! `recode setup`: what the command starts, and its API-key choice, which saves one key to the
//! lockbox.

use crate::optional::Feature;
use crate::setup_report::{format_setup_report, probe_loopback_models};
use crate::{ProviderArg, hidden_input, sign_in};
use anyhow::{Context, Result};
use recode_core::paths::Dirs;
use std::io::{self, BufRead, IsTerminal, Write};

pub async fn prompt_and_store_secret(dirs: &Dirs, key_name: &str) -> Result<bool> {
    let prompt = format!("Paste {key_name} (hidden, press Enter to skip): ");
    let secret = match hidden_input::read_hidden_line(&prompt, key_name).await? {
        hidden_input::HiddenLine::Entered(line) => line,
        hidden_input::HiddenLine::Interrupted => {
            println!();
            std::process::exit(130);
        }
    };
    if !secret.ends_with('\n') {
        println!();
    }
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        println!("Skipped {key_name} (empty input).");
        return Ok(false);
    }
    recode_ext::secrets::set(dirs, key_name, Some(trimmed)).map_err(anyhow::Error::msg)?;
    println!(
        "Saved {key_name} ({} characters) to {}.",
        trimmed.chars().count(),
        dirs.secrets_file().display()
    );
    Ok(true)
}

/// Ask for one key and save it. Returns the connection that key is for, when one was saved and it
/// is a single connection (the dual-model choice prints its own next step and returns `None`).
pub async fn run_interactive_key_setup(dirs: &Dirs) -> Result<Option<ProviderArg>> {
    println!();
    println!(
        "Save API key(s) to your 0600 lockbox ({}):",
        dirs.secrets_file().display()
    );
    println!("  1) Anthropic (ANTHROPIC_API_KEY)");
    println!("  2) OpenAI (OPENAI_API_KEY)");
    println!("  3) Google Gemini (GEMINI_API_KEY)");
    println!("  4) DeepSeek (DEEPSEEK_API_KEY — V4.1 Flash 1214)");
    println!("  5) OpenRouter (OPENROUTER_API_KEY)");
    println!(
        "  6) Two models together: an Anthropic and a Gemini key ({})",
        recode_llm::offers::LEAD_PAIR.names()
    );
    print!("Select 1-6 to save keys (or press Enter to finish): ");
    io::stdout().flush()?;

    let mut choice = String::new();
    io::stdin().lock().read_line(&mut choice)?;
    if choice.trim() == "6" {
        let saved_claude = prompt_and_store_secret(dirs, "ANTHROPIC_API_KEY").await?;
        let saved_gemini = prompt_and_store_secret(dirs, "GEMINI_API_KEY").await?;
        if saved_claude || saved_gemini {
            println!(
                "{}",
                Feature::Dashboard.advice(
                    "Next: run `recode --pair opus+neon` (terminal) or `recode open --pair opus+neon` (desktop app).",
                    "Next: run `recode --pair opus+neon`."
                )
            );
        }
        return Ok(None);
    }
    let (key_name, provider) = match choice.trim() {
        "1" => ("ANTHROPIC_API_KEY", ProviderArg::Anthropic),
        "2" => ("OPENAI_API_KEY", ProviderArg::Openai),
        "3" => ("GEMINI_API_KEY", ProviderArg::Gemini),
        "4" => ("DEEPSEEK_API_KEY", ProviderArg::Deepseek),
        "5" => ("OPENROUTER_API_KEY", ProviderArg::Openrouter),
        _ => return Ok(None),
    };

    if !prompt_and_store_secret(dirs, key_name).await? {
        return Ok(None);
    }
    if provider == ProviderArg::Openrouter {
        println!("Next: run `recode --provider openrouter --model <model-id>`.");
    }
    Ok(Some(provider))
}

pub(crate) async fn run_setup(check: bool, auto: bool) -> Result<()> {
    if auto {
        let dirs = Dirs::from_env().context("cannot find the user directories")?;
        let cwd = std::env::current_dir().context("cannot read the current folder")?;
        if !sign_in::auto(&dirs, &cwd, &sign_in::Tools::default()).await? {
            std::process::exit(1);
        }
        return Ok(());
    }
    if !check
        && io::stdin().is_terminal()
        && let Ok(dirs) = Dirs::from_env()
    {
        let cwd = std::env::current_dir().context("cannot read the current folder")?;
        return sign_in::setup(&dirs, &cwd, &sign_in::Tools::default()).await;
    }
    let dirs = Dirs::from_env().ok();
    let (ollama, lmstudio) = tokio::join!(
        probe_loopback_models("127.0.0.1:11434", "/api/tags", "models", "name"),
        probe_loopback_models("127.0.0.1:1234", "/v1/models", "data", "id"),
    );
    println!(
        "{}",
        format_setup_report(dirs.as_ref(), ollama.as_deref(), lmstudio.as_deref())
    );

    Ok(())
}

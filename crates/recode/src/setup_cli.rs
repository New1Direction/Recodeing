//! Interactive `recode setup` lockbox key wizard.

use crate::hidden_input;
use anyhow::Result;
use recode_core::paths::Dirs;
use std::io::{self, BufRead, Write};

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

pub async fn run_interactive_key_setup(dirs: &Dirs) -> Result<()> {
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
    println!("  6) SOTA Dual-Model Setup: Claude + Google Gemini (Opus 5.5 + Gemini 4 Neon)");
    println!(
        "  (Subscriptions: connect Claude plan (`claude auth login`), Gemini plan (`gemini`), or ChatGPT plan in `recode open` -> Models)"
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
                "Next: run `recode --pair opus+neon` (terminal) or `recode open --pair opus+neon` (desktop app)."
            );
        }
        return Ok(());
    }
    let key_name = match choice.trim() {
        "1" => "ANTHROPIC_API_KEY",
        "2" => "OPENAI_API_KEY",
        "3" => "GEMINI_API_KEY",
        "4" => "DEEPSEEK_API_KEY",
        "5" => "OPENROUTER_API_KEY",
        _ => return Ok(()),
    };

    if !prompt_and_store_secret(dirs, key_name).await? {
        return Ok(());
    }
    let next_hint = match key_name {
        "ANTHROPIC_API_KEY" => "Next: run `recode` (terminal) or `recode open` (desktop app).",
        "OPENAI_API_KEY" => "Next: run `recode --provider openai` in your project.",
        "GEMINI_API_KEY" => "Next: run `recode --provider gemini` in your project.",
        "DEEPSEEK_API_KEY" => {
            "Next: run `recode --provider deepseek` in your project (`deepseek-flash` = V4.1 Flash 1214)."
        }
        "OPENROUTER_API_KEY" => "Next: run `recode --provider openrouter --model <model-id>`.",
        _ => "Next: run `recode` in your project.",
    };
    println!("{next_hint}");
    Ok(())
}

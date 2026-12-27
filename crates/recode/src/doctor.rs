//! `recode --doctor`: what is set up on this machine, found without contacting a model. Which provider,
//! key and model are named comes from the functions that a run uses, so that the two cannot differ.

use crate::args::Args;
use crate::flags::ProviderArg;
use crate::install_info::{print_channel_and_deploy_readiness, print_local_install_summary};
use crate::optional;
use crate::providers::{ModelChoice, Pair, make_provider_with_settings, resolve_model};
use crate::run_settings::{Folders, RunSettings};
use crate::terminal::terminal_safe;
use anyhow::Result;
use recode_core::config::Settings;
use recode_llm::connect::ConnectError;
use std::path::Path;

const NONE_CHOSEN: &str = "Provider: none chosen yet. A run looks for a Claude, ChatGPT or Gemini plan you are signed in to on this computer. `recode setup` chooses one, or takes a key.";

pub(crate) fn run(args: &Args) -> Result<()> {
    print_local_readiness(args);
    let caps = recode_ffi::probe_jail()?;
    println!("Command sandbox: {}", terminal_safe(&caps.mechanism));
    println!("{}", terminal_safe(&caps.detail));
    println!(
        "Write confinement: {}; network denial: {}; loopback-only networking: {}",
        caps.fs_confine, caps.net_deny, caps.net_loopback
    );
    println!("{}", optional::build_line());
    println!(
        "This probes only the native jail. VM checks require an explicit --swarm-vm configuration.\nCredential validity, model availability and network connectivity were not verified; no model call was made."
    );
    Ok(())
}

fn print_local_readiness(args: &Args) {
    let exe = std::env::current_exe().ok();
    print_local_install_summary(env!("CARGO_PKG_VERSION"), exe.as_deref());
    print_channel_and_deploy_readiness(exe.as_deref());
    print_models(args);
    print_tools();
}

/// The models that a run with the same flags would use.
fn print_models(args: &Args) {
    let choice = ModelChoice::known(args);
    if let Some(path) = &args.mock {
        print_mock(path);
        if let Some(choice) = choice {
            print_model(choice.provider, choice.model, true);
        }
        return;
    }
    let settings = Folders::here()
        .and_then(|folders| RunSettings::load(&folders.cwd, &args.spend))
        .map(|loaded| loaded.settings)
        .unwrap_or_else(|error| {
            println!(
                "Settings: a run would stop here: {}.",
                terminal_safe(&format!("{error:#}"))
            );
            Settings::default()
        });
    let Some(choice) = choice else {
        println!("{NONE_CHOSEN}");
        println!("Model: chosen together with the provider.");
        return;
    };
    print_provider(choice.provider, &settings);
    print_model(choice.provider, choice.model, false);
    if let Some(Pair {
        partner: (provider, model),
        slug,
    }) = choice.pair
    {
        println!("The other model of --pair {slug}:");
        print_provider(provider, &settings);
        print_model(provider, Some(model), false);
    }
}

fn print_mock(path: &Path) {
    println!("Provider: scripted mock; no API key is needed.");
    if std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        println!("Mock script: file found; script format was not checked.");
    } else {
        println!("Mock script: file unavailable or not regular; script format was not checked.");
    }
}

fn print_provider(provider: ProviderArg, settings: &Settings) {
    // Building it is what a run does first. It reads the same keys and settings and sends nothing.
    let built = || make_provider_with_settings(provider, None, settings).map(drop);
    match provider {
        ProviderArg::Anthropic => {
            println!("Provider: Anthropic");
            println!("{}", key_line("Anthropic credential", &built()));
        }
        ProviderArg::ClaudeAgent => print_claude_agent(),
        ProviderArg::Chatgpt => {
            println!("Provider: ChatGPT plan (Continue with ChatGPT)");
            let state = "stored (not shown); it was not checked with OpenAI";
            println!("{}", state_line("ChatGPT sign-in", state, &built()));
        }
        ProviderArg::Openai => {
            println!("Provider: OpenAI");
            println!("{}", key_line("OPENAI_API_KEY", &built()));
        }
        ProviderArg::Gemini => {
            println!("Provider: Google Gemini");
            println!("{}", key_line("Gemini credential", &built()));
        }
        ProviderArg::GeminiAgent => print_gemini_agent(),
        ProviderArg::Local => {
            println!("Provider: local OpenAI-compatible chat");
            let state = "configured; availability was not verified";
            println!("{}", state_line("Local chat endpoint", state, &built()));
        }
        ProviderArg::Deepseek => {
            println!("Provider: DeepSeek");
            println!("{}", key_line("DEEPSEEK_API_KEY", &built()));
        }
        ProviderArg::Openrouter => {
            println!("Provider: OpenRouter");
            println!("{}", key_line("OPENROUTER_API_KEY", &built()));
        }
    }
}

fn key_line(name: &str, built: &Result<()>) -> String {
    state_line(name, "configured (value not shown)", built)
}

/// `ready` when the provider was built, else why a run would stop.
fn state_line(name: &str, ready: &str, built: &Result<()>) -> String {
    let Err(error) = built else {
        return format!("{name}: {ready}.");
    };
    let missing = matches!(
        error.downcast_ref(),
        Some(ConnectError::NoCredentials(_) | ConnectError::NotSignedIn(_))
    );
    let missing = if missing { "missing; " } else { "" };
    format!("{name}: {missing}{}.", terminal_safe(&format!("{error:#}")))
}

fn print_claude_agent() {
    println!("Provider: Claude plan (local Claude Code harness)");
    match recode_llm::claude_agent::resolve_executable(None) {
        Ok(path) => println!(
            "Claude Code CLI: found at {} (login/version checked at runtime).",
            path.display()
        ),
        Err(_) => println!(
            "Claude Code CLI: not found; install Claude Code and run `claude auth login`, or set {}.",
            recode_llm::claude_agent::EXECUTABLE_ENV
        ),
    }
}

fn print_gemini_agent() {
    println!("Provider: Gemini plan (local Gemini CLI harness)");
    match recode_llm::gemini_agent::resolve_executable(None) {
        Ok(path) => {
            let acct = recode_llm::gemini_agent::probe::resolve_gemini_dir(None)
                .map(|dir| recode_llm::gemini_agent::probe::read_account_metadata(&dir))
                .unwrap_or_default();
            if let Some(display) = acct.display_account() {
                println!("Gemini CLI: found at {} ({display}).", path.display());
            } else if acct.is_logged_in() {
                println!("Gemini CLI: found at {} (signed in).", path.display());
            } else {
                println!(
                    "Gemini CLI: found at {}, but no Google sign-in was detected; run `gemini` to sign in.",
                    path.display()
                );
            }
        }
        Err(_) => println!(
            "Gemini CLI: not found; install `@google/gemini-cli` and run `gemini`, or set {}.",
            recode_llm::gemini_agent::EXECUTABLE_ENV
        ),
    }
}

fn print_model(provider: ProviderArg, model: Option<String>, mock: bool) {
    let was_named = model.is_some();
    let line = match resolve_model(model, provider, mock) {
        Ok(_) if was_named => "configured; availability was not verified.".to_owned(),
        Ok(name) => format!("the provider's default, {name}; availability was not verified."),
        Err(_) if was_named => "empty; set --model or RECODE_MODEL.".to_owned(),
        Err(_) => "missing; pass --model or set RECODE_MODEL.".to_owned(),
    };
    println!("Model: {line}");
}

/// The project, the shell and Git.
fn print_tools() {
    println!(
        "Project directory: {}",
        if std::env::current_dir().is_ok() {
            "available"
        } else {
            "unavailable"
        }
    );
    println!(
        "Command shell: {}",
        if Path::new("/bin/bash").is_file() || Path::new("/bin/sh").is_file() {
            "found (execution not checked)"
        } else {
            "not found"
        }
    );
    println!(
        "Git: {}",
        if program_on_path("git") {
            "found on PATH (execution not checked)"
        } else {
            "not found on PATH"
        }
    );
}

fn program_on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|value| std::env::split_paths(&value).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(error: ConnectError) -> Result<()> {
        Err(error.into())
    }

    #[test]
    fn a_key_is_configured_only_when_a_run_could_be_built_with_it() {
        assert_eq!(
            key_line("OPENAI_API_KEY", &Ok(())),
            "OPENAI_API_KEY: configured (value not shown)."
        );
        let none = failed(ConnectError::NoCredentials("set OPENAI_API_KEY".into()));
        assert_eq!(
            key_line("OPENAI_API_KEY", &none),
            "OPENAI_API_KEY: missing; set OPENAI_API_KEY."
        );
    }

    #[test]
    fn another_reason_that_a_run_would_stop_is_not_called_a_missing_key() {
        let wrong = failed(ConnectError::Settings(
            "invalid RECODE_LOCAL_CHAT_URL".into(),
        ));
        assert_eq!(
            state_line("Local chat endpoint", "configured", &wrong),
            "Local chat endpoint: invalid RECODE_LOCAL_CHAT_URL."
        );
    }
}

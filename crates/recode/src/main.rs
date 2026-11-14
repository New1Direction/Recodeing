//! The first, deliberately small `recode` command.

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use recode_agent::{Agent, Update};
use recode_core::config::{ConnectionKind, GateMode};
use recode_core::paths::Dirs;
use recode_core::{Answer, Provider};
use recode_llm::{
    AnthropicProvider, ConnectionSpec, HttpOptions, MockProvider, OpenAiResponsesProvider,
};
use recode_store::{ReelPage, ReelQuery, Store};
use recode_tools::{Booth, ExecutionOptions};
use std::ffi::OsStr;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(version, about = "A small terminal coding assistant")]
struct Args {
    /// Run one prompt and exit. Without this, read prompts from stdin.
    #[arg(short = 'x', long)]
    prompt: Option<String>,
    /// Model ID. Can also be set with RECODE_MODEL.
    #[arg(long, env = "RECODE_MODEL")]
    model: Option<String>,
    /// AI provider, selected explicitly.
    #[arg(long, value_enum, default_value = "anthropic")]
    provider: ProviderArg,
    /// Use a local recode-mock@v1 script instead of an AI provider.
    #[arg(long, value_name = "FILE")]
    mock: Option<PathBuf>,
    /// Command sandbox: off, auto (report fallback), or required (fail closed).
    #[arg(long, value_enum, default_value = "off")]
    booth: BoothArg,
    /// Permissions: free, workspace, or ask before every change.
    #[arg(long, value_enum, default_value = "free")]
    gate: GateArg,
    /// Resume a completed saved conversation by its take ID or unique prefix.
    #[arg(long, value_name = "TAKE_ID", conflicts_with = "no_save")]
    resume: Option<String>,
    /// Keep this conversation in memory only.
    #[arg(long)]
    no_save: bool,
    /// List up to 50 saved conversations, without contacting a model.
    #[arg(long, conflicts_with_all = ["prompt", "resume", "no_save"])]
    list_takes: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum BoothArg {
    Off,
    Auto,
    Required,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum GateArg {
    Free,
    Workspace,
    Ask,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ProviderArg {
    Anthropic,
    Openai,
}

fn main() -> Result<()> {
    let argv: Vec<_> = std::env::args_os().collect();
    if argv.get(1).is_some_and(|arg| arg == OsStr::new("__jail")) {
        let code = recode_ffi::jail_main(&argv).unwrap_or(126);
        std::process::exit(code);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_cli())
}

async fn run_cli() -> Result<()> {
    let args = Args::parse();
    if args.list_takes {
        let path = Dirs::from_env()?.db_file();
        let entries = tokio::task::spawn_blocking(move || -> Result<_> {
            let store = Store::open(path)?;
            store.recover()?;
            Ok(store.reel(&ReelQuery::default(), &ReelPage::first(50))?)
        })
        .await??;
        for entry in entries {
            println!(
                "{}  {}  {}  {:?}",
                entry.take.id, entry.take.state, entry.take.model, entry.take.project_root
            );
        }
        return Ok(());
    }
    let provider: Arc<dyn Provider> = if let Some(path) = args.mock.as_ref() {
        Arc::new(MockProvider::from_file("mock", path).context("cannot load mock script")?)
    } else if matches!(args.provider, ProviderArg::Anthropic) {
        let key = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty())
            .or_else(|| {
                std::env::var("ANTHROPIC_AUTH_TOKEN")
                    .ok()
                    .filter(|key| !key.trim().is_empty())
            });
        if key.is_none() {
            bail!(
                "set ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN, or use --mock with a local script"
            );
        }
        let spec = ConnectionSpec::new(
            "anthropic",
            ConnectionKind::Anthropic,
            "https://api.anthropic.com",
        )
        .with_key("ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN", key.as_deref());
        Arc::new(AnthropicProvider::new(spec, &HttpOptions::default())?)
    } else {
        let key = std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty());
        if key.is_none() {
            bail!("set OPENAI_API_KEY to use the OpenAI provider");
        }
        let spec = ConnectionSpec::new(
            "openai",
            ConnectionKind::OpenaiResponses,
            "https://api.openai.com",
        )
        .with_key("OPENAI_API_KEY", key.as_deref());
        Arc::new(OpenAiResponsesProvider::new(spec, &HttpOptions::default())?)
    };
    let cwd = std::env::current_dir().context("cannot find the current directory")?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.clone());
    let model = args.model.unwrap_or_else(|| match args.provider {
        ProviderArg::Anthropic => "claude-sonnet-5-5".into(),
        ProviderArg::Openai => "gpt-6-sol".into(),
    });
    let mut agent = Agent::new(provider, model, &cwd, &home)?;
    agent.set_gate_mode(match args.gate {
        GateArg::Free => GateMode::Free,
        GateArg::Workspace => GateMode::Workspace,
        GateArg::Ask => GateMode::Ask,
    })?;
    let booth = match args.booth {
        BoothArg::Off => Booth::Off,
        BoothArg::Auto => Booth::Auto,
        BoothArg::Required => Booth::Required,
    };
    agent.set_execution_options(ExecutionOptions {
        booth,
        launcher: Some(std::env::current_exe()?),
        read_allowed: None,
    });
    if !args.no_save {
        let path = Dirs::from_env()?.db_file();
        let store = tokio::task::spawn_blocking(move || Store::open(path)).await??;
        let take = agent.attach_store(Arc::new(store), args.resume).await?;
        eprintln!("[saved conversation: {take}]");
    }
    match Dirs::from_env() {
        Ok(dirs) => {
            for warning in agent.load_initial_guidance(dirs).await? {
                eprintln!("[guidance: {warning}]");
            }
        }
        Err(_) => eprintln!("[guidance unavailable: no home directory is configured]"),
    }
    eprintln!(
        "Recodeing: permission mode: {:?}; command booth: {:?}.",
        args.gate, args.booth
    );
    let can_ask = args.prompt.is_none() && io::stdin().is_terminal();
    if let Some(prompt) = args.prompt {
        run(&mut agent, &prompt, can_ask).await?;
    } else {
        eprintln!("Enter a prompt, or /quit to exit.");
        loop {
            eprint!("recode> ");
            io::stderr().flush()?;
            let mut prompt = String::new();
            if io::stdin().read_line(&mut prompt)? == 0 {
                break;
            }
            let prompt = prompt.trim();
            if prompt == "/quit" {
                break;
            }
            if !prompt.is_empty() {
                run(&mut agent, prompt, can_ask).await?;
            }
        }
    }
    Ok(())
}

async fn run(agent: &mut Agent, prompt: &str, can_ask: bool) -> Result<()> {
    agent
        .turn_asking(
            prompt,
            |update| match update {
                Update::Text(text) => {
                    print!("{text}");
                    let _ = io::stdout().flush();
                }
                Update::ToolCall(call) => {
                    if let Some(path) = call.input.get("path").and_then(|value| value.as_str()) {
                        eprintln!("\n[{:?} {:?}]", call.name, path);
                    } else {
                        eprintln!("\n[{:?}]", call.name);
                    }
                }
                Update::ToolResult(output) => {
                    if output.data.get("booth").and_then(|value| value.as_str())
                        == Some("unavailable")
                    {
                        eprintln!("[booth unavailable; command ran unconfined in auto mode]");
                    }
                    if output.is_error {
                        eprintln!("[tool failed]");
                    }
                }
                Update::Notice(text) => eprintln!("[{text}]"),
            },
            can_ask,
            |question| {
                eprintln!("\n{}", question.title);
                if let Some(detail) = &question.detail {
                    eprintln!("{detail}");
                }
                eprint!("Allow? [y/N] ");
                if io::stderr().flush().is_err() {
                    return Answer::Unavailable;
                }
                let mut answer = String::new();
                match io::stdin().read_line(&mut answer) {
                    Ok(0) | Err(_) => Answer::Unavailable,
                    Ok(_) => Answer::Chose {
                        value: answer.trim().to_string(),
                    },
                }
            },
        )
        .await?;
    println!();
    Ok(())
}

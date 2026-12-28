//! Signing in, for the first run and for `recode setup`: find the plans this computer is already
//! signed in to, connect each one, and keep one as the default that every later run uses.
//!
//! The order is the Claude plan, then the ChatGPT plan, then the Gemini plan: the first one found
//! becomes the default, and the person is told which one and how to change it.
//!
//! # Limits
//!
//! - A Claude or Gemini plan is found only through its own command-line tool (`claude` or
//!   `gemini`), installed and signed in. Recodeing runs the tool; it never reads the tool's
//!   credentials.
//! - A ChatGPT plan is found only when Recodeing itself was signed in to it before. A sign-in that
//!   belongs to another program, such as Codex, is not borrowed: when one of the two renewed it,
//!   the other would be signed out. Signing in takes one browser visit.
//! - Looking sends no model request. Claude's check is its zero-token start-up exchange,
//!   Gemini's is `gemini --version`, and ChatGPT's reads the stored file. Each check waits at most
//!   20 seconds.
//! - The ChatGPT plan's model is the first one its model list names, read once when the plan
//!   becomes the default. When the list cannot be read, the plan is connected but not made the
//!   default.

use crate::optional::Feature;
use crate::{ProviderArg, provider_arg_name, resolve_model, setup_cli};
use anyhow::{Result, bail};
use recode_core::paths::Dirs;
use recode_ext::settings;
use recode_llm::chatgpt::{AuthStore, ChatGptAuth, Endpoints, callback};
use recode_llm::claude_agent::{self, ClaudeAgentConfig, ClaudeAgentError, ClaudeAgentState};
use recode_llm::gemini_agent::{self, GeminiAgentConfig, GeminiAgentError, GeminiAgentState};
use serde_json::Value;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const MODELS_TIMEOUT: Duration = Duration::from_secs(20);

/// The error a run ends with when nothing is connected and nobody can be asked.
pub(crate) const NOTHING_CONNECTED: &str = "No model is connected yet, and no signed-in Claude, ChatGPT or Gemini plan was found. Run `recode setup` once to sign in.";

/// A plan Recodeing can use without an API key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    Claude,
    Chatgpt,
    Gemini,
}

impl Plan {
    pub(crate) fn provider(self) -> ProviderArg {
        match self {
            Self::Claude => ProviderArg::ClaudeAgent,
            Self::Chatgpt => ProviderArg::Chatgpt,
            Self::Gemini => ProviderArg::GeminiAgent,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude plan",
            Self::Chatgpt => "ChatGPT plan",
            Self::Gemini => "Gemini plan",
        }
    }
}

/// What looking for one plan found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Signed in and now connected. `account` is the email or plan name when known; `model` is
    /// the model to use when the plan named one.
    Ready {
        account: Option<String>,
        model: Option<String>,
    },
    /// Not usable yet: what is missing, in plain words.
    NotReady(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) plan: Plan,
    pub(crate) status: Status,
}

/// Where the plan tools are. `None` looks on PATH (and in `RECODE_CLAUDE_PATH` /
/// `RECODE_GEMINI_PATH`) as the connections do; tests point these at fakes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tools {
    pub(crate) claude: Option<PathBuf>,
    pub(crate) gemini: Option<PathBuf>,
    pub(crate) gemini_home: Option<PathBuf>,
}

/// Look for every plan, connecting each one that is signed in: its non-secret state is saved
/// where the dashboard's Models panel reads it. Returned in the default order.
pub(crate) async fn find_and_connect(dirs: &Dirs, cwd: &Path, tools: &Tools) -> Vec<Found> {
    let (claude, gemini) = tokio::join!(
        connect_claude(dirs, cwd, tools),
        connect_gemini(dirs, cwd, tools)
    );
    vec![
        Found {
            plan: Plan::Claude,
            status: claude,
        },
        Found {
            plan: Plan::Chatgpt,
            status: stored_chatgpt(dirs),
        },
        Found {
            plan: Plan::Gemini,
            status: gemini,
        },
    ]
}

async fn connect_claude(dirs: &Dirs, cwd: &Path, tools: &Tools) -> Status {
    let config = ClaudeAgentConfig {
        executable: tools.claude.clone(),
        cwd: Some(cwd.to_path_buf()),
        probe_timeout: PROBE_TIMEOUT,
    };
    let probed = match claude_agent::probe(&config).await {
        Ok(probed) => probed,
        Err(error) => return Status::NotReady(claude_words(&error)),
    };
    if let Err(error) = claude_agent::probe::validate_probe(&probed) {
        return Status::NotReady(claude_words(&error));
    }
    let values: Vec<&str> = probed.models.iter().map(|m| m.value.as_str()).collect();
    let model = ["opus", "default"]
        .into_iter()
        .find(|wanted| values.contains(wanted))
        .or(values.first().copied())
        .unwrap_or("opus")
        .to_string();
    let state = ClaudeAgentState {
        format: String::new(),
        enabled: true,
        version: probed.version.clone(),
        account: probed.account.clone(),
        models: probed.models.clone(),
    };
    if let Err(error) = claude_agent::StateStore::new(dirs.claude_agent_state_file()).save(&state) {
        return Status::NotReady(format!(
            "signed in, but the connection could not be saved: {error}"
        ));
    }
    Status::Ready {
        account: probed.account.display_account(),
        model: Some(model),
    }
}

fn claude_words(error: &ClaudeAgentError) -> String {
    match error {
        ClaudeAgentError::MissingExecutable => {
            "Claude Code is not installed (claude.com/claude-code)".into()
        }
        ClaudeAgentError::NotLoggedIn => {
            "Claude Code is not signed in: run `claude` and log in".into()
        }
        ClaudeAgentError::OutdatedVersion { .. } => {
            "Claude Code is too old: run `claude update`".into()
        }
        other => format!("could not check Claude Code: {other}"),
    }
}

async fn connect_gemini(dirs: &Dirs, cwd: &Path, tools: &Tools) -> Status {
    let config = GeminiAgentConfig {
        executable: tools.gemini.clone(),
        cwd: Some(cwd.to_path_buf()),
        gemini_home: tools.gemini_home.clone(),
        work_dir: Some(dirs.work_dir()),
        probe_timeout: PROBE_TIMEOUT,
    };
    let probed = match gemini_agent::probe(&config).await {
        Ok(probed) => probed,
        Err(error) => return Status::NotReady(gemini_words(&error)),
    };
    if let Err(error) = gemini_agent::probe::validate_probe(&probed) {
        return Status::NotReady(gemini_words(&error));
    }
    let state = GeminiAgentState {
        format: String::new(),
        enabled: true,
        version: probed.version.clone(),
        account: probed.account.clone(),
        models: probed.models.clone(),
    };
    if let Err(error) = gemini_agent::StateStore::new(dirs.gemini_agent_state_file()).save(&state) {
        return Status::NotReady(format!(
            "signed in, but the connection could not be saved: {error}"
        ));
    }
    Status::Ready {
        account: probed.account.display_account(),
        model: None,
    }
}

fn gemini_words(error: &GeminiAgentError) -> String {
    match error {
        GeminiAgentError::MissingExecutable => "the Gemini CLI is not installed".into(),
        GeminiAgentError::NotLoggedIn => {
            "the Gemini CLI is not signed in: run `gemini` and log in with Google".into()
        }
        GeminiAgentError::ApiKeyAuthOnly => {
            "the Gemini CLI uses an API key, not a plan: run `gemini`, then `/auth`".into()
        }
        other => format!("could not check the Gemini CLI: {other}"),
    }
}

/// A ChatGPT sign-in Recodeing stored before. Reads the file only.
fn stored_chatgpt(dirs: &Dirs) -> Status {
    match AuthStore::new(dirs.chatgpt_auth_file()).load() {
        Ok(record) => match record.usable_tokens() {
            Ok(tokens) => Status::Ready {
                account: tokens.email.clone(),
                model: None,
            },
            Err(_) => Status::NotReady("sign in with your browser".into()),
        },
        Err(_) => Status::NotReady("sign in with your browser".into()),
    }
}

/// The first model the signed-in ChatGPT plan lists. Reads the model list; sends no model
/// request.
async fn chatgpt_first_model(dirs: &Dirs) -> Option<String> {
    let auth = ChatGptAuth::new(
        chatgpt_endpoints(dirs)?,
        dirs.chatgpt_auth_file(),
        &recode_llm::HttpOptions::default(),
    )
    .ok()?;
    let models = tokio::time::timeout(MODELS_TIMEOUT, auth.models())
        .await
        .ok()?
        .ok()?;
    models.into_iter().next().map(|model| model.slug)
}

/// The user's own `routing.connections.chatgpt.base_url`, when set. A project's settings never
/// move it.
fn chatgpt_base_url(dirs: &Dirs) -> Option<String> {
    settings::load(dirs, None, None)
        .ok()
        .and_then(|loaded| loaded.without_project_authority().ok())
        .and_then(|(trusted, _)| {
            trusted
                .routing
                .connections
                .get(recode_llm::chatgpt::CONNECTION)
                .and_then(|connection| connection.base_url.clone())
        })
        .filter(|url| !url.trim().is_empty())
}

fn chatgpt_endpoints(dirs: &Dirs) -> Option<Endpoints> {
    match chatgpt_base_url(dirs) {
        Some(url) => Endpoints::openai().with_api_base_url(&url).ok(),
        None => Some(Endpoints::openai()),
    }
}

/// Save `provider` and `model` as what every run uses when none is named.
pub(crate) fn save_default(dirs: &Dirs, provider: ProviderArg, model: &str) -> Result<()> {
    let named = |value: &str| Some(Value::String(value.to_string()));
    settings::change_settings(&dirs.settings_file(), |_| {
        vec![
            (
                vec!["ui", "default_provider"],
                named(provider_arg_name(provider)),
            ),
            (vec!["ui", "default_model"], named(model)),
        ]
    })
    .map_err(|error| anyhow::anyhow!("could not save the default model: {error}"))
}

/// The model a ready plan runs on.
async fn model_for(dirs: &Dirs, plan: Plan, named: Option<&str>) -> Option<String> {
    if let Some(model) = named {
        return Some(model.to_string());
    }
    match plan {
        Plan::Chatgpt => chatgpt_first_model(dirs).await,
        Plan::Claude | Plan::Gemini => resolve_model(None, plan.provider(), false).ok(),
    }
}

/// A plan made the default.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub(crate) provider: ProviderArg,
    pub(crate) model: String,
    pub(crate) plan: Plan,
    pub(crate) account: Option<String>,
}

impl Chosen {
    /// One line for the person: what is used, and how to change it.
    pub(crate) fn note(&self, others: &[Plan]) -> String {
        let who = self
            .account
            .as_deref()
            .map(|account| format!(" ({account})"))
            .unwrap_or_default();
        let also = if others.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = others.iter().map(|plan| plan.name()).collect();
            format!(" Also connected: {}.", names.join(", "))
        };
        format!(
            "Using your {}{who}.{also} To change it, run `recode setup`.",
            self.plan.name()
        )
    }
}

/// Make the first ready plan the default. `None` when no plan is ready.
async fn choose_first(dirs: &Dirs, found: &[Found]) -> Result<Option<Chosen>> {
    for item in found {
        let Status::Ready { account, model } = &item.status else {
            continue;
        };
        let Some(model) = model_for(dirs, item.plan, model.as_deref()).await else {
            continue;
        };
        save_default(dirs, item.plan.provider(), &model)?;
        return Ok(Some(Chosen {
            provider: item.plan.provider(),
            model,
            plan: item.plan,
            account: account.clone(),
        }));
    }
    Ok(None)
}

fn ready_plans_except(found: &[Found], chosen: Plan) -> Vec<Plan> {
    found
        .iter()
        .filter(|item| item.plan != chosen && matches!(item.status, Status::Ready { .. }))
        .map(|item| item.plan)
        .collect()
}

/// The provider and model for a run when none was named and none was saved: connect every
/// signed-in plan, keep the first as the default and say so. When none is signed in, ask when
/// `can_ask`, or fail with what to run.
pub(crate) async fn first_run(
    dirs: &Dirs,
    cwd: &Path,
    tools: &Tools,
    can_ask: bool,
) -> Result<(ProviderArg, String)> {
    eprintln!("Looking for a Claude, ChatGPT or Gemini plan you are signed in to...");
    let found = find_and_connect(dirs, cwd, tools).await;
    if let Some(chosen) = choose_first(dirs, &found).await? {
        eprintln!("{}", chosen.note(&ready_plans_except(&found, chosen.plan)));
        return Ok((chosen.provider, chosen.model));
    }
    if !can_ask {
        bail!(NOTHING_CONNECTED);
    }
    match ask(dirs, &found).await? {
        Some(chosen) => Ok((chosen.provider, chosen.model)),
        None => bail!(NOTHING_CONNECTED),
    }
}

/// `recode setup --auto`: connect what is signed in and, when nothing is the default yet, make
/// the first one the default. Asks nothing. `Ok(false)` when no plan was found.
pub(crate) async fn auto(dirs: &Dirs, cwd: &Path, tools: &Tools) -> Result<bool> {
    let found = find_and_connect(dirs, cwd, tools).await;
    if saved_provider(dirs).is_some() {
        let ready = found
            .iter()
            .any(|item| matches!(item.status, Status::Ready { .. }));
        return Ok(ready);
    }
    match choose_first(dirs, &found).await? {
        Some(chosen) => {
            println!("{}", chosen.note(&ready_plans_except(&found, chosen.plan)));
            Ok(true)
        }
        None => {
            println!("{NOTHING_CONNECTED}");
            Ok(false)
        }
    }
}

/// The provider saved as the default, when one is.
pub(crate) fn saved_provider(dirs: &Dirs) -> Option<String> {
    settings::load(dirs, None, None)
        .ok()
        .and_then(|loaded| loaded.merged_untrusted().ui.default_provider.clone())
        .filter(|provider| !provider.trim().is_empty())
}

/// `recode setup`: show what was found and ask one question.
pub(crate) async fn setup(dirs: &Dirs, cwd: &Path, tools: &Tools) -> Result<()> {
    println!("Looking for a Claude, ChatGPT or Gemini plan you are signed in to...");
    let found = find_and_connect(dirs, cwd, tools).await;
    match ask(dirs, &found).await? {
        Some(chosen) => {
            let others = ready_plans_except(&found, chosen.plan);
            println!("{}", chosen.note(&others));
            println!("Done. Run `recode` in a project folder.");
        }
        None => println!("Nothing changed."),
    }
    Ok(())
}

/// The menu: one line per plan, then API keys. Enter picks the first ready plan.
pub(crate) fn menu(found: &[Found]) -> (Vec<String>, Option<usize>) {
    let mut lines = vec!["Sign in to Recodeing:".to_string()];
    let mut default = None;
    for (index, item) in found.iter().enumerate() {
        let what = match &item.status {
            Status::Ready { account, .. } => {
                default.get_or_insert(index + 1);
                match account {
                    Some(account) => format!("signed in ({account})"),
                    None => "signed in".to_string(),
                }
            }
            Status::NotReady(why) => why.clone(),
        };
        lines.push(format!("  {}) {:<14}{what}", index + 1, item.plan.name()));
    }
    lines.push(format!(
        "  {}) {:<14}paste a key from Anthropic, OpenAI, Google, DeepSeek or OpenRouter",
        found.len() + 1,
        "API key"
    ));
    let range = format!("1-{}", found.len() + 1);
    lines.push(match default {
        Some(number) => format!("Choose {range} (Enter for {number}): "),
        None => format!("Choose {range} (Enter to stop): "),
    });
    (lines, default)
}

/// What to do when a plan is connected and its models are not known.
const PICK_A_MODEL: &str = Feature::Dashboard.advice(
    "Run `recode setup` again, or pick a model in the dashboard's Models panel.",
    "Run `recode setup` again, or name one with `--model`.",
);

async fn ask(dirs: &Dirs, found: &[Found]) -> Result<Option<Chosen>> {
    let (lines, default) = menu(found);
    println!();
    if let Some((prompt, rest)) = lines.split_last() {
        for line in rest {
            println!("{line}");
        }
        print!("{prompt}");
    }
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    let number = match answer.trim() {
        "" => match default {
            Some(number) => number,
            None => return Ok(None),
        },
        text => match text.parse::<usize>() {
            Ok(number) if (1..=found.len() + 1).contains(&number) => number,
            _ => {
                println!("That is not one of the choices.");
                return Ok(None);
            }
        },
    };
    if number == found.len() + 1 {
        return api_key(dirs).await;
    }
    let item = &found[number - 1];
    match &item.status {
        Status::Ready { account, model } => {
            let Some(model) = model_for(dirs, item.plan, model.as_deref()).await else {
                println!(
                    "Your {} is connected, but its model list could not be read. {PICK_A_MODEL}",
                    item.plan.name()
                );
                return Ok(None);
            };
            save_default(dirs, item.plan.provider(), &model)?;
            Ok(Some(Chosen {
                provider: item.plan.provider(),
                model,
                plan: item.plan,
                account: account.clone(),
            }))
        }
        Status::NotReady(_) if item.plan == Plan::Chatgpt => chatgpt_in_browser(dirs).await,
        Status::NotReady(why) => {
            println!(
                "Your {} cannot be used yet: {why}. Then run `recode setup` again.",
                item.plan.name()
            );
            Ok(None)
        }
    }
}

async fn chatgpt_in_browser(dirs: &Dirs) -> Result<Option<Chosen>> {
    let base_url = chatgpt_base_url(dirs);
    let signed =
        callback::sign_in_from_terminal(dirs.chatgpt_auth_file(), base_url.as_deref(), |url| {
            println!("Opening your browser to sign in to ChatGPT. If it does not open, visit:");
            println!("  {url}");
            open_in_browser(url);
        })
        .await;
    let signed = match signed {
        Ok(signed) => signed,
        Err(message) => {
            println!("{message}");
            return Ok(None);
        }
    };
    let Some(model) = signed.models.first().cloned() else {
        println!(
            "Signed in to ChatGPT, but the plan's model list could not be read. {PICK_A_MODEL}"
        );
        return Ok(None);
    };
    save_default(dirs, ProviderArg::Chatgpt, &model)?;
    Ok(Some(Chosen {
        provider: ProviderArg::Chatgpt,
        model,
        plan: Plan::Chatgpt,
        account: signed.account,
    }))
}

async fn api_key(dirs: &Dirs) -> Result<Option<Chosen>> {
    let Some(provider) = setup_cli::run_interactive_key_setup(dirs).await? else {
        return Ok(None);
    };
    // A connection with no model of its own (OpenRouter) keeps its hint and saves no default.
    let Ok(model) = resolve_model(None, provider, false) else {
        return Ok(None);
    };
    save_default(dirs, provider, &model)?;
    println!(
        "Saved: {} with {model} is your default.",
        provider_arg_name(provider)
    );
    println!("Done. Run `recode` in a project folder.");
    Ok(None)
}

/// Best effort: the address is printed too, for the person to open by hand.
fn open_in_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
    use recode_llm::gemini_agent::testkit::{FakeGemini, FakeScenario as GeminiScenario};

    fn dirs_in(root: &Path) -> Dirs {
        let root = root.to_string_lossy().into_owned();
        Dirs::resolve(|name| (name == "RECODE_HOME").then(|| root.clone())).unwrap()
    }

    fn missing(root: &Path) -> Tools {
        Tools {
            claude: Some(root.join("no-claude")),
            gemini: Some(root.join("no-gemini")),
            gemini_home: Some(root.join("no-gemini-home")),
        }
    }

    fn saved(dirs: &Dirs) -> (Option<String>, Option<String>) {
        let loaded = settings::load(dirs, None, None).unwrap();
        let ui = loaded.merged_untrusted().ui.clone();
        (ui.default_provider, ui.default_model)
    }

    #[tokio::test]
    async fn a_signed_in_claude_plan_is_connected_and_made_the_default() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs_in(root.path());
        let claude = FakeClaude::new(FakeScenario::default());
        let tools = Tools {
            claude: Some(claude.path().to_path_buf()),
            ..missing(root.path())
        };
        let (provider, model) = first_run(&dirs, root.path(), &tools, false).await.unwrap();
        assert_eq!(provider, ProviderArg::ClaudeAgent);
        assert_eq!(model, "opus");
        assert_eq!(
            saved(&dirs),
            (Some("claude-agent".into()), Some("opus".into()))
        );
        let state = claude_agent::StateStore::new(dirs.claude_agent_state_file())
            .load()
            .unwrap();
        assert!(state.enabled);
        assert_eq!(state.account.email.as_deref(), Some("person@example.com"));
        assert!(
            claude.recorded_runs().iter().all(|run| run
                .stdin_messages
                .iter()
                .all(|message| message["type"] != "user")),
            "looking sends no model request"
        );
    }

    #[tokio::test]
    async fn every_signed_in_plan_is_connected_and_the_note_names_the_others() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs_in(root.path());
        let claude = FakeClaude::new(FakeScenario::default());
        let gemini = FakeGemini::new(GeminiScenario::default());
        let tools = Tools {
            claude: Some(claude.path().to_path_buf()),
            gemini: Some(gemini.path().to_path_buf()),
            gemini_home: Some(gemini.gemini_home().to_path_buf()),
        };
        let found = find_and_connect(&dirs, root.path(), &tools).await;
        assert!(matches!(found[0].status, Status::Ready { .. }), "{found:?}");
        assert!(matches!(found[1].status, Status::NotReady(_)), "{found:?}");
        assert!(matches!(found[2].status, Status::Ready { .. }), "{found:?}");
        assert!(dirs.gemini_agent_state_file().is_file());
        let chosen = choose_first(&dirs, &found).await.unwrap().unwrap();
        assert_eq!(chosen.plan, Plan::Claude);
        let note = chosen.note(&ready_plans_except(&found, chosen.plan));
        assert_eq!(
            note,
            "Using your Claude plan (person@example.com). Also connected: Gemini plan. To change it, run `recode setup`."
        );
    }

    #[tokio::test]
    async fn a_logged_out_claude_says_what_to_do_and_nothing_is_saved() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs_in(root.path());
        let claude = FakeClaude::new(FakeScenario {
            logged_in: false,
            email: None,
            subscription_type: None,
            ..FakeScenario::default()
        });
        let tools = Tools {
            claude: Some(claude.path().to_path_buf()),
            ..missing(root.path())
        };
        let found = find_and_connect(&dirs, root.path(), &tools).await;
        assert_eq!(
            found[0].status,
            Status::NotReady("Claude Code is not signed in: run `claude` and log in".into())
        );
        assert!(!dirs.claude_agent_state_file().exists());
        let error = first_run(&dirs, root.path(), &tools, false)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), NOTHING_CONNECTED);
        assert_eq!(saved(&dirs), (None, None));
    }

    #[tokio::test]
    async fn auto_keeps_a_saved_default() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs_in(root.path());
        save_default(&dirs, ProviderArg::Anthropic, "claude-opus-5-5").unwrap();
        let claude = FakeClaude::new(FakeScenario::default());
        let tools = Tools {
            claude: Some(claude.path().to_path_buf()),
            ..missing(root.path())
        };
        assert!(auto(&dirs, root.path(), &tools).await.unwrap());
        assert!(dirs.claude_agent_state_file().is_file());
        assert_eq!(
            saved(&dirs),
            (Some("anthropic".into()), Some("claude-opus-5-5".into()))
        );
    }

    #[test]
    fn the_menu_offers_the_first_ready_plan_on_enter() {
        let found = vec![
            Found {
                plan: Plan::Claude,
                status: Status::NotReady(
                    "Claude Code is not installed (claude.com/claude-code)".into(),
                ),
            },
            Found {
                plan: Plan::Chatgpt,
                status: Status::Ready {
                    account: Some("person@example.com".into()),
                    model: None,
                },
            },
            Found {
                plan: Plan::Gemini,
                status: Status::NotReady("the Gemini CLI is not installed".into()),
            },
        ];
        let (lines, default) = menu(&found);
        assert_eq!(default, Some(2));
        assert_eq!(
            lines,
            vec![
                "Sign in to Recodeing:",
                "  1) Claude plan   Claude Code is not installed (claude.com/claude-code)",
                "  2) ChatGPT plan  signed in (person@example.com)",
                "  3) Gemini plan   the Gemini CLI is not installed",
                "  4) API key       paste a key from Anthropic, OpenAI, Google, DeepSeek or OpenRouter",
                "Choose 1-4 (Enter for 2): ",
            ]
        );
        let none_ready: Vec<Found> = found
            .into_iter()
            .map(|item| Found {
                status: Status::NotReady("x".into()),
                ..item
            })
            .collect();
        let (lines, default) = menu(&none_ready);
        assert_eq!(default, None);
        assert_eq!(lines.last().unwrap(), "Choose 1-4 (Enter to stop): ");
    }
}

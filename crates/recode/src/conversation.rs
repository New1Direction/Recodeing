//! A conversation: the agent is made ready, its take is saved or resumed, and the prompts are run by the
//! front end that the flags and the terminal choose.

use crate::args::Args;
use crate::flags::BoothArg;
use crate::interrupts::install_interrupts;
use crate::mcp_start::{shut_down, start_chosen};
use crate::one_shot::{self, Reported};
use crate::permissions::{self, Allowed};
use crate::prompt_context::PromptContext;
use crate::prompt_input::PromptInput;
use crate::providers::Connection;
use crate::run_settings::{Folders, RunSettings};
use crate::spending::Spending;
use crate::takes_cli::require_saved_database;
use crate::terminal::terminal_safe;
use crate::tui_start::{self, Opening};
use crate::turn_print::Turns;
use crate::{access, agent_models, agent_setup, booth_git, line, plain_chat, press};
use anyhow::Result;
use recode_agent::Agent;
use recode_core::CancellationToken;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_store::Store;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Where the person reads what a run says before its first prompt.
struct Screen {
    /// The full-screen terminal opens. Otherwise the run prints lines.
    is_full: bool,
    /// What the full-screen terminal shows when it opens.
    notices: Vec<String>,
}

impl Screen {
    /// `held_back` is what the run does not take from the project's settings.
    fn open(args: &Args, held_back: &[String]) -> Self {
        let is_full = args.prompt.is_none()
            && !args.no_tui
            && io::stdin().is_terminal()
            && io::stdout().is_terminal()
            && std::env::var("TERM")
                .ok()
                .is_some_and(|term| !term.is_empty() && term != "dumb");
        let mut notices: Vec<String> = Vec::new();
        for notice in held_back {
            let notice = format!("[{notice}]");
            // Printed for one-shot and JSON runs, and queued for the terminal UI, so it is never
            // dropped silently.
            eprintln!("{notice}");
            notices.push(notice);
        }
        Self { is_full, notices }
    }
}

pub(crate) async fn run(
    args: Args,
    input: PromptInput,
    run_settings: RunSettings,
    allowed: Allowed,
    connection: Connection,
    folders: Folders,
    context: Option<PromptContext>,
) -> Result<()> {
    let settings = &run_settings.settings;
    let Folders { cwd, home } = folders;
    let mut screen = Screen::open(&args, &run_settings.notices);
    let mut agent = Agent::new(
        Arc::clone(&connection.provider),
        connection.model.clone(),
        &cwd,
        &home,
    )?;
    agent_models::choose(
        &mut agent,
        &args,
        settings,
        &connection,
        &mut screen.notices,
    )?;
    agent_setup::set_output(&mut agent, &args, &run_settings);
    agent_setup::set_compaction(&mut agent, &args, &run_settings);
    agent_setup::set_modes(&mut agent, &args, &run_settings);
    let history_store = open_history(&mut agent, &args).await?;
    agent_setup::select_skills(&mut agent, &args, &cwd).await?;
    agent_setup::enable_riffs(&mut agent, &args, settings);
    agent_setup::enable_local_workers(&mut agent, &args)?;
    let spending = Spending::limit(&mut agent, &args, settings)?;
    agent_setup::enable_helpers(&mut agent, &args)?;
    let confined = agent_setup::confine(&mut agent, &args, settings, &allowed, &cwd)?;
    agent.set_checklist_path(args.checklist_in(&cwd));
    let saved = save(&mut agent, &args, history_store, &mut screen).await?;
    load_guidance(&mut agent, &mut screen).await?;
    offer_pressings(&mut agent, &args);
    let can_ask = args.prompt.is_none() && io::stdin().is_terminal();
    // A live JSON session asks through its own questions.
    let run_can_ask = can_ask || args.live_input;
    tell_modes(&args, settings, &allowed, &cwd, run_can_ask, &mut screen);
    let unasked = allowed.modes.unasked_watch(run_can_ask, is_walkaway_run());
    let interrupts = install_interrupts()?;
    let turns = Turns {
        can_ask,
        interrupts: &interrupts,
        unasked: unasked.as_ref(),
    };
    let mut active_hub = None;
    let completion: Result<()> = async {
        start_chosen(&mut agent, &args, &cwd, &interrupts, &mut active_hub).await?;
        if let Some(prompt) = &args.prompt {
            let prompts = one_shot::prompts(prompt, input.queued, context)?;
            let reported = Reported {
                cwd: &cwd,
                saved,
                connection: &connection,
                mcp_hub: active_hub.as_ref(),
                thinking: agent_setup::shows_thinking(&args, &run_settings),
            };
            one_shot::run(
                &mut agent, &args, &prompts, input.live, &turns, &spending, reported,
            )
            .await
        } else if screen.is_full {
            let stop = CancellationToken::new();
            interrupts.working(Some(stop.clone()))?;
            let opening = Opening {
                context,
                notices: screen.notices,
                access: access::hook(
                    confined.gate,
                    confined.options,
                    allowed.folder_network.clone(),
                    !args.no_save,
                ),
                stop,
            };
            interrupts.on_screen.store(true, Ordering::SeqCst);
            let ended = tui_start::run(
                &mut agent,
                &args,
                settings,
                &allowed.modes,
                &connection,
                &cwd,
                opening,
            )
            .await;
            interrupts.on_screen.store(false, Ordering::SeqCst);
            interrupts.working(None)?;
            ended
        } else {
            plain_chat::run(
                &mut agent,
                &args,
                settings,
                &connection,
                context,
                &turns,
                &spending,
            )
            .await
        }
    }
    .await;
    shut_down(active_hub, &interrupts).await;
    interrupts.outcome(completion)
}

/// A store for the model to search, when the flags allow that.
async fn open_history(agent: &mut Agent, args: &Args) -> Result<Option<Arc<Store>>> {
    if !args.allow_history_search {
        return Ok(None);
    }
    let path = Dirs::from_env()?.db_file();
    let store = tokio::task::spawn_blocking(move || -> Result<Store> {
        require_saved_database(&path)?;
        Store::open(path).map_err(|_| anyhow::anyhow!("cannot open saved conversations"))
    })
    .await??;
    let store = Arc::new(store);
    agent.enable_history_search(store.clone())?;
    eprintln!("[project history search enabled; indexed previews may contain private text]");
    if args.allow_history_read {
        agent.enable_history_read()?;
        eprintln!("[project history reading enabled; conversation text may be sent to the model]");
    }
    Ok(Some(store))
}

/// Saves the conversation from here on, in the take it resumes or in a new one. Returns what JSON lines
/// say of that take.
async fn save(
    agent: &mut Agent,
    args: &Args,
    history_store: Option<Arc<Store>>,
    screen: &mut Screen,
) -> Result<Option<line::SavedTake>> {
    let mut line_take = None;
    if !args.no_save {
        let store = if let Some(store) = history_store {
            store
        } else {
            let path = Dirs::from_env()?.db_file();
            Arc::new(tokio::task::spawn_blocking(move || Store::open(path)).await??)
        };
        let resumed = args.resume.is_some();
        let take = if args.prompt.is_some() {
            agent
                .attach_store_for_turn(store.clone(), args.resume.clone())
                .await?
        } else {
            agent
                .attach_store(store.clone(), args.resume.clone())
                .await?
        };
        if let Some(mem_dir) = args.memory_dir.clone().or_else(|| {
            Dirs::from_env()
                .ok()
                .map(|d| recode_tape::memory::resolve_memory_dir(&d.data))
        }) {
            agent.set_memory_dir(mem_dir);
        }
        if args.stream_json {
            let lookup = take.clone();
            let record =
                tokio::task::spawn_blocking(move || store.resolve_take(lookup.as_str())).await??;
            line_take = Some(line::SavedTake { record, resumed });
        }
        if screen.is_full {
            // The screen names no internal IDs; a resumed conversation says so in words.
            if resumed {
                screen
                    .notices
                    .push("Continuing your saved conversation.".to_owned());
            }
        } else {
            eprintln!("[saved conversation: {take}]");
        }
    }
    Ok(line_take)
}

async fn load_guidance(agent: &mut Agent, screen: &mut Screen) -> Result<()> {
    match Dirs::from_env() {
        Ok(dirs) => {
            for warning in agent.load_guidance_book(dirs).await? {
                if screen.is_full {
                    screen.notices.push(format!("[guidance: {warning}]"));
                } else {
                    eprintln!("[guidance: {}]", terminal_safe(&warning));
                }
            }
        }
        Err(_) => {
            if screen.is_full {
                screen
                    .notices
                    .push("[guidance unavailable: no home directory is configured]".into());
            } else {
                eprintln!("[guidance unavailable: no home directory is configured]");
            }
        }
    }
    Ok(())
}

fn offer_pressings(agent: &mut Agent, args: &Args) {
    // Pressings opens its folder on the first Pressings call, so a run that publishes nothing
    // (or is refused before it starts) leaves nothing on disk.
    if let Ok(dirs) = Dirs::from_env() {
        if let Some(start) = press::agent_server(dirs.data.clone(), args.mock.is_some()) {
            agent.set_pressings_server(start);
        }
        agent.set_pressings_folder(dirs.data);
    }
}

fn is_walkaway_run() -> bool {
    std::env::var_os(recode_core::names::WALKAWAY_RUN_ENV).is_some_and(|id| !id.is_empty())
}

/// Says which modes are in force when they are not the defaults, and what else the person should know of
/// them.
fn tell_modes(
    args: &Args,
    settings: &Settings,
    allowed: &Allowed,
    cwd: &Path,
    run_can_ask: bool,
    screen: &mut Screen,
) {
    let perms = &allowed.modes;
    let blocks = args.blocks();
    let booth_on = !matches!(perms.booth, BoothArg::Off);
    let chosen_modes = !perms.all_default() || blocks.any() || args.ultraspeed || args.unplugged;
    if !screen.is_full && chosen_modes {
        eprintln!(
            "Recodeing: {}{}{}{}.",
            perms.summary(),
            blocks.summary(),
            if args.ultraspeed { "; ultraspeed" } else { "" },
            if args.unplugged { "; unplugged" } else { "" },
        );
    }
    for notice in [
        perms.cannot_ask_notice(run_can_ask),
        perms.host_booth_notice(is_walkaway_run()),
        booth_git::notice(booth_on, &settings.booth, cwd),
        permissions::env_notice(&settings.booth),
        allowed.mcp_notice.clone(),
    ]
    .into_iter()
    .flatten()
    {
        if screen.is_full {
            screen.notices.push(format!("[{notice}]"));
        } else {
            eprintln!("[{}]", terminal_safe(&notice));
        }
    }
}

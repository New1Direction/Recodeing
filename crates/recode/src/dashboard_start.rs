//! `recode dashboard` and `recode desktop`: decide what the dashboard starts with, then serve it.

use crate::commands::Command;
use crate::flags::{GateArg, ProviderArg};
use crate::install_info::find_installed_macos_app;
use crate::pair::{PairPresetArg, resolve_pair_from_env};
use crate::permissions::{Permissions, UserChoice};
use crate::providers::{anthropic_key_is_set, resolve_dashboard_provider_and_model, saved_default};
use crate::{
    dashboard, model_switch, permissions, press, provider_arg_name, sign_in, terminal_safe,
    update_check,
};
use anyhow::{Context, Result, bail};
use recode_core::Coded;
use recode_core::config::{Settings, UiSettings};
use recode_core::paths::Dirs;
use recode_ext::settings;
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

pub(crate) async fn run(cmd: Command) -> Result<()> {
    crate::optional::check_labs()?;
    super::dashboard_log::show_warnings();
    let wanted = Wanted::from_command(cmd);
    if wanted.desktop_window && cfg!(target_os = "macos") && open_installed_app(&wanted)? {
        return Ok(());
    }
    let env_model = model_from_env(&wanted)?;
    connect_first_plan(&wanted).await;
    let own_ui = own_ui_settings(&wanted);
    tell_about_update(&wanted, own_ui.as_ref());
    let models = Models::choose(&wanted, env_model, own_ui.as_ref())?;
    let place = Place::open(&wanted)?;
    let editor = if wanted.editor_context_stdin {
        Some(dashboard::read_editor_selection(std::io::stdin().lock())?)
    } else {
        None
    };
    let mode = if wanted.demo {
        "demo"
    } else if place.mock.is_some() {
        "mock"
    } else {
        "live"
    };
    let (settings, perms) = settings_and_permissions(&wanted, &place.project)?;
    let available_models = if mode == "live" {
        model_switch::discover_server_models(
            models.provider_name(),
            models.model.as_deref(),
            settings.as_ref(),
        )
    } else {
        Vec::new()
    };
    let first = FirstView::of(&wanted, mode, settings.as_ref(), models.partner.as_ref());
    let gate_mode = if wanted.demo {
        "free"
    } else {
        perms.gate.label()
    };
    let level = (gate_mode, perms.dashboard_booth(wanted.demo));
    let intro = intro(mode, &models, level, editor);
    let child_args = child_args(&wanted, &models, level, place.mock.as_deref())?;
    let (ui_dir, live_ui_note) = live_ui()?;
    let pressings_origin = press::dashboard_origin(wanted.demo, place.mock.is_some()).await;
    let config = recode_server::DashboardConfig {
        executable: std::env::current_exe().context("cannot locate recode executable")?,
        project: place.project,
        child_args,
        intro,
        db_path: first.db_path,
        available_models,
        port: wanted.port,
        exit_after_session: wanted.exit_after_session,
        initial_theme: first.theme,
        initial_font: first.font,
        initial_subagent_provider: first.subagent_provider,
        initial_subagent_model: first.subagent_model,
        ui_dir,
        pressings_origin,
    };
    serve(config, live_ui_note, wanted.desktop_window).await?;
    drop(place.demo_dir);
    Ok(())
}

/// What the command line asks for.
struct Wanted {
    project: Option<PathBuf>,
    provider: Option<ProviderArg>,
    model: Option<String>,
    pair: Option<PairPresetArg>,
    mock: Option<PathBuf>,
    demo: bool,
    editor_context_stdin: bool,
    port: u16,
    exit_after_session: bool,
    desktop_window: bool,
    browser_window: bool,
}

impl Wanted {
    fn from_command(cmd: Command) -> Self {
        match cmd {
            Command::Dashboard {
                project,
                provider,
                model,
                pair,
                mock,
                demo,
                editor_context_stdin,
                port,
                exit_after_session,
            } => Self {
                project,
                provider,
                model,
                pair,
                mock,
                demo,
                editor_context_stdin,
                port,
                exit_after_session,
                desktop_window: false,
                browser_window: false,
            },
            Command::Desktop {
                project,
                provider,
                model,
                pair,
                mock,
                demo,
                port,
                exit_after_session,
                browser_window,
            } => Self {
                project,
                provider,
                model,
                pair,
                mock,
                demo,
                editor_context_stdin: false,
                port,
                exit_after_session,
                desktop_window: true,
                browser_window,
            },
            _ => unreachable!(),
        }
    }

    /// A real model answers: neither the demonstration nor a script.
    fn is_live(&self) -> bool {
        !self.demo && self.mock.is_none()
    }
}

/// Hands the project to the installed Mac app. `false` when there is none, or when it is not to be used.
fn open_installed_app(wanted: &Wanted) -> Result<bool> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let has_session_overrides = wanted.provider.is_some()
        || wanted.model.is_some()
        || wanted.pair.is_some()
        || wanted.mock.is_some()
        || wanted.demo
        || wanted.port != 0
        || wanted.exit_after_session;
    let Some(app_path) = find_installed_macos_app(home.as_deref()) else {
        return Ok(false);
    };
    if dashboard::desktop_should_handoff_to_mac_app(
        true,
        wanted.browser_window,
        has_session_overrides,
    ) {
        let cwd = std::env::current_dir().ok();
        let target_project = dashboard::resolve_mac_handoff_project(
            wanted.project.as_deref(),
            cwd.as_deref(),
            home.as_deref(),
        )?;
        let mut open_cmd = std::process::Command::new("open");
        open_cmd.arg("-a").arg(&app_path);
        if let Some(proj) = &target_project {
            open_cmd.arg(proj);
        }
        let status = open_cmd
            .status()
            .with_context(|| format!("cannot open {}", app_path.display()))?;
        if !status.success() {
            bail!(
                "could not open {} (exit status {})",
                app_path.display(),
                status
            );
        }
        if let Some(proj) = &target_project {
            println!(
                "Opened Recodeing ({}) for {}.",
                terminal_safe(&app_path.display().to_string()),
                terminal_safe(&proj.display().to_string())
            );
        } else {
            println!(
                "Opened Recodeing ({}).",
                terminal_safe(&app_path.display().to_string())
            );
        }
        println!(
            "Use `recode desktop --browser-window` to open a separate browser window instead."
        );
        return Ok(true);
    } else if !wanted.browser_window {
        eprintln!(
            "Note: Recodeing.app is installed at {}. Opening a separate browser window for these options; run `recode open` with no flags (or with `--project <dir>`) to focus the Mac app.",
            terminal_safe(&app_path.display().to_string())
        );
    }
    Ok(false)
}

fn model_from_env(wanted: &Wanted) -> Result<Option<String>> {
    Ok(if wanted.is_live() {
        match std::env::var("RECODE_MODEL") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                bail!("RECODE_MODEL must be UTF-8")
            }
        }
    } else {
        None
    })
}

/// A first start with nothing chosen connects the plans already signed in on this
/// computer and keeps the first as the default. Finding none changes nothing: the
/// Models panel still offers every way to connect.
async fn connect_first_plan(wanted: &Wanted) {
    if wanted.is_live()
        && wanted.provider.is_none()
        && wanted.pair.is_none()
        && saved_default().0.is_none()
        && !anthropic_key_is_set()
        && let Ok(dirs) = Dirs::from_env()
        && let Ok(cwd) = std::env::current_dir()
        && let Err(error) = sign_in::first_run(&dirs, &cwd, &sign_in::Tools::default(), false).await
    {
        eprintln!("[{}]", terminal_safe(&error.to_string()));
    }
}

/// Load only user-level settings here so an untrusted project `.recode/settings.json`
/// can never pick the live provider or model.
fn own_ui_settings(wanted: &Wanted) -> Option<UiSettings> {
    if wanted.is_live() {
        Dirs::from_env()
            .ok()
            .and_then(|dirs| settings::load(&dirs, None, None).ok())
            .map(|loaded| loaded.merged_untrusted().ui.clone())
    } else {
        None
    }
}

fn tell_about_update(wanted: &Wanted, own_ui: Option<&UiSettings>) {
    if wanted.is_live()
        && let Ok(dirs) = Dirs::from_env()
        && let Some(notice) = update_check::check_on_startup(
            &dirs,
            env!("CARGO_PKG_VERSION"),
            std::env::current_exe().ok().as_deref(),
            own_ui.is_none_or(|ui| ui.check_updates),
            io::stderr().is_terminal() || wanted.desktop_window,
            false,
        )
    {
        eprintln!("[{}]", terminal_safe(&notice));
    }
}

/// The model that answers, and the other one of `--pair`.
struct Models {
    provider: ProviderArg,
    model: Option<String>,
    partner: Option<(ProviderArg, String)>,
}

impl Models {
    fn choose(
        wanted: &Wanted,
        env_model: Option<String>,
        own_ui: Option<&UiSettings>,
    ) -> Result<Self> {
        let (lead, partner) = match wanted.pair {
            Some(p) if wanted.is_live() => {
                let (lead, partner) = resolve_pair_from_env(p);
                (Some(lead), Some(partner))
            }
            _ => (None, None),
        };
        let model = wanted.model.clone();
        let (provider, model) = if let Some((pair_prov, pair_model)) = lead {
            (
                wanted.provider.unwrap_or(pair_prov),
                Some(model.unwrap_or(pair_model)),
            )
        } else {
            resolve_dashboard_provider_and_model(
                wanted.provider,
                model,
                env_model,
                own_ui.and_then(|ui| ui.default_provider.as_deref()),
                own_ui.and_then(|ui| ui.default_model.as_deref()),
                wanted.demo,
                wanted.mock.is_some(),
            )?
        };
        Ok(Self {
            provider,
            model,
            partner,
        })
    }

    fn provider_name(&self) -> &'static str {
        provider_arg_name(self.provider)
    }
}

/// The project, and for the demonstration a temporary one that lasts as long as this.
struct Place {
    project: PathBuf,
    mock: Option<PathBuf>,
    demo_dir: Option<tempfile::TempDir>,
}

impl Place {
    fn open(wanted: &Wanted) -> Result<Self> {
        let mut mock = wanted.mock.clone();
        let demo_dir = if wanted.demo {
            let temp = recode_tools::private_tempdir("recode-demo-", None)
                .context("cannot create demo workspace")?;
            let demo_project = temp.path().join("project");
            std::fs::create_dir(&demo_project).context("cannot create demo project")?;
            dashboard::seed_demo_project(&demo_project)?;
            let script = temp.path().join("mock.json");
            std::fs::write(&script, dashboard::DEMO_SCRIPT)
                .context("cannot prepare demo script")?;
            mock = Some(script);
            Some(temp)
        } else {
            None
        };
        let project = demo_dir
            .as_ref()
            .map(|temp| temp.path().join("project"))
            .or(wanted.project.clone())
            .unwrap_or_else(|| PathBuf::from("."))
            .canonicalize()
            .context("cannot open dashboard project")?;
        if !project.is_dir() {
            bail!("the dashboard project must be a directory");
        }
        Ok(Self {
            project,
            mock,
            demo_dir,
        })
    }
}

fn settings_and_permissions(
    wanted: &Wanted,
    project: &Path,
) -> Result<(Option<Settings>, Permissions)> {
    let dirs = Dirs::from_env().ok().filter(|_| !wanted.demo);
    let (settings, permissions, problem) = in_force(dirs.as_ref(), project)?;
    if let Some(problem) = problem {
        eprintln!(
            "Warning: {} Until that is fixed the dashboard asks before every change, and a run in this project does \
             not start.",
            crate::terminal_safe(&problem)
        );
    }
    Ok((settings, permissions))
}

/// The settings and the permissions of runs in `project`, and why the settings cannot be used when they cannot.
/// What the person chose is not known then, so the strictest mode applies.
fn in_force(
    dirs: Option<&Dirs>,
    project: &Path,
) -> Result<(Option<Settings>, Permissions, Option<String>)> {
    let Some(dirs) = dirs else {
        let permissions = permissions::resolve(false, None, None, UserChoice::default())?;
        return Ok((None, permissions, None));
    };
    // Only what the project's settings file may decide without or with the person's
    // trust reaches the dashboard: it hands the sub-agent choice to every run.
    let read = settings::load(dirs, Some(project), None)
        .and_then(settings::LoadedSettings::whole)
        .map_err(anyhow::Error::from)
        .and_then(|loaded| {
            let applied = recode_mcp::trust::applied_settings(dirs, project, &loaded)?;
            Ok((loaded, applied.settings))
        });
    match read {
        // The person's own `gate.mode` decides, as it does for the terminal; a project's
        // file cannot. Without one the dashboard works in the project without asking.
        Ok((loaded, applied)) => {
            let permissions = permissions::without_flags(&loaded, &applied)?;
            Ok((Some(applied), permissions, None))
        }
        Err(error) => {
            let ask = Some(GateArg::Ask);
            let permissions = permissions::resolve(false, ask, None, UserChoice::default())?;
            Ok((
                None,
                permissions,
                Some(format!("cannot load settings: {error:#}.")),
            ))
        }
    }
}

/// What the page has when it opens: the saved conversations, the look and the model for helpers.
struct FirstView {
    db_path: Option<PathBuf>,
    theme: Option<String>,
    font: Option<String>,
    subagent_provider: Option<String>,
    subagent_model: Option<String>,
}

impl FirstView {
    fn of(
        wanted: &Wanted,
        mode: &str,
        settings: Option<&Settings>,
        partner: Option<&(ProviderArg, String)>,
    ) -> Self {
        let partner_provider = partner.map(|(p, _)| provider_arg_name(*p).to_string());
        let partner_model = partner.map(|(_, m)| m.clone());
        if !wanted.demo
            && let Ok(dirs) = Dirs::from_env()
        {
            let db = if mode == "live" {
                Some(dirs.db_file())
            } else {
                None
            };
            Self {
                db_path: db,
                theme: settings.and_then(|l| l.ui.theme.clone()),
                font: settings.and_then(|l| l.ui.font.clone()),
                subagent_provider: partner_provider
                    .or_else(|| settings.and_then(|l| l.ui.subagent_provider.clone())),
                subagent_model: partner_model
                    .or_else(|| settings.and_then(|l| l.ui.subagent_model.clone())),
            }
        } else {
            Self {
                db_path: None,
                theme: None,
                font: None,
                subagent_provider: partner_provider,
                subagent_model: partner_model,
            }
        }
    }
}

fn intro(
    mode: &str,
    models: &Models,
    (gate, booth): (&str, &str),
    editor: Option<recode_server::EditorSelection>,
) -> recode_server::SessionIntro {
    recode_server::SessionIntro {
        mode: mode.into(),
        provider: if mode == "live" {
            Some(models.provider_name().into())
        } else {
            None
        },
        model: if mode == "live" {
            models.model.clone()
        } else {
            None
        },
        gate: gate.into(),
        booth: booth.into(),
        editor,
    }
}

/// The flags of the `recode` that answers each message, at the gate and in the booth it starts with.
fn child_args(
    wanted: &Wanted,
    models: &Models,
    (gate, booth): (&str, &str),
    mock: Option<&Path>,
) -> Result<Vec<OsString>> {
    let mut child_args: Vec<OsString> = Vec::new();
    if wanted.demo || mock.is_some() {
        child_args.push("--no-save".into());
    }
    child_args.extend([
        "--gate".into(),
        gate.into(),
        "--booth".into(),
        booth.into(),
        "--live-input".into(),
        "--stream-json".into(),
        "--partial-messages".into(),
        "--thinking".into(),
        "--provider".into(),
        models.provider_name().into(),
    ]);
    if let Some(model) = &models.model {
        child_args.extend(["--model".into(), model.into()]);
    }
    if let Some(mock) = mock {
        child_args.extend([
            "--mock".into(),
            mock.canonicalize()
                .context("cannot open mock script")?
                .into_os_string(),
        ]);
    }
    Ok(child_args)
}

/// Live UI: page files read from a folder on every load, checked once here. With the folder, what to
/// say about it.
fn live_ui() -> Result<(Option<PathBuf>, Option<String>)> {
    let ui_dir = recode_server::live_ui::ui_dir_from_env()
        .map_err(|error| anyhow::anyhow!("{error} ({})", error.code()))?;
    let live_ui_note = ui_dir.as_ref().map(|folder| {
        format!(
            "Live UI: page files are read from {} on every load ({} is set).",
            folder.display(),
            recode_server::live_ui::UI_DIR_ENV
        )
    });
    Ok((ui_dir, live_ui_note))
}

async fn serve(
    config: recode_server::DashboardConfig,
    live_ui_note: Option<String>,
    desktop_window: bool,
) -> Result<()> {
    let project = config.project.clone();
    let dashboard = recode_server::Dashboard::bind(config).await?;
    println!(
        "Open this private link in your browser. It works until this command exits:\n{}",
        dashboard.url()
    );
    if let Some(note) = live_ui_note {
        println!("{note}");
    }
    // Held until the dashboard stops so the launch page outlives the browser start.
    let launch_dir = if desktop_window {
        let work_dir = Dirs::from_env()
            .context("cannot determine Recodeing data folder for the dashboard launch page")?
            .work_dir();
        Some(dashboard::open_desktop_window(
            &dashboard.url(),
            &work_dir,
            &project,
        )?)
    } else {
        None
    };
    println!(
        "Keep this terminal open. Closing the browser interrupts the session; inspect any changes before retrying."
    );
    crate::interrupts::end_within(recode_server::LONGEST_END)?;
    dashboard.serve().await?;
    crate::interrupts::end_without_the_rest();
    drop(launch_dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project and a person's folder with `text` as the person's settings.
    fn mode_with(text: &str) -> (GateArg, Option<String>) {
        let top = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            home: top.path().to_path_buf(),
            config: top.path().join("config"),
            data: top.path().join("data"),
            cache: top.path().join("cache"),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(dirs.settings_file(), text).unwrap();
        let (_, permissions, problem) = in_force(Some(&dirs), top.path()).unwrap();
        (permissions.gate, problem)
    }

    #[test]
    fn a_dashboard_asks_before_changes_when_it_cannot_read_the_settings() {
        let (gate, problem) = mode_with("{}");
        assert!(matches!(gate, GateArg::Workspace), "without a choice");
        assert_eq!(problem, None);
        let missing_comma = r#"{ "gate": { "mode": "ask" } "ui": {} }"#;
        for text in [missing_comma, r#"{ "gate": { "mode": "asks" } }"#] {
            let (gate, problem) = mode_with(text);
            assert!(matches!(gate, GateArg::Ask), "{text}");
            assert!(problem.unwrap().contains("settings.json"), "{text}");
        }
    }
}

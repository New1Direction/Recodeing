//! The parts of `recode` that a build can leave out, and what answers for them when it does.
//!
//! Each part is a Cargo feature of this crate, and its code is reached only through this module, except for
//! `riff-tools`, which is in `recode-agent`, and `labs`, which is in `recode-server`: they answer for
//! themselves (`riff_tools/missing.rs` and `labs.rs` there). `vm-room` is in `recode-tools`. A
//! command of a part that was left out is still listed and still takes its arguments, so asking for it
//! says what is missing (`feature_not_built`, exit code 2) and not that the command is unknown.
//! `recode capabilities` and `recode --doctor` list what a build has and lacks.
//!
//! Advice of another command that names one of these commands depends on [`Feature::advice`].
//!
//! To add a part: a feature in `Cargo.toml`, a variant of [`Feature`], its module here, and a row in
//! `tests/build_features.rs`.
//!
//! Limits: what a build has is decided when it is compiled. The released `recode` has every part.

use recode_agent::Agent;
use recode_core::Coded;
use recode_tools::TestRoom;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

#[cfg(feature = "acp")]
#[path = "acp.rs"]
pub(crate) mod acp;
#[cfg(feature = "cloud")]
#[path = "cloud.rs"]
pub(crate) mod cloud;
#[cfg(feature = "dashboard")]
#[path = "dashboard.rs"]
pub(crate) mod dashboard;
#[cfg(feature = "dashboard")]
#[path = "dashboard_log.rs"]
mod dashboard_log;
#[cfg(feature = "dashboard")]
#[path = "dashboard_start.rs"]
pub(crate) mod dashboard_start;
#[cfg(not(all(feature = "acp", feature = "cloud", feature = "dashboard")))]
mod missing;
#[cfg(not(feature = "acp"))]
pub(crate) use missing::acp;
#[cfg(not(feature = "cloud"))]
pub(crate) use missing::cloud;
#[cfg(not(feature = "dashboard"))]
pub(crate) use missing::{dashboard, dashboard_start};

/// A part of `recode` that a build can leave out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Feature {
    /// `recode acp`: Recodeing as an agent inside an editor.
    Acp,
    /// `recode dashboard` and `recode desktop`, with the bots and swarms they show.
    Dashboard,
    /// `recode cloud`: the dashboard and the bots on a server. Needs the dashboard.
    Cloud,
    /// The features behind the dashboard's labs switch: remote agents, Walk Away, phone pairing, shared rooms, jam
    /// links and preview links. The server answers for them where they are missing. Needs the dashboard.
    Labs,
    /// The tools that built-in riffs use: charts, diagrams, pictures, page checks, research and trials.
    RiffTools,
    /// The disposable Linux test room in QEMU, for the check of a swarm and for evaluations.
    VmRoom,
}

impl Feature {
    const ALL: [Self; 6] = [
        Self::Acp,
        Self::Dashboard,
        Self::Cloud,
        Self::Labs,
        Self::RiffTools,
        Self::VmRoom,
    ];

    /// Its name in `Cargo.toml` and in `recode capabilities`.
    const fn name(self) -> &'static str {
        match self {
            Self::Acp => "acp",
            Self::Dashboard => "dashboard",
            Self::Cloud => "cloud",
            Self::Labs => "labs",
            Self::RiffTools => "riff-tools",
            Self::VmRoom => "vm-room",
        }
    }

    const fn commands(self) -> &'static [&'static str] {
        match self {
            Self::Acp => &["acp"],
            Self::Dashboard => &["dashboard", "desktop"],
            Self::Cloud => &["cloud"],
            Self::Labs | Self::RiffTools | Self::VmRoom => &[],
        }
    }

    /// The flags of `recode` itself that need it.
    const fn flags(self) -> &'static [&'static str] {
        match self {
            Self::VmRoom => &["--swarm-vm", "--eval-vm"],
            Self::Acp | Self::Dashboard | Self::Cloud | Self::Labs | Self::RiffTools => &[],
        }
    }

    /// The tools of the model that it brings.
    fn tools(self) -> Vec<&'static str> {
        match self {
            Self::RiffTools => Agent::riff_tool_names(),
            Self::Acp | Self::Dashboard | Self::Cloud | Self::Labs | Self::VmRoom => Vec::new(),
        }
    }

    /// `with` in a build that has this part, else `without`: for advice that names one of its commands.
    pub(crate) const fn advice<'a>(self, with: &'a str, without: &'a str) -> &'a str {
        if self.is_built() { with } else { without }
    }

    pub(crate) const fn is_built(self) -> bool {
        match self {
            Self::Acp => cfg!(feature = "acp"),
            Self::Dashboard => cfg!(feature = "dashboard"),
            Self::Cloud => cfg!(feature = "cloud"),
            Self::Labs => cfg!(feature = "labs"),
            Self::RiffTools => cfg!(feature = "riff-tools"),
            Self::VmRoom => cfg!(feature = "vm-room"),
        }
    }
}

/// Something was asked for that this build does not have.
#[derive(Debug, thiserror::Error)]
#[error(
    "{asked} is not in this build of recode. Nothing was started or changed. `recode update` installs \
     the released build, which has every part; when you build it yourself, add `--features {}`.",
    .feature.name()
)]
pub(crate) struct NotBuilt {
    pub feature: Feature,
    /// What was asked for, as the person knows it.
    pub asked: String,
}

impl Coded for NotBuilt {
    fn code(&self) -> &'static str {
        "feature_not_built"
    }
}

/// End the program with the usage exit code when `error` is about a part that was left out.
pub(crate) fn exit_if_not_built(error: &anyhow::Error) {
    let Some(missing) = error.downcast_ref::<NotBuilt>() else {
        return;
    };
    let said = super::terminal_safe_field(&missing.to_string());
    eprintln!("Error: {said} ({})", missing.code());
    std::process::exit(recode_line::EXIT_USAGE);
}

/// Refuses a flag of a part that this build lacks, before anything is read.
pub(crate) fn check_flags(args: &super::Args) -> anyhow::Result<()> {
    let feature = Feature::VmRoom;
    let flags = [
        (&args.swarm_vm, "`recode --swarm-vm`"),
        (&args.eval_vm, "`recode --eval-vm`"),
    ];
    match flags.into_iter().find(|(room, _)| room.is_some()) {
        Some((_, flag)) if !feature.is_built() => {
            let asked = flag.to_owned();
            Err(NotBuilt { feature, asked }.into())
        }
        _ => Ok(()),
    }
}

/// The test room that this file describes.
pub(crate) fn test_room(config: Option<&Path>) -> anyhow::Result<Option<Arc<dyn TestRoom>>> {
    let Some(config) = config else {
        return Ok(None);
    };
    #[cfg(feature = "vm-room")]
    return Ok(Some(Arc::new(recode_tools::VmConfig::from_file(config)?)));
    #[cfg(not(feature = "vm-room"))]
    {
        let (feature, asked) = (
            Feature::VmRoom,
            format!("The test room {}", config.display()),
        );
        Err(NotBuilt { feature, asked }.into())
    }
}

/// Refuses to start a dashboard with the labs features on (`RECODE_LABS=1`) when this build has none of them.
#[cfg(feature = "dashboard")]
pub(crate) fn check_labs() -> anyhow::Result<()> {
    let feature = Feature::Labs;
    if feature.is_built() || recode_server::cloud_auth::labs_asked_for() != Some(true) {
        return Ok(());
    }
    let asked = "What `RECODE_LABS` turns on".to_owned();
    Err(NotBuilt { feature, asked }.into())
}

/// The parts this build has, the ones it lacks, and what such a build is called.
fn parts() -> (Vec<Feature>, Vec<Feature>, &'static str) {
    let (built, missing): (Vec<_>, Vec<_>) =
        Feature::ALL.into_iter().partition(|part| part.is_built());
    let name = match built[..] {
        [] => "minimal",
        [Feature::Acp, Feature::Dashboard, Feature::RiffTools] => "standard",
        [Feature::Dashboard, Feature::Labs] => "labs",
        _ if missing.is_empty() => "full",
        _ => "custom",
    };
    (built, missing, name)
}

/// What `recode --doctor` says about the build.
pub(crate) fn build_line() -> String {
    let (_, missing, name) = parts();
    if missing.is_empty() {
        return format!("Build: {name}, with every part.");
    }
    let commands = missing
        .iter()
        .flat_map(|part| part.commands().iter().chain(part.flags()));
    let commands = commands.map(|command| format!("`recode {command}`"));
    let tools = missing.iter().flat_map(|part| part.tools());
    let labs = missing.contains(&Feature::Labs);
    let lacks: Vec<_> = commands
        .chain(tools.map(|tool| format!("`{tool}`")))
        .chain(labs.then(|| "the labs features of the dashboard".to_owned()))
        .collect();
    format!(
        "Build: {name}, without {} (feature_not_built). `recode update` installs the released build, \
         which has every part.",
        lacks.join(", ")
    )
}

/// The `build` section of `recode capabilities`.
pub(crate) fn build_report() -> Value {
    let (built, missing, name) = parts();
    let names: Vec<_> = built.into_iter().map(Feature::name).collect();
    let missing: Vec<_> = missing
        .into_iter()
        .map(|part| {
            json!({ "feature": part.name(), "commands": part.commands(), "flags": part.flags(), "tools": part.tools() })
        })
        .collect();
    json!({ "format": "recode-build@v1", "name": name, "features": names, "missing": missing })
}

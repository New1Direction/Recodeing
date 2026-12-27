//! What stands in for the parts this build was made without. Each has the names the rest of the
//! program uses of the real one, and answers with [`NotBuilt`].

use super::{Feature, NotBuilt};
use anyhow::Result;
use std::ffi::OsString;

/// Takes whatever was typed, `--help` too, so that the answer is about the part.
#[derive(clap::Args, Clone, Debug)]
#[command(disable_help_flag = true)]
pub(crate) struct Anything {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    _given: Vec<OsString>,
}

/// The answer to the command that was typed.
fn missing_command(feature: Feature) -> Result<()> {
    // A command is the first argument: options of `recode` itself cannot come before one.
    let typed = std::env::args_os().nth(1).unwrap_or_default();
    let asked = format!("`recode {}`", typed.to_string_lossy());
    Err(NotBuilt { feature, asked }.into())
}

#[cfg(not(feature = "acp"))]
pub(crate) mod acp {
    use super::{Feature, Result, missing_command};

    pub(crate) use super::Anything as AcpArgs;

    pub(crate) async fn run(_args: AcpArgs) -> Result<()> {
        missing_command(Feature::Acp)
    }
}

#[cfg(not(feature = "cloud"))]
pub(crate) mod cloud {
    use super::{Feature, Result, missing_command};

    pub(crate) use super::Anything as CloudArgs;

    pub(crate) async fn run(_args: CloudArgs) -> Result<()> {
        missing_command(Feature::Cloud)
    }
}

#[cfg(not(feature = "dashboard"))]
pub(crate) mod dashboard_start {
    use super::{Feature, Result, missing_command};
    use crate::commands::Command;

    pub(crate) async fn run(_command: Command) -> Result<()> {
        missing_command(Feature::Dashboard)
    }
}

#[cfg(not(feature = "dashboard"))]
pub(crate) mod dashboard {
    use super::Feature;
    use serde_json::{Value, json};

    pub(crate) fn capabilities() -> Value {
        let feature = Feature::Dashboard.name();
        json!({ "available": false, "code": "feature_not_built", "feature": feature })
    }
}

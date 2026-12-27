//! A spend ceiling given to `recode` from outside, in an environment variable, and one that a person
//! names in dollars on a page.
//!
//! Whoever starts `recode` for someone else (the dashboard for a remote agent, a bot for its
//! worker) says with [`MAX_COST_ENV`] the most one take may cost. It is an upper bound on
//! `limits.max_cost_micro_usd`: it can lower that ceiling, and is the ceiling when the settings
//! have none, but never raises it. This module is the only place that reads the variable, so
//! every front end keeps the same rule.
//!
//! A value that is not a whole number of micro-dollars above zero is an error, not "no ceiling".
//! `0` is one too, as it is for the setting: a ceiling of nothing could never let a request go.
//!
//! An amount in dollars is read by [`Offered`]: one outside what may be set there is refused, because
//! a ceiling that is quietly raised spends what nobody agreed to.
//!
//! # Limits
//!
//! - The bound is on each take, not on a sum. Two `recode` processes started with the same value
//!   may each spend it.
//! - Only this version of `recode` and later ones read it. An older one ignores it.

use crate::config::{Limits, Settings};
use crate::dollars::{Digits, dollars, micro_usd};
use crate::error::Coded;
use std::ffi::{OsStr, OsString};

/// The variable that holds the ceiling, in micro-dollars.
pub const MAX_COST_ENV: &str = "RECODE_MAX_COST_MICRO_USD";

/// [`MAX_COST_ENV`] is set to something that is not a ceiling. The value itself is left out: it
/// may be anything at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "{MAX_COST_ENV} must be a whole number of micro-dollars from 1 to {max}, so nothing was sent; correct it, or unset it",
    max = u64::MAX
)]
pub struct CeilingInvalid;

impl Coded for CeilingInvalid {
    fn code(&self) -> &'static str {
        "spend_ceiling_invalid"
    }
}

/// The ceiling in this process's environment. `None` when the variable is not set.
pub fn from_env() -> Result<Option<u64>, CeilingInvalid> {
    parse(std::env::var_os(MAX_COST_ENV).as_deref())
}

/// `own`, or the ceiling in this process's environment when that is lower or there is no `own`.
pub fn lowered(own: Option<u64>) -> Result<Option<u64>, CeilingInvalid> {
    Ok(lower(own, from_env()?))
}

/// [`lowered`], with `outside` as what [`MAX_COST_ENV`] says.
pub fn lowered_by(
    own: Option<u64>,
    outside: Option<&OsStr>,
) -> Result<Option<u64>, CeilingInvalid> {
    Ok(lower(own, parse(outside)?))
}

/// `settings` with [`lowered`] applied to `limits.max_cost_micro_usd`: what a front end acts on.
pub fn applied(settings: Settings) -> Result<Settings, CeilingInvalid> {
    let max_cost_micro_usd = lowered(settings.limits.max_cost_micro_usd)?;
    Ok(Settings {
        limits: Limits {
            max_cost_micro_usd,
            ..settings.limits
        },
        ..settings
    })
}

/// What [`MAX_COST_ENV`] should say for a `recode` started under a cap of `cap`, by a process
/// whose own environment says `inherited`. The lower of the two holds. An inherited value that
/// is not a ceiling is passed on as it is, so the child refuses it instead of it being lost.
pub fn for_child(cap: u64, inherited: Option<&OsStr>) -> OsString {
    match (parse(inherited), inherited) {
        (Err(CeilingInvalid), Some(unreadable)) => unreadable.to_owned(),
        (outside, _) => lower(Some(cap), outside.unwrap_or(None))
            .unwrap_or(cap)
            .to_string()
            .into(),
    }
}

/// What a ceiling may be in one place where a person names it in dollars. All in micro-dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offered {
    /// What it is when they name none.
    pub default: u64,
    pub least: u64,
    pub most: u64,
}

impl Offered {
    /// The ceiling that `asked`, an amount in dollars, stands for.
    pub fn read(&self, asked: Option<f64>) -> Result<u64, CeilingOutside> {
        let Some(asked) = asked else {
            return Ok(self.default);
        };
        micro_usd(asked)
            .filter(|cap| (self.least..=self.most).contains(cap))
            .ok_or(CeilingOutside {
                least: self.least,
                most: self.most,
            })
    }
}

/// The amount asked for is not one that may be set there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "a spending limit here is from {} to {}, so nothing was started",
    dollars(*.least, Digits::Exact),
    dollars(*.most, Digits::Exact)
)]
pub struct CeilingOutside {
    least: u64,
    most: u64,
}

impl Coded for CeilingOutside {
    fn code(&self) -> &'static str {
        "spend_ceiling_outside"
    }
}

fn lower(own: Option<u64>, outside: Option<u64>) -> Option<u64> {
    match (own, outside) {
        (Some(own), Some(outside)) => Some(own.min(outside)),
        (own, outside) => own.or(outside),
    }
}

/// Digits only: `u64::from_str` would also take a leading `+`.
fn parse(value: Option<&OsStr>) -> Result<Option<u64>, CeilingInvalid> {
    let Some(value) = value else {
        return Ok(None);
    };
    value
        .to_str()
        .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|text| text.parse::<u64>().ok())
        .filter(|ceiling| *ceiling > 0)
        .map(Some)
        .ok_or(CeilingInvalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Option<u64>, CeilingInvalid> {
        parse(Some(OsStr::new(text)))
    }

    #[test]
    fn a_ceiling_is_a_whole_number_above_zero() {
        assert_eq!(parse(None), Ok(None));
        assert_eq!(read("1"), Ok(Some(1)));
        assert_eq!(read("2500000"), Ok(Some(2_500_000)));
        assert_eq!(read(&u64::MAX.to_string()), Ok(Some(u64::MAX)));
        for bad in ["", "0", "000", "-1", "+1", " 1", "1 ", "1.0", "1e6", "x"] {
            assert_eq!(read(bad), Err(CeilingInvalid), "`{bad}`");
        }
        assert_eq!(read("18446744073709551616"), Err(CeilingInvalid));
    }

    #[test]
    fn a_ceiling_outside_what_is_offered_is_refused_and_not_changed() {
        let offered = Offered {
            default: 5_000_000,
            least: 250_000,
            most: 250_000_000,
        };
        assert_eq!(offered.read(None), Ok(5_000_000));
        assert_eq!(offered.read(Some(0.25)), Ok(250_000));
        assert_eq!(offered.read(Some(2.01)), Ok(2_010_000));
        assert_eq!(offered.read(Some(250.0)), Ok(250_000_000));
        for bad in [0.1, 0.0, -1.0, 250.01, 1e30, f64::NAN, f64::INFINITY] {
            let refused = offered.read(Some(bad)).unwrap_err();
            assert_eq!(refused.code(), "spend_ceiling_outside", "{bad}");
            assert_eq!(
                refused.to_string(),
                "a spending limit here is from $0.25 to $250.00, so nothing was started"
            );
        }
    }

    #[test]
    fn the_lower_ceiling_holds() {
        assert_eq!(lower(None, None), None);
        assert_eq!(lower(Some(5), None), Some(5));
        assert_eq!(lower(None, Some(5)), Some(5));
        assert_eq!(lower(Some(5), Some(9)), Some(5));
        assert_eq!(lower(Some(9), Some(5)), Some(5));
    }

    #[test]
    fn a_ceiling_from_elsewhere_lowers_or_is_refused() {
        let under = |outside: Option<&str>| lowered_by(Some(7), outside.map(OsStr::new));
        assert_eq!(under(None), Ok(Some(7)));
        assert_eq!(under(Some("3")), Ok(Some(3)));
        assert_eq!(under(Some("30")), Ok(Some(7)));
        assert_eq!(under(Some("soon")), Err(CeilingInvalid));
        assert_eq!(lowered_by(None, Some(OsStr::new("3"))), Ok(Some(3)));
    }

    #[test]
    fn a_child_gets_the_lower_cap_or_the_value_that_cannot_be_read() {
        let child = |inherited: Option<&str>| for_child(7, inherited.map(OsStr::new));
        assert_eq!(child(None), "7");
        assert_eq!(child(Some("3")), "3");
        assert_eq!(child(Some("30")), "7");
        assert_eq!(child(Some("0")), "0");
        assert_eq!(child(Some("")), "");
        assert_eq!(child(Some("soon")), "soon");
    }

    #[test]
    fn the_error_names_the_variable_and_has_a_code() {
        assert!(CeilingInvalid.to_string().starts_with(MAX_COST_ENV));
        assert_eq!(CeilingInvalid.code(), "spend_ceiling_invalid");
    }
}

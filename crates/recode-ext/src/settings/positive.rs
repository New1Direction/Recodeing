//! Which settings cannot be 0.

use recode_core::config::Settings;

/// Settings that must be at least 1, by path, with their values: the dashboard's answer limit, and
/// the turn limits and every route's output cap that are set.
pub(super) fn must_be_positive(settings: &Settings) -> Vec<(Vec<String>, u64)> {
    let routes = settings
        .gain
        .modes
        .iter()
        .map(|(name, route)| ("gain", "modes", name, route))
        .chain(
            settings
                .routing
                .channels
                .iter()
                .map(|(name, route)| ("routing", "channels", name, route)),
        );
    let caps = routes.filter_map(|(section, table, name, route)| {
        let cap = route.max_output_tokens?;
        let path = [section, table, name.as_str(), "max_output_tokens"];
        Some((path.map(str::to_string).to_vec(), u64::from(cap)))
    });
    let limits = &settings.limits;
    [
        (
            "dashboard_ask_timeout_ms",
            Some(limits.dashboard_ask_timeout_ms),
        ),
        ("max_steps", limits.max_steps.map(u64::from)),
        (
            "max_identical_failures",
            limits.max_identical_failures.map(u64::from),
        ),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((vec!["limits".into(), name.into()], value?)))
    .chain(caps)
    .collect()
}

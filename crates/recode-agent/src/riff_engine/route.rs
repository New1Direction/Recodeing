//! What riffs do differently per model: how many helpers, how long they may work, how hard they
//! think, and how much one reply may hold.
//!
//! The advice a riff gives a model in words is in the riff's own `models` section. This table
//! holds only what the program itself decides. Unknown models get the careful row.

use recode_core::{Effort, ModelCaps};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    /// The row's name, for the trace.
    pub(crate) family: &'static str,
    /// How many helpers run at once.
    pub(crate) helpers: usize,
    /// How many requests one helper may make.
    pub(crate) steps: usize,
    /// What a helper starts with. Its quotes are checked by the program, so it can start low; a
    /// helper that fails the check is asked again with `harder`.
    pub(crate) effort: Option<Effort>,
    pub(crate) harder: Option<Effort>,
    /// The output limit of the main model's replies while a riff is in use.
    pub(crate) output: u32,
}

const fn row(
    family: &'static str,
    helpers: usize,
    steps: usize,
    effort: Option<Effort>,
    harder: Option<Effort>,
    output: u32,
) -> Route {
    Route {
        family,
        helpers,
        steps,
        effort,
        harder,
        output,
    }
}

const LOW: Option<Effort> = Some(Effort::Low);
const MEDIUM: Option<Effort> = Some(Effort::Medium);
const HIGH: Option<Effort> = Some(Effort::High);

/// The longest matching beginning wins.
const ROUTES: &[(&str, Route)] = &[
    (
        "claude-opus-5-6",
        row("opus-5.6", 4, 10, LOW, MEDIUM, 32_000),
    ),
    ("claude-opus-", row("opus", 4, 10, LOW, HIGH, 32_000)),
    ("claude-fable-", row("fable", 4, 10, LOW, HIGH, 32_000)),
    ("claude-sonnet-", row("sonnet", 4, 10, MEDIUM, HIGH, 32_000)),
    ("claude-haiku-", row("haiku", 3, 8, MEDIUM, HIGH, 24_000)),
    ("gpt-", row("gpt", 3, 10, MEDIUM, HIGH, 32_000)),
    ("gemini-", row("gemini", 3, 10, MEDIUM, HIGH, 32_000)),
];
const CAREFUL: Route = row("other", 2, 8, None, None, 16_000);

/// The row for `model`, held to what the model can do.
pub(crate) fn route(model: &str, caps: &ModelCaps) -> Route {
    let name = model.rsplit('/').next().unwrap_or(model);
    let mut route = ROUTES
        .iter()
        .filter(|(start, _)| name.starts_with(start))
        .max_by_key(|(start, _)| start.len())
        .map_or(CAREFUL, |(_, route)| *route);
    let able = |effort: Option<Effort>| effort.filter(|effort| caps.efforts.contains(effort));
    route.effort = able(route.effort);
    route.harder = able(route.harder);
    if let Some(most) = caps.max_output_tokens {
        route.output = route.output.min(most);
    }
    // A reply this long needs room in the window for the conversation around it.
    if let Some(window) = caps.context_window {
        route.output = route
            .output
            .min(u32::try_from(window / 4).unwrap_or(u32::MAX));
    }
    route
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_llm::caps::caps;

    #[test]
    fn each_model_gets_its_row_and_nothing_it_cannot_do() {
        let of = |model: &str| route(model, &caps(model));
        assert_eq!(of("claude-opus-5-6").family, "opus-5.6");
        assert_eq!(of("claude-opus-5-6").harder, Some(Effort::Medium));
        assert_eq!(of("claude-opus-5-5").family, "opus");
        assert_eq!(of("openrouter/claude-sonnet-5-6").family, "sonnet");
        let unknown = of("some-local-model");
        assert_eq!((unknown.family, unknown.effort), ("other", None));
        let small = ModelCaps {
            context_window: Some(16_000),
            max_output_tokens: Some(8_000),
            ..caps("claude-haiku-5-5")
        };
        assert_eq!(route("claude-haiku-5-5", &small).output, 4_000);
    }
}

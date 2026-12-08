//! The active theme's colours, resolved once per frame for the terminal UI.

use crate::render::theme_color;
use ratatui::style::Color;
use recode_core::theme::ThemePack;

/// Theme colours as terminal colours. A colour the theme does not parse falls back to a plain
/// terminal colour, so a broken theme still draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Palette {
    /// The whole screen's background.
    pub(crate) bg: Color,
    /// Popups and side panes.
    pub(crate) panel: Color,
    /// Shaded blocks, such as the person's own messages.
    pub(crate) card: Color,
    /// Separators and quiet lines.
    pub(crate) border: Color,
    pub(crate) text: Color,
    pub(crate) muted: Color,
    /// Visible but calm: the prompt box, hints and thinking.
    pub(crate) dim: Color,
    pub(crate) accent: Color,
    pub(crate) accent_ink: Color,
    pub(crate) secondary: Color,
    pub(crate) danger: Color,
}

impl Palette {
    pub(crate) fn from_theme(theme: &ThemePack) -> Self {
        let c = &theme.colors;
        Self {
            bg: theme_color(&c.bg, Color::Reset),
            panel: theme_color(&c.panel, Color::Reset),
            card: theme_color(&c.card, Color::DarkGray),
            border: theme_color(&c.border, Color::DarkGray),
            text: theme_color(&c.text, Color::Reset),
            muted: theme_color(&c.muted, Color::Gray),
            dim: theme_color(&c.dim, Color::DarkGray),
            accent: theme_color(&c.accent, Color::Cyan),
            accent_ink: theme_color(&c.accent_ink, Color::Black),
            secondary: theme_color(&c.secondary, Color::Magenta),
            danger: theme_color(&c.danger, Color::Red),
        }
    }
}

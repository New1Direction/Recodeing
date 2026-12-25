//! Checking a rendered page: what a careful reviewer would measure, measured.
//!
//! [`MEASURE`] runs in the page and returns facts; [`judge`] compares them with fixed limits. The
//! split keeps every limit in one place, with tests, and lets the page side stay free of opinion.
//! Contrast over pictures and gradients is read from pixels: the caller hides the text, takes a
//! picture, and gives it back to the page ([`HIDE`], [`pixels`]).
//!
//! Limits marked WCAG are from the Web Content Accessibility Guidelines 2.2. The pixel method
//! (median, and the darkest or brightest seventh of the area) and many of the layout and
//! stock-look rules come from the `gemini-frontend-design` and `nano-banana-parallax` skills of
//! google-gemini/demolab, Apache License 2.0, Copyright 2026 Google LLC. There they are prose for
//! a model to follow; here they are measured.
//!
//! # Limits
//!
//! A page without findings can still be poor. This cannot tell whether an `alt` text is true,
//! whether the design suits its subject, or how a screen reader sounds. Style sheets from other
//! origins cannot be read; they are counted and reported.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub mod ride;

/// Evaluates to a JSON string that [`Measures`] reads.
pub const MEASURE: &str = include_str!("audit/measure.js");
/// Makes text transparent before the picture for [`pixels`].
pub const HIDE: &str = "window.__recode.hide()";

/// An expression that reads the contrast of text over pictures from a PNG of the page without
/// its text. Evaluates to a JSON string that [`Pixels`] reads.
pub fn pixels(png_base64: &str) -> String {
    // Base64 has no characters that end a string.
    format!("window.__recode.pixels(\"data:image/png;base64,{png_base64}\")")
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Few {
    pub count: usize,
    pub first: Vec<Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Overflow {
    pub by: f64,
    pub first: Vec<Value>,
}

/// What [`MEASURE`] returns.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Measures {
    pub view: Size,
    pub page: Size,
    pub text_length: usize,
    pub title: String,
    pub lang: String,
    pub viewport: bool,
    pub zoom_blocked: bool,
    pub main: bool,
    pub h1: usize,
    pub skips: Few,
    pub no_alt: Few,
    pub broken: Few,
    pub unnamed: Few,
    pub fake_buttons: Few,
    pub tiny: Few,
    pub twice: Few,
    pub jumps: Few,
    pub low_contrast: Few,
    pub over_pictures: usize,
    pub invisible: Few,
    /// Characters of text at each size in pixels.
    pub sizes: BTreeMap<String, usize>,
    pub families: BTreeMap<String, usize>,
    pub small: Few,
    pub wide: Few,
    pub tight: Few,
    pub overflow: Overflow,
    pub cut: Few,
    pub overlaps: Few,
    pub transition_all: usize,
    pub animated: bool,
    pub reduced_motion: bool,
    pub outline_removed: bool,
    pub slow: Few,
    pub unread_sheets: usize,
    pub dashes: usize,
    pub stock: BTreeMap<String, Few>,
    pub remote: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Pixels {
    pub measured: usize,
    pub low: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Someone cannot use or read the page.
    Error,
    /// Worse than it should be.
    Warning,
    /// A look that usually means nobody chose it. Keep it when it was chosen.
    Taste,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finding {
    pub level: Level,
    /// A stable name, such as `contrast`.
    pub rule: &'static str,
    pub text: String,
    /// Where it was seen: `desktop`, `mobile`, or a stop such as `desktop p=0.4`.
    pub views: Vec<String>,
}

/// Lists the first places something was seen: `h2.price "From $20" (2.9:1), ...`.
fn places(few: &Few, more: impl Fn(&Value) -> String) -> String {
    let mut out: Vec<String> = few
        .first
        .iter()
        .map(|one| {
            let mut text = one["where"].as_str().unwrap_or("?").to_string();
            if let Some(said) = one["text"].as_str().filter(|said| !said.is_empty()) {
                let _ = write!(text, " \"{said}\"");
            }
            let extra = more(one);
            if !extra.is_empty() {
                let _ = write!(text, " ({extra})");
            }
            text
        })
        .collect();
    if few.count > few.first.len() {
        out.push(format!("and {} more", few.count - few.first.len()));
    }
    out.join("; ")
}

fn plain(few: &Few) -> String {
    places(few, |_| String::new())
}

/// Findings for one view. `narrow` applies the touch-screen limits.
pub fn judge(measures: &Measures, pixels: Option<&Pixels>, narrow: bool) -> Vec<Finding> {
    use Level::{Error, Taste, Warning};
    let mut out: Vec<Finding> = Vec::new();
    let mut add = |level, rule, text: String| {
        out.push(Finding {
            level,
            rule,
            text,
            views: Vec::new(),
        });
    };
    let m = measures;
    if m.text_length < 20 {
        add(Error, "blank", "the page shows almost no text".into());
    }
    if m.title.trim().is_empty() {
        add(Error, "title", "the page has no title (WCAG 2.4.2)".into());
    }
    if m.lang.trim().is_empty() {
        add(Error, "lang", "`<html>` has no `lang` (WCAG 3.1.1)".into());
    }
    if !m.viewport {
        add(
            Error,
            "viewport",
            "no viewport meta tag, so phones show a shrunken desktop page".into(),
        );
    } else if m.zoom_blocked {
        add(
            Error,
            "zoom",
            "the viewport meta tag stops people from zooming (WCAG 1.4.4)".into(),
        );
    }
    if !m.main {
        add(Warning, "main", "no `<main>` landmark".into());
    }
    if m.h1 != 1 {
        add(
            Warning,
            "h1",
            format!("{} `h1` headings; one names the page", m.h1),
        );
    }
    let ratio = |one: &Value| format!("{}:1, needs {}:1", one["ratio"], one["need"]);
    let listed: [(&Few, Level, &'static str, &str); 11] = [
        (
            &m.skips,
            Warning,
            "heading_order",
            "heading levels are skipped at",
        ),
        (
            &m.no_alt,
            Error,
            "alt",
            "images without `alt` (WCAG 1.1.1):",
        ),
        (
            &m.broken,
            Error,
            "broken_image",
            "images that did not load:",
        ),
        (
            &m.unnamed,
            Error,
            "name",
            "controls a screen reader cannot name (WCAG 4.1.2):",
        ),
        (
            &m.fake_buttons,
            Error,
            "keyboard",
            "clickable elements the keyboard cannot reach (WCAG 2.1.1):",
        ),
        (&m.twice, Warning, "duplicate_id", "ids used twice:"),
        (
            &m.jumps,
            Warning,
            "tab_order",
            "positive `tabindex` changes the tab order at",
        ),
        (
            &m.invisible,
            Error,
            "invisible_text",
            "text that stays invisible after loading and scrolling:",
        ),
        (&m.cut, Error, "cut_text", "text cut off by its box:"),
        (
            &m.tight,
            Warning,
            "line_height",
            "long text set tighter than 1.35 at",
        ),
        (
            &m.slow,
            Warning,
            "slow_control",
            "controls that take over 400 ms to react:",
        ),
    ];
    for (few, level, rule, lead) in listed {
        if few.count > 0 {
            add(level, rule, format!("{lead} {}", plain(few)));
        }
    }
    if m.low_contrast.count > 0 {
        add(
            Error,
            "contrast",
            format!(
                "text too close to its background (WCAG 1.4.3): {}",
                places(&m.low_contrast, ratio)
            ),
        );
    }
    match pixels {
        Some(pixels) if !pixels.low.is_empty() => {
            let few = Few {
                count: pixels.low.len(),
                first: pixels.low.iter().take(5).cloned().collect(),
            };
            let text = places(&few, |one| {
                format!(
                    "typical {}:1, worst part {}:1, needs {}:1",
                    one["ratio"], one["worst"], one["need"]
                )
            });
            add(
                Error,
                "contrast_over_picture",
                format!("text hard to read over the picture or gradient behind it: {text}"),
            );
        }
        None if m.over_pictures > 0 => add(
            Warning,
            "contrast_unmeasured",
            format!(
                "{} texts lie over pictures or gradients and could not be measured",
                m.over_pictures
            ),
        ),
        _ => {}
    }
    if m.overflow.by > 0.0 {
        let few = Few {
            count: m.overflow.first.len(),
            first: m.overflow.first.clone(),
        };
        add(
            Error,
            "overflow",
            format!(
                "the page scrolls sideways by {} px at {} px wide: {}",
                m.overflow.by,
                m.view.width,
                places(&few, |one| format!("ends at {} px", one["right"]))
            ),
        );
    }
    if m.overlaps.count > 0 {
        add(
            Error,
            "overlap",
            format!(
                "texts on top of each other: {}",
                places(&m.overlaps, |one| format!(
                    "with \"{}\"",
                    one["other"].as_str().unwrap_or("")
                ))
            ),
        );
    }
    if m.tiny.count > 0 {
        let level = if narrow { Error } else { Warning };
        add(
            level,
            "target_size",
            format!(
                "controls under 24 by 24 px (WCAG 2.5.8): {}",
                places(&m.tiny, |one| one["size"]
                    .as_str()
                    .unwrap_or("")
                    .to_string())
            ),
        );
    }
    if m.small.count > 0 {
        add(
            Warning,
            "small_text",
            format!(
                "text under 12 px: {}",
                places(&m.small, |one| format!("{} px", one["size"]))
            ),
        );
    }
    if m.wide.count > 0 {
        add(
            Warning,
            "line_length",
            format!(
                "lines too long to read easily: {}",
                places(&m.wide, |one| format!(
                    "about {} characters, aim for 45 to 75",
                    one["characters"]
                ))
            ),
        );
    }
    let used = |map: &BTreeMap<String, usize>| {
        map.iter()
            .filter(|(_, count)| **count > 0)
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
    };
    let mut sizes: Vec<f64> = used(&m.sizes)
        .iter()
        .filter_map(|size| size.parse().ok())
        .collect();
    sizes.sort_by(f64::total_cmp);
    if sizes.len() > 9 {
        let list: Vec<String> = sizes.iter().map(f64::to_string).collect();
        add(
            Warning,
            "type_scale",
            format!(
                "{} text sizes ({} px); a scale of 4 to 7 reads as one system",
                sizes.len(),
                list.join(", ")
            ),
        );
    }
    let families = used(&m.families);
    if families.len() > 3 {
        add(
            Warning,
            "families",
            format!("{} font families: {}", families.len(), families.join(", ")),
        );
    }
    if m.outline_removed {
        add(
            Error,
            "focus",
            "the focus outline is removed and nothing replaces it (WCAG 2.4.7)".into(),
        );
    }
    if m.transition_all > 0 {
        add(
            Warning,
            "transition_all",
            "`transition: all` animates things nobody meant to; name the properties".into(),
        );
    }
    if m.animated && !m.reduced_motion {
        add(
            Warning,
            "reduced_motion",
            "things move and `prefers-reduced-motion` is never checked".into(),
        );
    }
    if m.unread_sheets > 0 {
        add(
            Warning,
            "unread_css",
            format!(
                "{} style sheets from other origins could not be read, so rules in them are unchecked",
                m.unread_sheets
            ),
        );
    }
    if !m.remote.is_empty() {
        add(
            Warning,
            "remote",
            format!(
                "loaded from other hosts, so the page breaks without them: {}",
                m.remote.join(", ")
            ),
        );
    }
    for (what, few) in &m.stock {
        let (rule, lead) = match what.as_str() {
            "gradient_text" => ("gradient_text", "text filled with a gradient"),
            "eyebrow" => (
                "eyebrow",
                "a small spaced-out label above a heading; the heading can say it",
            ),
            "numbered_marker" => (
                "numbered_marker",
                "01, 02, 03 markers on things that have no order",
            ),
            "cue_or_badge" => (
                "cue_or_badge",
                "a decorative cue or badge that tells the reader nothing",
            ),
            "emoji_icon" => ("emoji_icon", "emoji standing in for icons"),
            "nested_card" => ("nested_card", "a framed box inside a framed box"),
            "card_grid" => ("card_grid", "a grid of identical framed cards"),
            "glass" if few.count > 1 => ("glass", "frosted-glass panels"),
            "side_stripe" => ("side_stripe", "a rounded box with one thick coloured edge"),
            "violet_gradient" => ("violet_gradient", "a blue-violet gradient"),
            _ => continue,
        };
        add(Taste, rule, format!("{lead}: {}", plain(few)));
    }
    if m.dashes > 3 {
        add(
            Taste,
            "dashes",
            format!("{} long dashes in the copy", m.dashes),
        );
    }
    out
}

/// Puts findings from several views together: the same rule with the same text is said once.
pub fn merge(views: Vec<(String, Vec<Finding>)>) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    for (view, findings) in views {
        for mut finding in findings {
            let same = out
                .iter_mut()
                .find(|known| known.rule == finding.rule && known.text == finding.text);
            if let Some(known) = same {
                known.views.push(view.clone());
            } else {
                finding.views.push(view.clone());
                out.push(finding);
            }
        }
    }
    out.sort_by_key(|finding| finding.level);
    out
}

/// What can be said about a page from its source alone, when there is no browser to draw it.
pub fn from_source(html: &str) -> Vec<Finding> {
    let low = html.to_ascii_lowercase();
    let tag = |name: &str| {
        low.match_indices(&format!("<{name}"))
            .map(|(at, _)| &low[at..low[at..].find('>').map_or(low.len(), |end| at + end)])
            .collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    let mut add = |bad: bool, level, rule, text: &str| {
        if bad {
            out.push(Finding {
                level,
                rule,
                text: text.into(),
                views: vec!["source".into()],
            });
        }
    };
    let titled = low
        .split_once("<title")
        .and_then(|(_, rest)| rest.split_once('>'))
        .is_some_and(|(_, rest)| {
            rest.split("</title")
                .next()
                .is_some_and(|title| !title.trim().is_empty())
        });
    add(
        !titled,
        Level::Error,
        "title",
        "the page has no title (WCAG 2.4.2)",
    );
    add(
        !tag("html").iter().any(|tag| tag.contains("lang=")),
        Level::Error,
        "lang",
        "`<html>` has no `lang` (WCAG 3.1.1)",
    );
    add(
        !tag("meta").iter().any(|tag| tag.contains("viewport")),
        Level::Error,
        "viewport",
        "no viewport meta tag",
    );
    add(
        tag("img").iter().any(|tag| !tag.contains("alt=")),
        Level::Error,
        "alt",
        "an image has no `alt` (WCAG 1.1.1)",
    );
    add(
        low.contains("transition:all") || low.contains("transition: all"),
        Level::Warning,
        "transition_all",
        "`transition: all` animates things nobody meant to",
    );
    add(
        low.contains("@keyframes") && !low.contains("prefers-reduced-motion"),
        Level::Warning,
        "reduced_motion",
        "things move and `prefers-reduced-motion` is never checked",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn clean() -> Value {
        json!({"view": {"width": 1440, "height": 900}, "page": {"width": 1440, "height": 2000}, "text_length": 900,
            "title": "Kestrel", "lang": "en", "viewport": true, "main": true, "h1": 1,
            "sizes": {"16": 700, "40": 30}, "families": {"Inter": 730}})
    }

    fn rules(value: Value, narrow: bool) -> Vec<&'static str> {
        let measures: Measures = serde_json::from_value(value).unwrap();
        judge(&measures, None, narrow)
            .iter()
            .map(|finding| finding.rule)
            .collect()
    }

    #[test]
    fn a_page_that_measures_well_has_no_findings() {
        assert_eq!(rules(clean(), true), Vec::<&str>::new());
    }

    #[test]
    fn each_measure_leads_to_its_finding_and_names_the_place() {
        let one = json!({"count": 7, "first": [{"where": "p.lead", "text": "Hi", "ratio": 2.1, "need": 4.5, "size": "10x10", "other": "x"}]});
        for (key, rule) in [
            ("low_contrast", "contrast"),
            ("no_alt", "alt"),
            ("unnamed", "name"),
            ("cut", "cut_text"),
            ("overlaps", "overlap"),
            ("invisible", "invisible_text"),
            ("skips", "heading_order"),
            ("tiny", "target_size"),
        ] {
            let mut value = clean();
            value[key] = one.clone();
            let measures: Measures = serde_json::from_value(value).unwrap();
            let found = judge(&measures, None, true);
            assert_eq!(found.len(), 1, "{key}");
            assert_eq!(found[0].rule, rule);
            assert!(
                found[0].text.contains("p.lead") && found[0].text.contains("and 6 more"),
                "{}",
                found[0].text
            );
        }
        let mut value = clean();
        value["overflow"] = json!({"by": 40, "first": [{"where": "table", "right": 430}]});
        value["animated"] = json!(true);
        value["over_pictures"] = json!(2);
        assert_eq!(
            rules(value, true),
            ["contrast_unmeasured", "overflow", "reduced_motion"]
        );
    }

    #[test]
    fn a_finding_seen_in_two_views_is_said_once() {
        let finding = |text: &str| Finding {
            level: Level::Error,
            rule: "alt",
            text: text.into(),
            views: vec![],
        };
        let merged = merge(vec![
            ("desktop".into(), vec![finding("a"), finding("b")]),
            ("mobile".into(), vec![finding("a")]),
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].views, ["desktop", "mobile"]);
    }

    #[test]
    fn the_source_alone_shows_only_what_it_can() {
        let bad = from_source("<html><img src=x><style>a{transition:all 1s}</style>");
        let rules: Vec<_> = bad.iter().map(|finding| finding.rule).collect();
        assert_eq!(
            rules,
            ["title", "lang", "viewport", "alt", "transition_all"]
        );
        assert!(
            from_source("<html lang=en><meta name=viewport content=x><title>A</title>").is_empty()
        );
    }
}

//! Scroll-driven stories: a list of scenes becomes one page whose picture is a pure function of
//! how far it is scrolled.
//!
//! What the compiler guarantees, so no page has to get it right again:
//!
//! - scrolling back shows exactly what scrolling forward showed; nothing depends on time;
//! - with scripts off, or for people who ask for less motion, the same scenes read as a normal
//!   page from top to bottom;
//! - the text is real text in document order, and focusing a link in a scene brings it into view;
//! - only the scene on stage and the one entering are painted;
//! - `?p=0.5` holds the page at a point, `?motion=off` shows the still form, and
//!   `document.documentElement.dataset.ready` is set once images are decoded, for screenshots.
//!
//! The scene model (depth planes, reversible progress, a fixed stage, the screenshot hooks and
//! the limit on simultaneous textures) follows the `nano-banana-parallax` skill of
//! google-gemini/demolab, Apache License 2.0, Copyright 2026 Google LLC. That skill has the model
//! write a new WebGL page each time; this is a compiler with no library behind it.
//!
//! # Limits
//!
//! Layers are flat pictures moved by CSS transforms, not a 3D scene. Fonts are the reader's own:
//! nothing is downloaded. Whether text is readable over a picture is measured by the page check,
//! not here.

use crate::color::{Rgba, contrast};
use crate::svg::{escape, num};
use recode_core::Coded;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

pub const MAX_SCENES: usize = 9;
/// Pictures painted at once: more than this and phones start to drop frames.
pub const MAX_TEXTURES: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the scenes are not valid: {0}")]
pub struct SceneError(pub String);

impl Coded for SceneError {
    fn code(&self) -> &'static str {
        "scene_spec"
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Depth {
    Back,
    #[default]
    Middle,
    Front,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    #[default]
    Left,
    Center,
    Right,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// Fills the stage; edges may be cropped.
    #[default]
    Cover,
    /// Shown whole.
    Contain,
}

/// Where a layer is at one end of its scene. Offsets are percent of the stage.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Pose {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub rotate: f64,
    pub opacity: f64,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            rotate: 0.0,
            opacity: 1.0,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// An image file, relative to the page.
    pub src: String,
    /// What it shows. Empty only for decoration.
    #[serde(default)]
    pub alt: String,
    #[serde(default)]
    pub depth: Depth,
    #[serde(default)]
    pub fit: Fit,
    /// The point kept in view when the edges are cropped, in percent from the top left.
    #[serde(default)]
    pub focus: Option<(f64, f64)>,
    /// The same on narrow screens.
    #[serde(default)]
    pub focus_narrow: Option<(f64, f64)>,
    #[serde(default)]
    pub from: Option<Pose>,
    #[serde(default)]
    pub to: Option<Pose>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub label: String,
    pub href: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// Used in links: `#id`.
    pub id: String,
    pub heading: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub place: Place,
    /// How long it stays, in screens of scrolling. 1.5 when missing.
    #[serde(default)]
    pub length: Option<f64>,
    /// The colour behind the layers. The page's ground when empty.
    #[serde(default)]
    pub ground: String,
    /// The text colour. The page's ink when empty.
    #[serde(default)]
    pub ink: String,
    /// A soft panel of the ground colour behind the text, 0 to 1.
    #[serde(default)]
    pub shade: Option<f64>,
    #[serde(default)]
    pub layers: Vec<Layer>,
    /// Up to four short figures shown under the text.
    #[serde(default)]
    pub facts: Vec<Fact>,
    #[serde(default)]
    pub actions: Vec<Action>,
}

/// An ordinary section after the story.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// Where a link on the page may lead.
    #[serde(default)]
    pub id: String,
    pub heading: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub facts: Vec<Fact>,
    #[serde(default)]
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Look {
    pub ground: String,
    pub ink: String,
    pub accent: String,
    /// CSS font lists. Name fonts the reader has; nothing is downloaded.
    pub display_font: String,
    pub body_font: String,
    /// 100 to 900.
    pub display_weight: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSpec {
    pub title: String,
    /// One sentence for search results and link previews.
    pub description: String,
    #[serde(default = "english")]
    pub lang: String,
    #[serde(default)]
    pub look: Look,
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub sections: Vec<Section>,
    #[serde(default)]
    pub footer: String,
    /// Layers follow the pointer a little. Off on touch screens and with reduced motion.
    #[serde(default)]
    pub pointer: bool,
}

fn english() -> String {
    "en".into()
}

#[derive(Clone, Debug)]
pub struct ScenePage {
    pub html: String,
    /// Every image the page names, once each, in order.
    pub images: Vec<String>,
    /// Progress values, one in the middle of each scene, for screenshots.
    pub stops: Vec<f64>,
    pub warnings: Vec<String>,
}

const DEFAULT_FONT: &str = "ui-sans-serif, system-ui, -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, sans-serif";

struct Colors {
    ground: String,
    ink: String,
    accent: String,
    on_accent: String,
}

pub fn render(spec: &SceneSpec) -> Result<ScenePage, SceneError> {
    let mut warnings = Vec::new();
    let colors = check(spec, &mut warnings)?;
    let mut images: Vec<String> = Vec::new();
    let mut body = String::new();
    let lengths: Vec<f64> = spec
        .scenes
        .iter()
        .map(|scene| scene.length.unwrap_or(1.5))
        .collect();
    let total: f64 = lengths.iter().sum();
    let mut start = 0.0;
    let mut stops = Vec::new();
    for (at, (scene, length)) in spec.scenes.iter().zip(&lengths).enumerate() {
        // The page scrolls through `total - 1` screens, because the last one stays on stage.
        stops.push((((start + length / 2.0) / total) * 1000.0).round() / 1000.0);
        write_scene(
            &mut body,
            spec,
            scene,
            at,
            (start / total, length / total),
            &colors,
        );
        for layer in &scene.layers {
            if !images.contains(&layer.src) {
                images.push(layer.src.clone());
            }
        }
        start += length;
    }
    let mut after = String::new();
    for section in &spec.sections {
        let _ = write!(
            after,
            "<section class=\"plain\"{}>\n<h2>{}</h2>\n",
            match section.id.as_str() {
                "" => String::new(),
                id => format!(" id=\"{}\"", escape(id)),
            },
            escape(&section.heading)
        );
        paragraphs(&mut after, &section.body);
        write_facts(&mut after, &section.facts);
        write_actions(&mut after, &section.actions);
        after.push_str("</section>\n");
    }
    let font = |own: &str| {
        if own.trim().is_empty() {
            DEFAULT_FONT.to_string()
        } else {
            own.trim().to_string()
        }
    };
    let vars = format!(
        "--ground:{};--ink:{};--accent:{};--on-accent:{};--display:{};--body:{};--weight:{};--screens:{}",
        colors.ground,
        colors.ink,
        colors.accent,
        colors.on_accent,
        font(&spec.look.display_font),
        font(&spec.look.body_font),
        spec.look.display_weight.unwrap_or(650),
        num(total)
    );
    let html = format!(
        concat!(
            "<!doctype html>\n<html lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\">\n",
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
            "<title>{title}</title>\n<meta name=\"description\" content=\"{description}\">\n",
            "<meta name=\"theme-color\" content=\"{ground}\">\n",
            "<style>\n:root{{{vars}}}\n{style}</style>\n</head>\n<body{pointer}>\n",
            "<a class=\"skip\" href=\"#after\">Skip the story</a>\n<main>\n",
            "<div class=\"track\" id=\"track\">\n<div class=\"stage\">\n{body}</div>\n</div>\n",
            "<div id=\"after\" tabindex=\"-1\">\n{after}</div>\n</main>\n{footer}",
            "<script>\n{script}</script>\n</body>\n</html>\n"
        ),
        lang = escape(&spec.lang),
        title = escape(&spec.title),
        description = escape(&spec.description),
        ground = colors.ground,
        vars = vars,
        style = include_str!("scene/scene.css"),
        pointer = if spec.pointer { " data-pointer" } else { "" },
        body = body,
        after = after,
        footer = if spec.footer.trim().is_empty() {
            String::new()
        } else {
            format!("<footer>{}</footer>\n", escape(&spec.footer))
        },
        script = include_str!("scene/scene.js"),
    );
    Ok(ScenePage {
        html,
        images,
        stops,
        warnings,
    })
}

fn write_scene(
    out: &mut String,
    spec: &SceneSpec,
    scene: &Scene,
    at: usize,
    (start, length): (f64, f64),
    colors: &Colors,
) {
    let place = match scene.place {
        Place::Left => "left",
        Place::Center => "center",
        Place::Right => "right",
        Place::Bottom => "bottom",
    };
    let mut style = String::new();
    for (name, value) in [("ground", &scene.ground), ("ink", &scene.ink)] {
        if !value.is_empty() {
            let _ = write!(style, "--{name}:{value};");
        }
    }
    let ground = if scene.ground.is_empty() {
        &colors.ground
    } else {
        &scene.ground
    };
    if let (Some(shade), Some(color)) = (scene.shade, Rgba::parse(ground)) {
        let _ = write!(
            style,
            "--shade:rgb({} {} {} / {});",
            color.r,
            color.g,
            color.b,
            num(shade.clamp(0.0, 1.0))
        );
    }
    let _ = write!(
        out,
        "<section class=\"scene {place}\" id=\"{}\" data-start=\"{}\" data-length=\"{}\" style=\"{style}\">\n<div class=\"layers\">\n",
        escape(&scene.id),
        exact(start),
        exact(length)
    );
    for layer in &scene.layers {
        let (from, to) = poses(layer);
        let list = |pose: Pose| {
            [pose.x, pose.y, pose.scale, pose.rotate, pose.opacity]
                .map(exact)
                .join(" ")
        };
        let point = |point: (f64, f64)| format!("{}% {}%", num(point.0), num(point.1));
        let focus = layer.focus.unwrap_or((50.0, 50.0));
        let depth = match layer.depth {
            Depth::Back => "back",
            Depth::Middle => "middle",
            Depth::Front => "front",
        };
        let fit = if layer.fit == Fit::Cover {
            "cover"
        } else {
            "contain"
        };
        let _ = writeln!(
            out,
            "<img class=\"layer {depth} {fit}\" src=\"{}\" alt=\"{}\" decoding=\"async\"{} data-from=\"{}\" data-to=\"{}\" style=\"--focus:{};--focus-narrow:{}\">",
            escape(&layer.src),
            escape(&layer.alt),
            if at == 0 {
                " fetchpriority=\"high\""
            } else {
                ""
            },
            list(from),
            list(to),
            point(focus),
            point(layer.focus_narrow.unwrap_or(focus))
        );
    }
    let level = if at == 0 { "h1" } else { "h2" };
    let _ = write!(
        out,
        "</div>\n<div class=\"words\">\n<{level}>{}</{level}>\n",
        escape(&scene.heading)
    );
    paragraphs(out, &scene.body);
    write_facts(out, &scene.facts);
    write_actions(out, &scene.actions);
    out.push_str("</div>\n</section>\n");
    let _ = spec;
}

/// Four decimals: enough for progress values, still short.
fn exact(value: f64) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// A layer's own movement, or the one its depth gives it: near things move more than far ones.
fn poses(layer: &Layer) -> (Pose, Pose) {
    let (from, to) = match layer.depth {
        Depth::Back => (
            Pose {
                scale: 1.04,
                y: 1.0,
                ..Pose::default()
            },
            Pose {
                scale: 1.1,
                y: -1.0,
                ..Pose::default()
            },
        ),
        Depth::Middle => (
            Pose {
                y: 6.0,
                ..Pose::default()
            },
            Pose {
                y: -6.0,
                ..Pose::default()
            },
        ),
        Depth::Front => (
            Pose {
                y: 16.0,
                scale: 1.02,
                ..Pose::default()
            },
            Pose {
                y: -16.0,
                scale: 1.1,
                ..Pose::default()
            },
        ),
    };
    (layer.from.unwrap_or(from), layer.to.unwrap_or(to))
}

fn paragraphs(out: &mut String, text: &str) {
    for part in text
        .split("\n\n")
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let _ = writeln!(out, "<p>{}</p>", escape(part));
    }
}

fn write_facts(out: &mut String, facts: &[Fact]) {
    if facts.is_empty() {
        return;
    }
    out.push_str("<dl class=\"facts\">\n");
    for fact in facts {
        let _ = writeln!(
            out,
            "<div><dt>{}</dt><dd>{}</dd></div>",
            escape(&fact.label),
            escape(&fact.value)
        );
    }
    out.push_str("</dl>\n");
}

fn write_actions(out: &mut String, actions: &[Action]) {
    if actions.is_empty() {
        return;
    }
    out.push_str("<p class=\"actions\">\n");
    for (at, action) in actions.iter().enumerate() {
        let class = if at == 0 { "main" } else { "other" };
        let _ = writeln!(
            out,
            "<a class=\"{class}\" href=\"{}\">{}</a>",
            escape(&action.href),
            escape(&action.label)
        );
    }
    out.push_str("</p>\n");
}

fn is_id(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Links a page may carry: into itself, relative, and web or mail addresses.
fn safe_link(href: &str) -> bool {
    let href = href.trim();
    let scheme = href.split(['/', '?', '#']).next().unwrap_or("");
    !href.is_empty()
        && match scheme.split_once(':') {
            None => !href.starts_with("//"),
            Some((scheme, _)) => {
                ["https", "http", "mailto", "tel"].contains(&scheme.to_ascii_lowercase().as_str())
            }
        }
}

/// An image named by a page: a relative path, no scheme, nothing above the page's folder tree
/// checked here (the caller resolves it).
fn safe_image(src: &str) -> bool {
    !src.is_empty()
        && !src.contains(':')
        && !src.starts_with('/')
        && !src.contains('\\')
        && !src.chars().any(char::is_control)
}

fn check(spec: &SceneSpec, warnings: &mut Vec<String>) -> Result<Colors, SceneError> {
    let fail = |text: String| Err(SceneError(text));
    if spec.title.trim().is_empty() || spec.description.trim().is_empty() {
        return fail("`title` and `description` are both needed".into());
    }
    if !(2..=MAX_SCENES).contains(&spec.scenes.len()) {
        return fail(format!(
            "{} scenes; 2 to {MAX_SCENES} make a story",
            spec.scenes.len()
        ));
    }
    if !spec
        .lang
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
        || spec.lang.is_empty()
    {
        return fail(format!("`{}` is not a language code", spec.lang));
    }
    let color = |own: &str, fallback: &str| -> Result<String, SceneError> {
        let text = if own.trim().is_empty() {
            fallback
        } else {
            own.trim()
        };
        Rgba::parse(text)
            .map(|color| color.over(Rgba::solid(255, 255, 255)).hex())
            .ok_or_else(|| SceneError(format!("`{text}` is not a colour")))
    };
    let look = &spec.look;
    let ground = color(&look.ground, "#ffffff")?;
    let ink = color(&look.ink, "#14171a")?;
    let accent = color(&look.accent, &ink)?;
    let parsed = |text: &str| Rgba::parse(text).unwrap_or(Rgba::solid(0, 0, 0));
    let on_accent = ["#ffffff", "#101214"]
        .into_iter()
        .max_by(|a, b| {
            contrast(parsed(a), parsed(&accent)).total_cmp(&contrast(parsed(b), parsed(&accent)))
        })
        .unwrap_or("#ffffff")
        .to_string();
    for font in [&look.display_font, &look.body_font] {
        if !font
            .chars()
            .all(|c| c.is_alphanumeric() || " ,'\"-_".contains(c))
        {
            return fail(format!("`{font}` is not a plain list of font names"));
        }
    }
    if look
        .display_weight
        .is_some_and(|weight| !(100..=900).contains(&weight))
    {
        return fail("`display_weight` is 100 to 900".into());
    }
    let mut ids: Vec<&str> = vec!["track", "after"];
    for (at, scene) in spec.scenes.iter().enumerate() {
        let name = format!("scene {}", at + 1);
        if !is_id(&scene.id) || ids.contains(&scene.id.as_str()) {
            return fail(format!(
                "{name} needs its own `id` of letters, digits and dashes"
            ));
        }
        ids.push(&scene.id);
        if scene.heading.trim().is_empty() {
            return fail(format!("{name} has no `heading`"));
        }
        if scene.heading.chars().count() > 90 || scene.body.chars().count() > 420 {
            return fail(format!(
                "{name} has too much text for a stage: 90 characters of heading and 420 of body fit. Use `sections` for the rest"
            ));
        }
        if scene.layers.len() > 4 || scene.facts.len() > 4 || scene.actions.len() > 2 {
            return fail(format!(
                "{name}: at most 4 layers, 4 facts and 2 actions fit"
            ));
        }
        if !scene
            .length
            .is_none_or(|length| (0.8..=4.0).contains(&length))
        {
            return fail(format!("{name}: `length` is 0.8 to 4 screens"));
        }
        let own_ground = color(&scene.ground, &ground)?;
        let own_ink = color(&scene.ink, &ink)?;
        let ratio = contrast(parsed(&own_ink), parsed(&own_ground));
        if ratio < 4.5 {
            return fail(format!(
                "{name}: text {own_ink} on {own_ground} has {ratio:.1}:1 contrast and needs 4.5:1"
            ));
        }
        for layer in &scene.layers {
            if !safe_image(&layer.src) {
                return fail(format!(
                    "{name}: `{}` is not a relative image path",
                    layer.src
                ));
            }
            if layer.alt.trim().is_empty() && layer.depth == Depth::Middle {
                warnings.push(format!(
                    "{name}: `{}` is a main picture without `alt`",
                    layer.src
                ));
            }
            for pose in [layer.from, layer.to].into_iter().flatten() {
                let fine = pose.x.abs() <= 120.0
                    && pose.y.abs() <= 120.0
                    && (0.1..=4.0).contains(&pose.scale)
                    && pose.rotate.abs() <= 45.0
                    && (0.0..=1.0).contains(&pose.opacity);
                if !fine {
                    return fail(format!(
                        "{name}: a pose is out of range (x, y within 120; scale 0.1 to 4; rotate within 45; opacity 0 to 1)"
                    ));
                }
            }
        }
        if let Some(next) = spec.scenes.get(at + 1) {
            let painted = scene.layers.len() + next.layers.len();
            if painted > MAX_TEXTURES {
                warnings.push(format!(
                    "scenes {} and {} paint {painted} pictures at once; {MAX_TEXTURES} or fewer keeps phones smooth",
                    at + 1, at + 2
                ));
            }
        }
        if scene.layers.is_empty() {
            warnings.push(format!("{name} has no picture"));
        }
    }
    for section in &spec.sections {
        if !section.id.is_empty() {
            if !is_id(&section.id) || ids.contains(&section.id.as_str()) {
                return fail(format!(
                    "section `{}` needs its own `id` of letters, digits and dashes",
                    section.heading
                ));
            }
            ids.push(&section.id);
        }
    }
    let actions = spec
        .scenes
        .iter()
        .flat_map(|scene| &scene.actions)
        .chain(spec.sections.iter().flat_map(|section| &section.actions));
    for action in actions {
        if action.label.trim().is_empty() || !safe_link(&action.href) {
            return fail(format!("`{}` is not a link a page may carry", action.href));
        }
        if let Some(target) = action.href.strip_prefix('#')
            && !ids.contains(&target)
        {
            return fail(format!("`#{target}` leads nowhere on the page"));
        }
    }
    if spec.sections.is_empty() {
        warnings.push("no `sections` after the story: readers who skip it find nothing".into());
    }
    Ok(Colors {
        ground,
        ink,
        accent,
        on_accent,
    })
}

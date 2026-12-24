//! Scroll-driven stories: a list of scenes becomes one page whose picture is a pure function of
//! how far it is scrolled.
//!
//! What the compiler guarantees, so no page has to get it right again:
//!
//! - scrolling back shows exactly what scrolling forward showed; nothing depends on time;
//! - with scripts off, or for people who ask for less motion, the same scenes read as a normal
//!   page from top to bottom;
//! - the text is real text in document order, and focusing a link in a scene brings it into view;
//! - only the scene on stage and the one entering are painted, and the words of one scene are
//!   gone before the next scene comes in, so two headings never show at once;
//! - pictures in `world` stay behind the scenes, with one camera path through the whole story;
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
//! Layers are flat pictures moved by CSS transforms, not a 3D scene. Fonts are the reader's own or
//! files next to the page: nothing is downloaded. Whether text is readable over a picture is measured by the page check,
//! not here.

use crate::color::Rgba;
use crate::svg::{escape, num};
use recode_core::Coded;
use std::fmt::Write as _;

mod check;
mod spec;
use check::{Colors, check};
pub use spec::*;

pub const MAX_SCENES: usize = 9;
/// Pictures painted at once: more than this and phones start to drop frames.
pub const MAX_TEXTURES: usize = 6;
pub const MAX_WORLD: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the scenes are not valid: {0}")]
pub struct SceneError(pub String);

impl Coded for SceneError {
    fn code(&self) -> &'static str {
        "scene_spec"
    }
}

#[derive(Clone, Debug)]
pub struct ScenePage {
    pub html: String,
    /// Every picture and font file the page names, once each, in order.
    pub images: Vec<String>,
    /// Progress values, one in the middle of each scene, for screenshots.
    pub stops: Vec<f64>,
    pub warnings: Vec<String>,
}

/// Headings above this many characters are set smaller.
const LONG_HEADING: usize = 30;
/// A name or a figure of up to this many characters, none of its words above the second number, is
/// set as large as a poster.
const BRIEF_HEADING: (usize, usize) = (14, 8);
const DEFAULT_FONT: &str = "ui-sans-serif, system-ui, -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, sans-serif";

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
    write_bar(&mut body, spec);
    write_world(&mut body, spec);
    images.extend(spec.world.iter().map(|layer| layer.src.clone()));
    images.dedup();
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
    let mut faces = String::new();
    for font in &spec.look.fonts {
        let _ = writeln!(
            faces,
            "@font-face{{font-family:\"{}\";src:url(\"{}\");font-weight:100 900;font-display:swap}}",
            font.name, font.src
        );
        images.push(font.src.clone());
    }
    let html = format!(
        concat!(
            "<!doctype html>\n<html lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\">\n",
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
            "<title>{title}</title>\n<meta name=\"description\" content=\"{description}\">\n",
            "<meta name=\"theme-color\" content=\"{ground}\">\n",
            "<style>\n{faces}:root{{{vars}}}\n{style}</style>\n</head>\n<body{pointer}>\n",
            "<a class=\"skip\" href=\"#after\">Skip the story</a>\n<main>\n",
            "<div class=\"track\" id=\"track\">\n<div class=\"stage\">\n{body}</div>\n</div>\n",
            "<div id=\"after\" tabindex=\"-1\">\n{after}</div>\n</main>\n{footer}",
            "<script>\n{script}</script>\n</body>\n</html>\n"
        ),
        lang = escape(&spec.lang),
        title = escape(&spec.title),
        description = escape(&spec.description),
        ground = colors.ground,
        faces = faces,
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
        Place::TopLeft => "left top",
        Place::TopRight => "right top",
        Place::BottomLeft => "left low",
        Place::BottomRight => "right low",
    };
    let clear = spec.on_world(scene);
    let kind = match (clear, spec.enter(at)) {
        (true, Enter::Wipe) => " clear wipe",
        (true, Enter::Fade) => " clear",
        (false, Enter::Wipe) => " wipe",
        (false, Enter::Fade) => "",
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
        "<section class=\"scene {place}{kind}\" id=\"{}\" data-start=\"{}\" data-length=\"{}\" style=\"{style}\">\n<div class=\"layers\">\n",
        escape(&scene.id),
        exact(start),
        exact(length)
    );
    // The still form has no stage behind it, so there each scene carries its own copy.
    for layer in spec.world.iter().filter(|_| clear) {
        let pose = spec.pose_in(layer, at);
        if pose.opacity < 0.05 {
            continue;
        }
        let _ = writeln!(
            out,
            "<img class=\"still {}\" src=\"{}\" alt=\"{}\" decoding=\"async\" style=\"{}transform:translate({}%,{}%) rotate({}deg) scale({});opacity:{}\">",
            classes(layer.depth, layer.fit),
            escape(&layer.src),
            if at == 0 {
                escape(&layer.alt)
            } else {
                String::new()
            },
            focus(layer.focus, layer.focus_narrow),
            exact(pose.x),
            exact(pose.y),
            exact(pose.rotate),
            exact(pose.scale),
            exact(pose.opacity)
        );
    }
    for layer in &scene.layers {
        let (from, to) = poses(layer);
        let _ = writeln!(
            out,
            "<img class=\"{}\" src=\"{}\" alt=\"{}\" decoding=\"async\"{} data-from=\"{}\" data-to=\"{}\" style=\"{}\">",
            classes(layer.depth, layer.fit),
            escape(&layer.src),
            escape(&layer.alt),
            if at == 0 {
                " fetchpriority=\"high\""
            } else {
                ""
            },
            pose_list(from),
            pose_list(to),
            focus(layer.focus, layer.focus_narrow)
        );
    }
    let level = if at == 0 { "h1" } else { "h2" };
    let _ = write!(
        out,
        "</div>\n<div class=\"words\">\n<{level}{}>{}</{level}>\n",
        match scene.heading.chars().count() {
            long if long > LONG_HEADING => " class=\"long\"",
            brief
                if brief <= BRIEF_HEADING.0 && longest_word(&scene.heading) <= BRIEF_HEADING.1 =>
                " class=\"brief\"",
            _ => "",
        },
        escape(&scene.heading)
    );
    paragraphs(out, &scene.body);
    write_facts(out, &scene.facts);
    write_actions(out, &scene.actions);
    out.push_str("</div>\n</section>\n");
}

fn longest_word(text: &str) -> usize {
    let words = text.split_whitespace().map(|word| word.chars().count());
    words.max().unwrap_or(0)
}

fn classes(depth: Depth, fit: Fit) -> String {
    let depth = match depth {
        Depth::Back => "back",
        Depth::Middle => "middle",
        Depth::Front => "front",
    };
    let fit = if fit == Fit::Cover {
        "cover"
    } else {
        "contain"
    };
    format!("layer {depth} {fit}")
}

fn focus(wide: Option<(f64, f64)>, narrow: Option<(f64, f64)>) -> String {
    let point = |point: (f64, f64)| format!("{}% {}%", num(point.0), num(point.1));
    let wide = wide.unwrap_or((50.0, 50.0));
    format!(
        "--focus:{};--focus-narrow:{};",
        point(wide),
        point(narrow.unwrap_or(wide))
    )
}

fn pose_list(pose: Pose) -> String {
    [pose.x, pose.y, pose.scale, pose.rotate, pose.opacity]
        .map(exact)
        .join(" ")
}

fn write_world(out: &mut String, spec: &SceneSpec) {
    if spec.world.is_empty() {
        return;
    }
    out.push_str("<div class=\"world\">\n");
    for layer in &spec.world {
        let poses: Vec<String> = (0..spec.scenes.len())
            .map(|at| pose_list(spec.pose_in(layer, at)))
            .collect();
        let _ = writeln!(
            out,
            "<img class=\"{}\" src=\"{}\" alt=\"{}\" decoding=\"async\" fetchpriority=\"high\" data-poses=\"{}\" style=\"{}\">",
            classes(layer.depth, layer.fit),
            escape(&layer.src),
            escape(&layer.alt),
            poses.join("|"),
            focus(layer.focus, layer.focus_narrow)
        );
    }
    out.push_str("</div>\n");
}

fn write_bar(out: &mut String, spec: &SceneSpec) {
    let Some(bar) = &spec.bar else { return };
    let _ = write!(
        out,
        "<header class=\"bar\"><a class=\"name\" href=\"#{}\">{}</a>",
        spec.scenes.first().map_or("track", |scene| &scene.id),
        escape(&bar.name)
    );
    if let Some(action) = &bar.action {
        let _ = write!(
            out,
            "<a class=\"go\" href=\"{}\">{}</a>",
            escape(&action.href),
            escape(&action.label)
        );
    }
    out.push_str("</header>\n");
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

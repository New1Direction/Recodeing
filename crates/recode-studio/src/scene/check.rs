//! What a list of scenes must hold before it becomes a page.

use super::{Depth, MAX_SCENES, MAX_TEXTURES, MAX_WORLD, Pose, SceneError, SceneSpec};
use crate::color::{Rgba, contrast};

pub(super) struct Colors {
    pub(super) ground: String,
    pub(super) ink: String,
    pub(super) accent: String,
    pub(super) on_accent: String,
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

fn in_range(pose: Pose, name: &str) -> Result<(), SceneError> {
    let fine = pose.x.abs() <= 120.0
        && pose.y.abs() <= 120.0
        && (0.1..=4.0).contains(&pose.scale)
        && pose.rotate.abs() <= 45.0
        && (0.0..=1.0).contains(&pose.opacity);
    fine.then_some(()).ok_or_else(|| {
        SceneError(format!(
            "{name}: a pose is out of range (x, y within 120; scale 0.1 to 4; rotate within 45; opacity 0 to 1)"
        ))
    })
}

pub(super) fn check(spec: &SceneSpec, warnings: &mut Vec<String>) -> Result<Colors, SceneError> {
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
    for font in &look.fonts {
        let kind = font.src.rsplit('.').next().unwrap_or_default();
        // Plain letters only: the path stands in the style sheet.
        let plain = |c: char| c.is_ascii_alphanumeric() || " -_./".contains(c);
        if !safe_image(&font.src)
            || !font.src.chars().all(plain)
            || !["woff2", "woff", "ttf", "otf"].contains(&kind)
        {
            return fail(format!(
                "`{}` is not a font file given by a path relative to the page",
                font.src
            ));
        }
        let plain = |c: char| c.is_alphanumeric() || " -_".contains(c);
        if font.name.is_empty() || !font.name.chars().all(plain) {
            return fail(format!("`{}` is not a plain font name", font.name));
        }
    }
    if look
        .display_weight
        .is_some_and(|weight| !(100..=900).contains(&weight))
    {
        return fail("`display_weight` is 100 to 900".into());
    }
    if spec.world.len() > MAX_WORLD {
        return fail(format!(
            "{} pictures in `world`; at most {MAX_WORLD}",
            spec.world.len()
        ));
    }
    for layer in &spec.world {
        let name = format!("`world` picture `{}`", layer.src);
        if !safe_image(&layer.src) {
            return fail(format!("{name} is not a relative image path"));
        }
        if layer.poses.len() > 2 && layer.poses.len() != spec.scenes.len() {
            return fail(format!(
                "{name} has {} poses for {} scenes; give one, two (start and end) or one for each scene",
                layer.poses.len(),
                spec.scenes.len()
            ));
        }
        for pose in &layer.poses {
            in_range(*pose, &name)?;
        }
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
        let facts = if at + 1 == spec.scenes.len() { 6 } else { 4 };
        if scene.layers.len() > 4 || scene.facts.len() > facts || scene.actions.len() > 2 {
            return fail(format!(
                "{name}: at most 4 layers, {facts} facts and 2 actions fit"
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
                in_range(pose, &name)?;
            }
        }
        if let Some(next) = spec.scenes.get(at + 1) {
            let shown = |at: usize| {
                spec.world
                    .iter()
                    .filter(move |layer| spec.pose_in(layer, at).opacity > 0.0)
                    .count()
            };
            let world = if spec.on_world(scene) || spec.on_world(next) {
                shown(at).max(shown(at + 1))
            } else {
                0
            };
            let painted = scene.layers.len() + next.layers.len() + world;
            if painted > MAX_TEXTURES {
                warnings.push(format!(
                    "scenes {} and {} paint {painted} pictures at once; {MAX_TEXTURES} or fewer keeps phones smooth",
                    at + 1, at + 2
                ));
            }
        }
        if scene.layers.is_empty() && !spec.on_world(scene) {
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
        .chain(spec.sections.iter().flat_map(|section| &section.actions))
        .chain(spec.bar.iter().flat_map(|bar| &bar.action));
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
    let ends_with_facts = spec
        .scenes
        .last()
        .is_some_and(|scene| !scene.facts.is_empty() && !scene.actions.is_empty());
    if spec.sections.is_empty() && !ends_with_facts {
        warnings.push(
            "the last scene has no `facts` with `actions` and there are no `sections`: people who came to look something up find nothing"
                .into(),
        );
    }
    Ok(Colors {
        ground,
        ink,
        accent,
        on_accent,
    })
}

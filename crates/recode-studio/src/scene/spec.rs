//! The description a scroll story is made from.

use serde::{Deserialize, Serialize};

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
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// How a scene takes over from the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Enter {
    /// Fades in over it: for the same place in another light.
    Fade,
    /// Rises over it with a clean edge: for another place.
    Wipe,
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

impl Pose {
    pub(super) fn towards(self, to: Self, by: f64) -> Self {
        let mix = |a: f64, b: f64| a + (b - a) * by;
        Self {
            x: mix(self.x, to.x),
            y: mix(self.y, to.y),
            scale: mix(self.scale, to.scale),
            rotate: mix(self.rotate, to.rotate),
            opacity: mix(self.opacity, to.opacity),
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

/// A picture that stays behind the scenes through the whole story, so that they share one place
/// and one camera.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorldLayer {
    pub src: String,
    #[serde(default)]
    pub alt: String,
    #[serde(default)]
    pub depth: Depth,
    #[serde(default)]
    pub fit: Fit,
    #[serde(default)]
    pub focus: Option<(f64, f64)>,
    #[serde(default)]
    pub focus_narrow: Option<(f64, f64)>,
    /// Where it is in each scene, in order. One pose: it stays. Two: it travels from the first
    /// to the second over the whole story.
    #[serde(default)]
    pub poses: Vec<Pose>,
}

/// The line at the top of the story: a name and the one thing to do.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bar {
    pub name: String,
    #[serde(default)]
    pub action: Option<Action>,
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
    /// Left out: a fade between two scenes that both show the world, a wipe otherwise.
    #[serde(default)]
    pub enter: Option<Enter>,
    /// Whether the world shows behind this scene. `true` when the story has one; `false` for a
    /// scene in another place.
    #[serde(default)]
    pub world: Option<bool>,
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
    /// Up to four short figures shown under the text; up to six in the last scene.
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
    /// CSS font lists. A name is a font the reader has or one of `fonts`; nothing is downloaded.
    pub display_font: String,
    pub body_font: String,
    /// 100 to 900.
    pub display_weight: Option<u32>,
    /// Font files that go with the page.
    pub fonts: Vec<Font>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Font {
    /// The name to use in `display_font` or `body_font`.
    pub name: String,
    /// A `.woff2`, `.woff`, `.ttf` or `.otf` file, relative to the page.
    pub src: String,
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
    #[serde(default)]
    pub bar: Option<Bar>,
    /// Pictures that stay behind all scenes.
    #[serde(default)]
    pub world: Vec<WorldLayer>,
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub sections: Vec<Section>,
    #[serde(default)]
    pub footer: String,
    /// Layers follow the pointer a little. Off on touch screens and with reduced motion.
    #[serde(default)]
    pub pointer: bool,
}

impl SceneSpec {
    /// Whether the world shows behind a scene.
    pub(super) fn on_world(&self, scene: &Scene) -> bool {
        !self.world.is_empty() && scene.world.unwrap_or(true)
    }

    pub(super) fn enter(&self, at: usize) -> Enter {
        let on_world = |at: usize| {
            self.scenes
                .get(at)
                .is_some_and(|scene| self.on_world(scene))
        };
        let own = self.scenes.get(at).and_then(|scene| scene.enter);
        own.unwrap_or(if at > 0 && on_world(at) && on_world(at - 1) {
            Enter::Fade
        } else {
            Enter::Wipe
        })
    }

    /// Where a world layer is in the scene at `at`.
    pub(super) fn pose_in(&self, layer: &WorldLayer, at: usize) -> Pose {
        match layer.poses.as_slice() {
            [] => Pose::default(),
            [only] => *only,
            [from, to] if self.scenes.len() != 2 => {
                from.towards(*to, at as f64 / (self.scenes.len().max(2) - 1) as f64)
            }
            all => all.get(at).copied().unwrap_or_default(),
        }
    }
}

fn english() -> String {
    "en".into()
}

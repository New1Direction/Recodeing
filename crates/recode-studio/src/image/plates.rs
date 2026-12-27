//! Abstract backgrounds drawn from numbers: the same request gives the same bytes.

use super::{Background, ImageError, ImageKind, ImageProvider, ImageRequest, MadeImage};
use crate::color::Rgba;
use crate::svg::{escape, num};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::f64::consts::TAU;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlateKind {
    /// Soft fields of colour.
    #[default]
    Bloom,
    /// Layered hills, far ones paler. With a transparent background each file is one plane.
    Ridges,
    /// Height lines, as on a map.
    Contours,
    /// Flat triangles.
    Facets,
    /// Rings around a shaded body.
    Orbit,
}

/// How to draw a background when no image model is set up.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Plate {
    pub kind: PlateKind,
    /// Two to five colours, from the ground up. Made from the prompt when empty.
    pub palette: Vec<String>,
    pub seed: u64,
}

impl Plate {
    pub(super) fn check(&self) -> Result<(), String> {
        if self.palette.len() == 1 || self.palette.len() > 5 {
            return Err("a plate has two to five colours".into());
        }
        match self
            .palette
            .iter()
            .find(|color| Rgba::parse(color).is_none())
        {
            Some(color) => Err(format!("`{color}` is not a colour")),
            None => Ok(()),
        }
    }
}

/// The drawing provider. It has no settings and needs no network.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plates;

/// SplitMix64: small, well mixed and the same on every machine.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.next()
    }
}

fn mix(a: Rgba, b: Rgba, share: f64) -> Rgba {
    let blend = |a: u8, b: u8| {
        (f64::from(a) + (f64::from(b) - f64::from(a)) * share.clamp(0.0, 1.0)).round() as u8
    };
    Rgba::solid(blend(a.r, b.r), blend(a.g, b.g), blend(a.b, b.b))
}

/// The colour a share of the way along the palette.
fn along(palette: &[Rgba], share: f64) -> Rgba {
    let place = share.clamp(0.0, 1.0) * (palette.len() - 1) as f64;
    let low = (place as usize).min(palette.len().saturating_sub(2));
    mix(
        palette[low],
        palette[(low + 1).min(palette.len() - 1)],
        place - low as f64,
    )
}

fn hue(degrees: f64, saturation: f64, lightness: f64) -> Rgba {
    let spread = saturation * lightness.min(1.0 - lightness);
    let part = |n: f64| {
        let k = (n + degrees / 30.0) % 12.0;
        let value = lightness - spread * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (value * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Rgba::solid(part(0.0), part(8.0), part(4.0))
}

pub(super) fn draw(request: &ImageRequest) -> String {
    let plate = &request.plate;
    let mut hash = Sha256::new();
    hash.update(request.prompt.as_bytes());
    hash.update(format!(
        "|{:?}|{}|{}",
        plate.kind, plate.seed, request.ratio
    ));
    let digest = hash.finalize();
    let mut dice = Dice(
        digest
            .iter()
            .take(8)
            .fold(0, |all, byte| (all << 8) | u64::from(*byte)),
    );
    let palette: Vec<Rgba> = if plate.palette.is_empty() {
        let base = dice.between(0.0, 360.0);
        let lean = dice.between(18.0, 60.0);
        vec![
            hue(base, 0.28, 0.93),
            hue(base + lean, 0.38, 0.68),
            hue(base + lean * 1.6, 0.46, 0.34),
        ]
    } else {
        plate
            .palette
            .iter()
            .filter_map(|color| Rgba::parse(color))
            .collect()
    };
    let (w, h) = request.parts();
    let long = 1600.0;
    let (width, height) = if w >= h {
        (long, (long * h / w).round())
    } else {
        ((long * w / h).round(), long)
    };
    let clear = request.background == Background::Transparent;
    let mut out = format!(
        concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\">\n",
            "<desc>Drawn by Recodeing without an image model, as a stand-in for: {}</desc>\n"
        ),
        num(width),
        num(height),
        num(width),
        num(height),
        escape(&request.prompt.chars().take(300).collect::<String>())
    );
    if !clear {
        let _ = writeln!(
            out,
            "<rect width=\"100%\" height=\"100%\" fill=\"{}\"/>",
            palette[0].hex()
        );
    }
    match plate.kind {
        PlateKind::Bloom => bloom(&mut out, &mut dice, &palette, (width, height)),
        PlateKind::Ridges => ridges(&mut out, &mut dice, &palette, (width, height), clear),
        PlateKind::Contours => contours(&mut out, &mut dice, &palette, (width, height)),
        PlateKind::Facets => facets(&mut out, &mut dice, &palette, (width, height)),
        PlateKind::Orbit => orbit(&mut out, &mut dice, &palette, (width, height)),
    }
    out.push_str("</svg>\n");
    out
}

fn bloom(out: &mut String, dice: &mut Dice, palette: &[Rgba], (w, h): (f64, f64)) {
    out.push_str("<defs>");
    let spots: Vec<(f64, f64, f64)> = (0..6)
        .map(|_| {
            (
                dice.between(0.0, w),
                dice.between(0.0, h),
                dice.between(0.35, 0.75) * w.max(h),
            )
        })
        .collect();
    for at in 0..spots.len() {
        let color = along(palette, 0.25 + 0.75 * at as f64 / 5.0).hex();
        let _ = write!(
            out,
            "<radialGradient id=\"b{at}\"><stop offset=\"0\" stop-color=\"{color}\" stop-opacity=\".8\"/><stop offset=\".55\" stop-color=\"{color}\" stop-opacity=\".28\"/><stop offset=\"1\" stop-color=\"{color}\" stop-opacity=\"0\"/></radialGradient>"
        );
    }
    out.push_str("</defs>\n");
    for (at, (x, y, r)) in spots.iter().enumerate() {
        let _ = writeln!(
            out,
            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"url(#b{at})\"/>",
            num(*x),
            num(*y),
            num(*r)
        );
    }
}

/// A sum of a few sines: smooth, endless and cheap.
struct Waves(Vec<(f64, f64, f64)>);

impl Waves {
    fn new(dice: &mut Dice, count: usize, longest: f64) -> Self {
        Self(
            (0..count)
                .map(|at| {
                    let size = 0.55f64.powi(at as i32);
                    (
                        size,
                        TAU / (longest * size * dice.between(0.8, 1.2)),
                        dice.between(0.0, TAU),
                    )
                })
                .collect(),
        )
    }

    /// About -1 to 1.
    fn at(&self, x: f64) -> f64 {
        let total: f64 = self.0.iter().map(|wave| wave.0).sum();
        self.0
            .iter()
            .map(|(size, rate, shift)| size * (x * rate + shift).sin())
            .sum::<f64>()
            / total
    }
}

fn ridges(out: &mut String, dice: &mut Dice, palette: &[Rgba], (w, h): (f64, f64), clear: bool) {
    let count = if clear { 1 } else { 5 };
    for at in 0..count {
        let share = if clear {
            1.0
        } else {
            (at + 1) as f64 / count as f64
        };
        let base = h * if clear { 0.68 } else { 0.38 + 0.5 * share };
        let longest = w * dice.between(0.45, 0.8);
        let waves = Waves::new(dice, 6, longest);
        let tall = h * (0.16 - 0.06 * share);
        let mut path = format!("M0 {}", num(h));
        for step in 0..=80 {
            let x = w * f64::from(step) / 80.0;
            let _ = write!(path, "L{} {}", num(x), num(base - tall * waves.at(x)));
        }
        let _ = writeln!(
            out,
            "<path d=\"{path}L{} {}Z\" fill=\"{}\"/>",
            num(w),
            num(h),
            along(palette, share).hex()
        );
    }
}

fn contours(out: &mut String, dice: &mut Dice, palette: &[Rgba], (w, h): (f64, f64)) {
    let hills: Vec<(f64, f64, f64, f64)> = (0..7)
        .map(|_| {
            (
                dice.between(0.0, w),
                dice.between(0.0, h),
                dice.between(0.12, 0.34) * w.max(h),
                dice.between(-0.7, 1.0),
            )
        })
        .collect();
    let height = |x: f64, y: f64| -> f64 {
        hills
            .iter()
            .map(|(cx, cy, r, tall)| {
                tall * (-((x - cx).powi(2) + (y - cy).powi(2)) / (r * r)).exp()
            })
            .sum()
    };
    let cell = w.max(h) / 100.0;
    let (columns, rows) = ((w / cell).ceil() as usize, (h / cell).ceil() as usize);
    for level in 0..12 {
        let cut = -0.45 + f64::from(level) * 0.12;
        let mut path = String::new();
        for row in 0..rows {
            for column in 0..columns {
                let (x, y) = (column as f64 * cell, row as f64 * cell);
                let corners = [(x, y), (x + cell, y), (x + cell, y + cell), (x, y + cell)];
                let tall = corners.map(|(x, y)| height(x, y) - cut);
                let mut ends = Vec::new();
                for side in 0..4 {
                    let (a, b) = (tall[side], tall[(side + 1) % 4]);
                    if (a > 0.0) != (b > 0.0) {
                        let share = a / (a - b);
                        let ((ax, ay), (bx, by)) = (corners[side], corners[(side + 1) % 4]);
                        ends.push((ax + (bx - ax) * share, ay + (by - ay) * share));
                    }
                }
                for pair in ends.as_chunks::<2>().0 {
                    let _ = write!(
                        path,
                        "M{} {}L{} {}",
                        num(pair[0].0),
                        num(pair[0].1),
                        num(pair[1].0),
                        num(pair[1].1)
                    );
                }
            }
        }
        if !path.is_empty() {
            let bold = if level % 4 == 0 { 2.6 } else { 1.2 };
            let color = along(palette, 0.45 + 0.55 * f64::from(level) / 11.0).hex();
            let _ = writeln!(
                out,
                "<path d=\"{path}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{bold}\" stroke-linecap=\"round\"/>"
            );
        }
    }
}

fn facets(out: &mut String, dice: &mut Dice, palette: &[Rgba], (w, h): (f64, f64)) {
    let cell = w.max(h) / 11.0;
    let (columns, rows) = (
        (w / cell).ceil() as usize + 1,
        (h / cell).ceil() as usize + 1,
    );
    let points: Vec<(f64, f64)> = (0..=rows)
        .flat_map(|row| (0..=columns).map(move |column| (row, column)))
        .map(|(row, column)| {
            (
                (column as f64 - 0.5) * cell + dice.between(-0.32, 0.32) * cell,
                (row as f64 - 0.5) * cell + dice.between(-0.32, 0.32) * cell,
            )
        })
        .collect();
    let light = dice.between(0.0, TAU);
    for row in 0..rows {
        for column in 0..columns {
            let at = |r: usize, c: usize| points[r * (columns + 1) + c];
            let (a, b, c, d) = (
                at(row, column),
                at(row, column + 1),
                at(row + 1, column + 1),
                at(row + 1, column),
            );
            let halves = if (row + column) % 2 == 0 {
                [[a, b, c], [a, c, d]]
            } else {
                [[a, b, d], [b, c, d]]
            };
            for tri in halves {
                let (x, y) = (
                    (tri[0].0 + tri[1].0 + tri[2].0) / 3.0,
                    (tri[0].1 + tri[1].1 + tri[2].1) / 3.0,
                );
                let slope = (x / w - 0.5) * light.cos() + (y / h - 0.5) * light.sin();
                let color = along(palette, 0.5 + slope * 0.8 + dice.between(-0.12, 0.12)).hex();
                let _ = writeln!(
                    out,
                    "<path d=\"M{} {}L{} {}L{} {}Z\" fill=\"{color}\" stroke=\"{color}\"/>",
                    num(tri[0].0),
                    num(tri[0].1),
                    num(tri[1].0),
                    num(tri[1].1),
                    num(tri[2].0),
                    num(tri[2].1)
                );
            }
        }
    }
}

fn orbit(out: &mut String, dice: &mut Dice, palette: &[Rgba], (w, h): (f64, f64)) {
    let r = w.min(h) * 0.24;
    let (cx, cy) = (w * dice.between(0.44, 0.56), h * dice.between(0.46, 0.54));
    let tilt = dice.between(-24.0, 24.0);
    let (light, body, dark) = (
        along(palette, 0.35),
        along(palette, 0.7),
        along(palette, 1.0),
    );
    let _ = writeln!(
        out,
        "<defs><radialGradient id=\"o\" cx=\".34\" cy=\".3\" r=\".8\"><stop offset=\"0\" stop-color=\"{}\"/><stop offset=\".5\" stop-color=\"{}\"/><stop offset=\"1\" stop-color=\"{}\"/></radialGradient></defs>",
        light.hex(),
        body.hex(),
        dark.hex()
    );
    let rings: Vec<(f64, f64)> = (0..5)
        .map(|at| (1.45 + f64::from(at) * 0.38, dice.between(1.0, 3.2)))
        .collect();
    let ring = |out: &mut String, half: f64, (size, thick): (f64, f64)| {
        let (rx, ry) = (r * size, r * size * 0.32);
        let _ = writeln!(
            out,
            "<path d=\"M{} {cy}A{} {} 0 0 {half} {} {cy}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" transform=\"rotate({} {} {cy})\"/>",
            num(cx - rx),
            num(rx),
            num(ry),
            num(cx + rx),
            body.hex(),
            num(thick),
            num(tilt),
            num(cx),
            cy = num(cy)
        );
    };
    for one in &rings {
        ring(out, 1.0, *one);
    }
    let _ = writeln!(
        out,
        "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"url(#o)\"/>",
        num(cx),
        num(cy),
        num(r)
    );
    for one in &rings {
        ring(out, 0.0, *one);
    }
}

#[async_trait]
impl ImageProvider for Plates {
    fn name(&self) -> &'static str {
        "svg"
    }

    fn address(&self) -> Option<&str> {
        None
    }

    async fn make(&self, request: &ImageRequest) -> Result<MadeImage, ImageError> {
        request.check()?;
        let mut warnings = Vec::new();
        if !request.references.is_empty() {
            warnings
                .push("reference images are not used when drawing without an image model".into());
        }
        Ok(MadeImage {
            provider: "svg",
            model: None,
            bytes: draw(request).into_bytes(),
            kind: ImageKind::Svg,
            tokens: None,
            warnings,
        })
    }
}

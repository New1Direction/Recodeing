//! Turns canvas marks into a PNG, so an agent can look at the canvas and a person can save it.
//!
//! The page draws the same marks as SVG. This draws them in plain Rust because the server has no
//! browser: fills by the nonzero rule, round joins and ends on strokes, and a Gaussian blur made
//! of three box blurs, which is what the SVG specification allows.
//!
//! Limits: edges are smoothed with four rows and exact widths per pixel, so a picture can differ
//! from the browser's by a shade along an edge. There is no text, no gradient and no clipping.

use super::path::{Outline, Point, Segment, flatten};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::{self, Write};

/// Sub-rows per pixel row.
const ROWS: usize = 4;

pub(super) type Rgb = [u8; 3];

/// One mark, ready to draw.
pub(super) struct Shape<'a> {
    pub(super) segments: &'a [Segment],
    pub(super) fill: Option<Rgb>,
    pub(super) stroke: Option<Rgb>,
    pub(super) width: f64,
    pub(super) opacity: f64,
    pub(super) blur: f64,
}

/// What part of the canvas to draw, and how large.
#[derive(Clone, Copy, Debug)]
pub(super) struct View {
    pub(super) origin: Point,
    pub(super) scale: f64,
    pub(super) width: usize,
    pub(super) height: usize,
}

impl View {
    /// The view of `[x, y, w, h]` whose longer side is `side` pixels.
    pub(super) fn of(region: [f64; 4], side: usize) -> Self {
        let [x, y, w, h] = region;
        let scale = side as f64 / w.max(h).max(1.0);
        Self {
            origin: (x, y),
            scale,
            width: ((w * scale).round() as usize).clamp(1, side),
            height: ((h * scale).round() as usize).clamp(1, side),
        }
    }
}

/// A pixel box: `x0..x1` by `y0..y1`.
#[derive(Clone, Copy)]
struct Area {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Area {
    fn width(self) -> usize {
        usize::try_from(self.x1 - self.x0).unwrap_or(0)
    }
    fn height(self) -> usize {
        usize::try_from(self.y1 - self.y0).unwrap_or(0)
    }
    fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
}

/// How much of each pixel in `area` the outlines cover, 0 to 1, by the nonzero rule.
fn coverage(outlines: &[Outline], area: Area) -> Vec<f32> {
    let (width, height) = (area.width(), area.height());
    let mut out = vec![0.0_f32; width * height];
    // Each sub-row's crossings: where an edge passes it, and whether it goes down or up.
    let mut crossings: Vec<Vec<(f32, i32)>> = vec![Vec::new(); height * ROWS];
    let top = area.y0 as f32;
    for run in outlines {
        let count = run.points.len();
        for index in 0..count {
            let a = run.points[index];
            // A fill always joins the end to the start, closed or not.
            let b = run.points[(index + 1) % count];
            let (low, high, winding) = if a.1 < b.1 { (a, b, 1) } else { (b, a, -1) };
            if high.1 - low.1 < 1e-6 {
                continue;
            }
            let rows = ROWS as f32;
            // Sub-row `n` samples at its middle, `(n + 0.5) / ROWS` below the top.
            let first = ((low.1 - top) * rows - 0.5).ceil().max(0.0) as usize;
            let end = ((high.1 - top) * rows - 0.5)
                .ceil()
                .clamp(0.0, (height * ROWS) as f32);
            let slope = (high.0 - low.0) / (high.1 - low.1);
            for (row, list) in crossings
                .iter_mut()
                .enumerate()
                .take(end as usize)
                .skip(first)
            {
                let y = top + (row as f32 + 0.5) / rows;
                list.push((low.0 + slope * (y - low.1), winding));
            }
        }
    }
    let share = 1.0 / ROWS as f32;
    for (row, list) in crossings.iter_mut().enumerate() {
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        let line = &mut out[(row / ROWS) * width..(row / ROWS + 1) * width];
        let mut winding = 0;
        for index in 0..list.len().saturating_sub(1) {
            winding += list[index].1;
            if winding != 0 {
                add_span(
                    line,
                    list[index].0 - area.x0 as f32,
                    list[index + 1].0 - area.x0 as f32,
                    share,
                );
            }
        }
    }
    out
}

/// Adds `share` to the pixels from `from` to `to`, less at the ends they only partly cover.
fn add_span(line: &mut [f32], from: f32, to: f32, share: f32) {
    let from = from.max(0.0);
    let to = to.min(line.len() as f32);
    if to <= from {
        return;
    }
    let (first, last) = (from as usize, (to.ceil() as usize).min(line.len()) - 1);
    if first == last {
        line[first] += (to - from) * share;
        return;
    }
    line[first] += (first as f32 + 1.0 - from) * share;
    for pixel in &mut line[first + 1..last] {
        *pixel += share;
    }
    line[last] += (to - last as f32) * share;
}

/// The outline of a stroke: a box along each piece and a disc at each point, all wound the same
/// way, so that by the nonzero rule their union is filled once.
fn stroke_outlines(outlines: &[Outline], width: f32) -> Vec<Outline> {
    let half = width / 2.0;
    let sides = (half.sqrt() * 6.0).ceil().clamp(6.0, 40.0) as u32;
    let mut out = Vec::new();
    for run in outlines {
        let count = run.points.len();
        let pieces = if run.closed { count } else { count - 1 };
        for index in 0..pieces {
            let (a, b) = (run.points[index], run.points[(index + 1) % count]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = dx.hypot(dy);
            if length < 1e-4 {
                continue;
            }
            let (nx, ny) = (-dy / length * half, dx / length * half);
            out.push(Outline {
                points: vec![
                    (a.0 - nx, a.1 - ny),
                    (b.0 - nx, b.1 - ny),
                    (b.0 + nx, b.1 + ny),
                    (a.0 + nx, a.1 + ny),
                ],
                closed: true,
            });
        }
        for point in &run.points {
            out.push(Outline {
                points: (0..sides)
                    .map(|side| {
                        let angle = std::f32::consts::TAU * side as f32 / sides as f32;
                        (point.0 + half * angle.cos(), point.1 + half * angle.sin())
                    })
                    .collect(),
                closed: true,
            });
        }
    }
    out
}

/// The pixels a set of outlines can touch, grown by `margin` and cut to the view.
fn area_of(outlines: &[Outline], margin: f32, view: &View) -> Area {
    let mut area = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for (x, y) in outlines.iter().flat_map(|run| run.points.iter().copied()) {
        area = [
            area[0].min(x),
            area[1].min(y),
            area[2].max(x),
            area[3].max(y),
        ];
    }
    // Beyond the view, keep only what a blur can carry back in.
    let (right, bottom) = (view.width as f32 + margin, view.height as f32 + margin);
    Area {
        x0: (area[0] - margin).floor().clamp(-margin.ceil(), right) as i32,
        y0: (area[1] - margin).floor().clamp(-margin.ceil(), bottom) as i32,
        x1: (area[2] + margin).ceil().clamp(-margin.ceil(), right) as i32,
        y1: (area[3] + margin).ceil().clamp(-margin.ceil(), bottom) as i32,
    }
}

/// One pass of a box blur along `line`, `radius` pixels each way.
fn box_blur(line: &mut [f32], scratch: &mut Vec<f32>, radius: usize) {
    scratch.clear();
    scratch.extend_from_slice(line);
    let share = 1.0 / (2 * radius + 1) as f32;
    let mut sum: f32 = scratch.iter().take(radius + 1).sum();
    for index in 0..line.len() {
        line[index] = sum * share;
        sum += scratch.get(index + radius + 1).copied().unwrap_or(0.0);
        if index >= radius {
            sum -= scratch[index - radius];
        }
    }
}

/// The radii of three box blurs that together come close to a Gaussian of `sigma`.
fn box_radii(sigma: f32) -> [usize; 3] {
    let ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let mut low = ideal.floor() as i32;
    if low % 2 == 0 {
        low -= 1;
    }
    let low_f = low as f32;
    let smaller = ((12.0 * sigma * sigma - 3.0 * low_f * low_f - 12.0 * low_f - 9.0)
        / (-4.0 * low_f - 4.0))
        .round() as i32;
    [0, 1, 2].map(|pass| {
        let size = if pass < smaller { low } else { low + 2 };
        usize::try_from((size - 1) / 2).unwrap_or(0)
    })
}

/// Blurs one channel of a `width` by `height` picture in place.
fn blur_channel(channel: &mut [f32], width: usize, height: usize, sigma: f32) {
    let mut scratch = Vec::with_capacity(width.max(height));
    let mut column = vec![0.0_f32; height];
    for radius in box_radii(sigma) {
        if radius == 0 {
            continue;
        }
        for row in channel.chunks_exact_mut(width) {
            box_blur(row, &mut scratch, radius);
        }
        for x in 0..width {
            for (y, value) in column.iter_mut().enumerate() {
                *value = channel[y * width + x];
            }
            box_blur(&mut column, &mut scratch, radius);
            for (y, value) in column.iter().enumerate() {
                channel[y * width + x] = *value;
            }
        }
    }
}

/// Draws `shapes` in order over `background`. Three bytes a pixel, rows from the top.
pub(super) fn draw(shapes: &[Shape<'_>], background: Rgb, view: &View) -> Vec<u8> {
    let mut canvas: Vec<f32> = (0..view.width * view.height)
        .flat_map(|_| background.map(f32::from))
        .collect();
    for shape in shapes {
        draw_one(&mut canvas, shape, view);
    }
    canvas
        .into_iter()
        .map(|value| (value + 0.5).clamp(0.0, 255.0) as u8)
        .collect()
}

fn draw_one(canvas: &mut [f32], shape: &Shape<'_>, view: &View) {
    let sigma = (shape.blur * view.scale) as f32;
    let blurred = sigma > 0.3;
    // A wide blur has no fine detail, so it is worked out on a smaller picture.
    let shrink = if blurred {
        (f64::from(sigma) / 3.0).floor().clamp(1.0, 16.0)
    } else {
        1.0
    };
    let small = View {
        origin: view.origin,
        scale: view.scale / shrink,
        width: (view.width as f64 / shrink).ceil() as usize,
        height: (view.height as f64 / shrink).ceil() as usize,
    };
    let sigma = sigma / shrink as f32;
    let outlines = flatten(shape.segments, small.origin, small.scale);
    let stroke_width = (shape.width * small.scale) as f32;
    let reach = if blurred {
        (3.0 * sigma).ceil() + 2.0
    } else {
        1.0
    };
    let margin = reach
        + if shape.stroke.is_some() {
            stroke_width / 2.0
        } else {
            0.0
        };
    let area = area_of(&outlines, margin, &small);
    if area.is_empty() {
        return;
    }
    // Red, green, blue and cover, each already multiplied by cover.
    let mut layer: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; area.width() * area.height()]);
    let mut paint = |cover: &[f32], colour: Rgb| {
        for (index, cover) in cover.iter().enumerate() {
            let cover = cover.min(1.0);
            if cover > 0.0 {
                for (channel, value) in layer.iter_mut().zip([
                    f32::from(colour[0]),
                    f32::from(colour[1]),
                    f32::from(colour[2]),
                    1.0,
                ]) {
                    channel[index] = channel[index] * (1.0 - cover) + value * cover;
                }
            }
        }
    };
    if let Some(colour) = shape.fill {
        paint(&coverage(&outlines, area), colour);
    }
    if let Some(colour) = shape.stroke
        && stroke_width > 0.0
    {
        // A stroke thinner than a pixel is drawn one pixel wide and fainter.
        let thin = stroke_width.min(1.0);
        let mut cover = coverage(&stroke_outlines(&outlines, stroke_width.max(1.0)), area);
        if thin < 1.0 {
            cover.iter_mut().for_each(|value| *value *= thin);
        }
        paint(&cover, colour);
    }
    if blurred {
        for channel in &mut layer {
            blur_channel(channel, area.width(), area.height(), sigma);
        }
    }
    compose(
        canvas,
        view,
        &layer,
        area,
        shrink as f32,
        shape.opacity as f32,
    );
}

/// Lays the finished mark over the canvas.
fn compose(
    canvas: &mut [f32],
    view: &View,
    layer: &[Vec<f32>; 4],
    area: Area,
    shrink: f32,
    opacity: f32,
) {
    let (width, height) = (area.width(), area.height());
    let first = |low: i32| (low as f32 * shrink).floor().max(0.0) as usize;
    let last =
        |high: i32, limit: usize| ((high as f32 * shrink).ceil().max(0.0) as usize).min(limit);
    for y in first(area.y0)..last(area.y1, view.height) {
        for x in first(area.x0)..last(area.x1, view.width) {
            let sample: [f32; 4] = if shrink > 1.0 {
                let across = (x as f32 + 0.5) / shrink - 0.5 - area.x0 as f32;
                let down = (y as f32 + 0.5) / shrink - 0.5 - area.y0 as f32;
                bilinear(layer, width, height, across, down)
            } else {
                let index = (y as i32 - area.y0) as usize * width + (x as i32 - area.x0) as usize;
                std::array::from_fn(|channel| layer[channel][index])
            };
            let cover = sample[3] * opacity;
            if cover <= 0.0 {
                continue;
            }
            let at = (y * view.width + x) * 3;
            for channel in 0..3 {
                canvas[at + channel] =
                    canvas[at + channel] * (1.0 - cover) + sample[channel] * opacity;
            }
        }
    }
}

fn bilinear(layer: &[Vec<f32>; 4], width: usize, height: usize, x: f32, y: f32) -> [f32; 4] {
    let (left, top) = (x.floor(), y.floor());
    let (right_share, low_share) = (x - left, y - top);
    let mut out = [0.0_f32; 4];
    for (dx, dy, share) in [
        (0.0, 0.0, (1.0 - right_share) * (1.0 - low_share)),
        (1.0, 0.0, right_share * (1.0 - low_share)),
        (0.0, 1.0, (1.0 - right_share) * low_share),
        (1.0, 1.0, right_share * low_share),
    ] {
        let (px, py) = (left + dx, top + dy);
        if px < 0.0 || py < 0.0 || px >= width as f32 || py >= height as f32 {
            continue;
        }
        let index = py as usize * width + px as usize;
        for channel in 0..4 {
            out[channel] += layer[channel][index] * share;
        }
    }
    out
}

/// A PNG of `width` by `height` RGB pixels.
pub(super) fn png(pixels: &[u8], width: usize, height: usize) -> io::Result<Vec<u8>> {
    let too_large = |_| io::Error::new(io::ErrorKind::InvalidInput, "the picture is too large");
    let mut out = Vec::from(*b"\x89PNG\r\n\x1a\n");
    let mut header = Vec::with_capacity(13);
    header.extend(u32::try_from(width).map_err(too_large)?.to_be_bytes());
    header.extend(u32::try_from(height).map_err(too_large)?.to_be_bytes());
    // Eight bits a channel, RGB, and the only compression, filter and row order there are.
    header.extend([8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header)?;
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::fast());
    let stride = width * 3;
    let mut above = vec![0_u8; stride];
    let mut line = vec![0_u8; stride + 1];
    for row in pixels.chunks_exact(stride) {
        // Filter 4 (Paeth) stores each byte as its distance from a guess, which suits soft paint.
        line[0] = 4;
        for index in 0..stride {
            let left = if index >= 3 { row[index - 3] } else { 0 };
            let corner = if index >= 3 { above[index - 3] } else { 0 };
            line[index + 1] = row[index].wrapping_sub(paeth(left, above[index], corner));
        }
        packed.write_all(&line)?;
        above.copy_from_slice(row);
    }
    chunk(&mut out, b"IDAT", &packed.finish()?)?;
    chunk(&mut out, b"IEND", &[])?;
    Ok(out)
}

fn paeth(left: u8, above: u8, corner: u8) -> u8 {
    let (a, b, c) = (i32::from(left), i32::from(above), i32::from(corner));
    let guess = a + b - c;
    let (da, db, dc) = ((guess - a).abs(), (guess - b).abs(), (guess - c).abs());
    if da <= db && da <= dc {
        left
    } else if db <= dc {
        above
    } else {
        corner
    }
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) -> io::Result<()> {
    let length = u32::try_from(data.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the picture is too large"))?;
    let mut sum = flate2::Crc::new();
    sum.update(name);
    sum.update(data);
    out.extend(length.to_be_bytes());
    out.extend(name);
    out.extend(data);
    out.extend(sum.sum().to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::path::{ellipse, parse, rectangle};
    use super::*;

    const WHITE: Rgb = [255; 3];
    const BLACK: Rgb = [0; 3];

    fn filled(segments: &[Segment]) -> Shape<'_> {
        Shape {
            segments,
            fill: Some(BLACK),
            stroke: None,
            width: 0.0,
            opacity: 1.0,
            blur: 0.0,
        }
    }

    fn view(side: usize) -> View {
        View::of([0.0, 0.0, side as f64, side as f64], side)
    }

    /// How much black there is, in pixels.
    fn ink(pixels: &[u8]) -> f64 {
        pixels
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| 1.0 - f64::from(p[0]) / 255.0)
            .sum()
    }

    #[test]
    fn a_rectangle_covers_exactly_its_pixels() {
        let square = rectangle((2.0, 3.0), (4.0, 5.0)).unwrap();
        let pixels = draw(&[filled(&square)], WHITE, &view(10));
        for y in 0..10 {
            for x in 0..10 {
                let inside = (2..6).contains(&x) && (3..8).contains(&y);
                assert_eq!(
                    pixels[(y * 10 + x) * 3],
                    if inside { 0 } else { 255 },
                    "{x},{y}"
                );
            }
        }
    }

    #[test]
    fn areas_come_out_right_for_a_half_pixel_a_disc_and_a_stroke() {
        let half = rectangle((1.5, 1.0), (2.0, 1.0)).unwrap();
        let pixels = draw(&[filled(&half)], WHITE, &view(6));
        assert!((ink(&pixels) - 2.0).abs() < 0.02, "{}", ink(&pixels));

        let disc = ellipse((50.0, 50.0), (30.0, 30.0), 0.0).unwrap();
        let expected = std::f64::consts::PI * 900.0;
        let pixels = draw(&[filled(&disc)], WHITE, &view(100));
        assert!(
            (ink(&pixels) - expected).abs() < expected * 0.005,
            "{}",
            ink(&pixels)
        );

        // A stroke that crosses itself is inked once where it crosses.
        let line = parse("M20 50L80 50").unwrap();
        let mut stroke = filled(&line);
        (stroke.fill, stroke.stroke, stroke.width) = (None, Some(BLACK), 10.0);
        let pixels = draw(&[stroke], WHITE, &view(100));
        let expected = 600.0 + std::f64::consts::PI * 25.0;
        assert!((ink(&pixels) - expected).abs() < 6.0, "{}", ink(&pixels));
    }

    #[test]
    fn opposite_directions_make_a_hole_and_the_same_direction_does_not() {
        let hole = parse("M0 0H20V20H0ZM5 5V15H15V5Z").unwrap();
        assert!((ink(&draw(&[filled(&hole)], WHITE, &view(20))) - 300.0).abs() < 0.1);
        let solid = parse("M0 0H20V20H0ZM5 5H15V15H5Z").unwrap();
        assert!((ink(&draw(&[filled(&solid)], WHITE, &view(20))) - 400.0).abs() < 0.1);
    }

    #[test]
    fn a_blur_spreads_the_ink_and_keeps_the_amount() {
        let disc = ellipse((100.0, 100.0), (30.0, 30.0), 0.0).unwrap();
        let sharp = ink(&draw(&[filled(&disc)], WHITE, &view(200)));
        // One below and one above the size at which a blur is worked out on a smaller picture.
        for blur in [2.0, 14.0] {
            let mut soft = filled(&disc);
            soft.blur = blur;
            let pixels = draw(&[soft], WHITE, &view(200));
            assert!(
                (ink(&pixels) - sharp).abs() < sharp * 0.01,
                "blur {blur}: {}",
                ink(&pixels)
            );
            let edge = pixels[(100 * 200 + 130) * 3];
            assert!(
                (96..=176).contains(&edge),
                "blur {blur}: the edge is {edge}"
            );
        }
    }

    #[test]
    fn a_region_is_the_same_picture_closer_up() {
        let disc = ellipse((75.0, 25.0), (20.0, 20.0), 0.0).unwrap();
        let near = View::of([50.0, 0.0, 50.0, 50.0], 100);
        let pixels = draw(&[filled(&disc)], WHITE, &near);
        assert_eq!(pixels[(50 * 100 + 50) * 3], 0);
        let expected = std::f64::consts::PI * 1600.0;
        assert!((ink(&pixels) - expected).abs() < expected * 0.01);
    }

    #[test]
    fn a_mark_off_the_canvas_draws_nothing() {
        let away = rectangle((500.0, 500.0), (40.0, 40.0)).unwrap();
        assert_eq!(ink(&draw(&[filled(&away)], WHITE, &view(50))), 0.0);
    }

    #[test]
    fn the_png_unpacks_to_the_pixels_that_went_in() {
        use std::io::Read;
        let (width, height) = (7, 5);
        let pixels: Vec<u8> = (0..width * height * 3)
            .map(|n| (n * 37 % 251) as u8)
            .collect();
        let file = png(&pixels, width, height).unwrap();
        assert_eq!(&file[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&file[16..24], &[0, 0, 0, 7, 0, 0, 0, 5]);
        let start = file.windows(4).position(|w| w == b"IDAT").unwrap();
        let length = u32::from_be_bytes(file[start - 4..start].try_into().unwrap()) as usize;
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&file[start + 4..start + 4 + length])
            .read_to_end(&mut raw)
            .unwrap();
        let stride = width * 3;
        let mut back: Vec<u8> = Vec::new();
        for (row, line) in raw.chunks_exact(stride + 1).enumerate() {
            assert_eq!(line[0], 4);
            for index in 0..stride {
                let at = row * stride + index;
                let left = if index >= 3 { back[at - 3] } else { 0 };
                let above = if row > 0 { back[at - stride] } else { 0 };
                let corner = if index >= 3 && row > 0 {
                    back[at - stride - 3]
                } else {
                    0
                };
                back.push(line[index + 1].wrapping_add(paeth(left, above, corner)));
            }
        }
        assert_eq!(back, pixels);
    }
}

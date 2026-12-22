//! SVG path data for canvas marks: read once, checked, and written back out in one plain form.
//!
//! Every shape a mark can have (path, ellipse, rectangle) becomes a list of moves, lines and cubic
//! curves with absolute coordinates. The text a model or a guest sent is never stored or sent on;
//! what is stored is [`to_data`]'s output, built from the numbers that were read.
//!
//! Limits: at most [`MAX_SEGMENTS`] segments a path, and coordinates are kept to one decimal.

/// The most segments one path may have.
pub(super) const MAX_SEGMENTS: usize = 600;
/// The longest path text that is read.
pub(super) const MAX_DATA_BYTES: usize = 12 * 1024;
/// A coordinate further out than this is refused.
const MAX_COORDINATE: f64 = 8192.0;
/// How far a cubic may be from the circle it stands for: the usual constant for a quarter turn.
const QUARTER_TURN: f64 = 0.552_284_749_831;

pub(super) type Point = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Segment {
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    Close,
}

/// Reads numbers and command letters out of path text.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip_separators(&mut self) {
        while let Some(byte) = self.bytes.get(self.at)
            && (byte.is_ascii_whitespace() || *byte == b',')
        {
            self.at += 1;
        }
    }

    fn command(&mut self) -> Option<u8> {
        self.skip_separators();
        let byte = *self.bytes.get(self.at)?;
        byte.is_ascii_alphabetic().then(|| {
            self.at += 1;
            byte
        })
    }

    fn at_number(&mut self) -> bool {
        self.skip_separators();
        self.bytes
            .get(self.at)
            .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.'))
    }

    fn number(&mut self) -> Result<f64, String> {
        self.skip_separators();
        let start = self.at;
        if matches!(self.bytes.get(self.at), Some(b'-' | b'+')) {
            self.at += 1;
        }
        let mut seen_dot = false;
        while let Some(byte) = self.bytes.get(self.at) {
            match byte {
                b'0'..=b'9' => self.at += 1,
                b'.' if !seen_dot => {
                    seen_dot = true;
                    self.at += 1;
                }
                b'e' | b'E' => {
                    self.at += 1;
                    if matches!(self.bytes.get(self.at), Some(b'-' | b'+')) {
                        self.at += 1;
                    }
                    seen_dot = true;
                }
                _ => break,
            }
        }
        std::str::from_utf8(&self.bytes[start..self.at])
            .ok()
            .and_then(|text| text.parse::<f64>().ok())
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("path `d` has no number at byte {start}"))
    }

    /// An arc flag is one digit and may touch the number after it.
    fn flag(&mut self) -> Result<bool, String> {
        self.skip_separators();
        let flag = match self.bytes.get(self.at) {
            Some(b'0') => false,
            Some(b'1') => true,
            _ => return Err(format!("path `d` has no arc flag at byte {}", self.at)),
        };
        self.at += 1;
        Ok(flag)
    }

    fn point(&mut self, origin: Point) -> Result<Point, String> {
        let x = self.number()?;
        let y = self.number()?;
        Ok((origin.0 + x, origin.1 + y))
    }
}

fn checked(point: Point) -> Result<Point, String> {
    if point.0.abs() > MAX_COORDINATE || point.1.abs() > MAX_COORDINATE {
        return Err(format!("a coordinate is further out than {MAX_COORDINATE}"));
    }
    Ok(point)
}

/// Reads SVG path data (`M L H V C S Q T A Z`, absolute and relative).
pub(super) fn parse(data: &str) -> Result<Vec<Segment>, String> {
    if data.len() > MAX_DATA_BYTES {
        return Err(format!("path `d` is over {MAX_DATA_BYTES} bytes"));
    }
    let mut reader = Reader {
        bytes: data.as_bytes(),
        at: 0,
    };
    let mut out: Vec<Segment> = Vec::new();
    let mut here: Point = (0.0, 0.0);
    let mut start: Point = here;
    // The control point the next smooth curve mirrors, with the kind of curve it came from.
    let mut mirror: Option<(u8, Point)> = None;
    while let Some(letter) = reader.command() {
        let relative = letter.is_ascii_lowercase();
        let mut kind = letter.to_ascii_uppercase();
        if out.is_empty() && kind != b'M' {
            return Err("path `d` must start with M".to_string());
        }
        loop {
            let origin = if relative { here } else { (0.0, 0.0) };
            let mut next_mirror = None;
            match kind {
                b'M' => {
                    here = reader.point(origin)?;
                    start = here;
                    out.push(Segment::Move(checked(here)?));
                    // Pairs after the first are lines.
                    kind = b'L';
                    mirror = None;
                    if !reader.at_number() {
                        break;
                    }
                    continue;
                }
                b'L' => {
                    here = reader.point(origin)?;
                    out.push(Segment::Line(checked(here)?));
                }
                b'H' => {
                    here.0 = origin.0 + reader.number()?;
                    out.push(Segment::Line(checked(here)?));
                }
                b'V' => {
                    here.1 = origin.1 + reader.number()?;
                    out.push(Segment::Line(checked(here)?));
                }
                b'C' | b'S' => {
                    let first = match (kind, mirror) {
                        (b'C', _) => reader.point(origin)?,
                        (_, Some((b'C', control))) => {
                            (2.0 * here.0 - control.0, 2.0 * here.1 - control.1)
                        }
                        _ => here,
                    };
                    let second = reader.point(origin)?;
                    let end = reader.point(origin)?;
                    out.push(Segment::Cubic(
                        checked(first)?,
                        checked(second)?,
                        checked(end)?,
                    ));
                    here = end;
                    next_mirror = Some((b'C', second));
                }
                b'Q' | b'T' => {
                    let control = match (kind, mirror) {
                        (b'Q', _) => reader.point(origin)?,
                        (_, Some((b'Q', control))) => {
                            (2.0 * here.0 - control.0, 2.0 * here.1 - control.1)
                        }
                        _ => here,
                    };
                    let end = reader.point(origin)?;
                    let toward = |from: Point| {
                        (
                            from.0 + (control.0 - from.0) * 2.0 / 3.0,
                            from.1 + (control.1 - from.1) * 2.0 / 3.0,
                        )
                    };
                    out.push(Segment::Cubic(
                        checked(toward(here))?,
                        checked(toward(end))?,
                        checked(end)?,
                    ));
                    here = end;
                    next_mirror = Some((b'Q', control));
                }
                b'A' => {
                    let radii = (reader.number()?, reader.number()?);
                    let turn = reader.number()?;
                    let large = reader.flag()?;
                    let sweep = reader.flag()?;
                    let end = checked(reader.point(origin)?)?;
                    arc(&mut out, here, radii, turn, large, sweep, end)?;
                    here = end;
                }
                b'Z' => {
                    out.push(Segment::Close);
                    here = start;
                    mirror = None;
                    break;
                }
                _ => {
                    return Err(format!(
                        "path `d` has an unknown command `{}`",
                        char::from(letter)
                    ));
                }
            }
            mirror = next_mirror;
            if out.len() > MAX_SEGMENTS {
                return Err(format!("path `d` has more than {MAX_SEGMENTS} segments"));
            }
            if !reader.at_number() {
                break;
            }
        }
    }
    reader.skip_separators();
    if reader.at < reader.bytes.len() {
        return Err(format!("path `d` cannot be read at byte {}", reader.at));
    }
    if out.len() < 2 {
        return Err("path `d` draws nothing".to_string());
    }
    if out.len() > MAX_SEGMENTS {
        return Err(format!("path `d` has more than {MAX_SEGMENTS} segments"));
    }
    Ok(out)
}

/// An SVG elliptical arc as cubic curves, by the conversion in the SVG specification (F.6.5).
fn arc(
    out: &mut Vec<Segment>,
    from: Point,
    radii: Point,
    turn_degrees: f64,
    large: bool,
    sweep: bool,
    to: Point,
) -> Result<(), String> {
    let (mut rx, mut ry) = (radii.0.abs(), radii.1.abs());
    if from == to {
        return Ok(());
    }
    if rx < 1e-6 || ry < 1e-6 {
        out.push(Segment::Line(to));
        return Ok(());
    }
    let (sin, cos) = turn_degrees.to_radians().sin_cos();
    let half = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let x1 = cos * half.0 + sin * half.1;
    let y1 = -sin * half.0 + cos * half.1;
    let stretch = (x1 / rx).powi(2) + (y1 / ry).powi(2);
    if stretch > 1.0 {
        rx *= stretch.sqrt();
        ry *= stretch.sqrt();
    }
    let below = (rx * y1).powi(2) + (ry * x1).powi(2);
    let above = ((rx * ry).powi(2) - below).max(0.0);
    let sign = if large == sweep { -1.0 } else { 1.0 };
    let factor = sign * (above / below).sqrt();
    let cx1 = factor * rx * y1 / ry;
    let cy1 = -factor * ry * x1 / rx;
    let centre = (
        cos * cx1 - sin * cy1 + (from.0 + to.0) / 2.0,
        sin * cx1 + cos * cy1 + (from.1 + to.1) / 2.0,
    );
    let begin = ((y1 - cy1) / ry).atan2((x1 - cx1) / rx);
    let finish = ((-y1 - cy1) / ry).atan2((-x1 - cx1) / rx);
    let mut span = finish - begin;
    if sweep && span < 0.0 {
        span += std::f64::consts::TAU;
    } else if !sweep && span > 0.0 {
        span -= std::f64::consts::TAU;
    }
    let steps = (span.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0);
    let step = span / steps;
    let reach = 4.0 / 3.0 * (step / 4.0).tan();
    let place = |x: f64, y: f64| {
        (
            centre.0 + cos * rx * x - sin * ry * y,
            centre.1 + sin * rx * x + cos * ry * y,
        )
    };
    // At most four steps: a turn is never more than one full circle.
    for index in 0..steps as usize {
        let a = begin + step * index as f64;
        let b = a + step;
        let last = index + 1 == steps as usize;
        out.push(Segment::Cubic(
            checked(place(a.cos() - reach * a.sin(), a.sin() + reach * a.cos()))?,
            checked(place(b.cos() + reach * b.sin(), b.sin() - reach * b.cos()))?,
            if last {
                to
            } else {
                checked(place(b.cos(), b.sin()))?
            },
        ));
    }
    Ok(())
}

/// An ellipse, turned clockwise by `turn_degrees` about its centre.
pub(super) fn ellipse(
    centre: Point,
    radii: Point,
    turn_degrees: f64,
) -> Result<Vec<Segment>, String> {
    if radii.0 <= 0.0 || radii.1 <= 0.0 {
        return Err("an ellipse needs `rx` and `ry` above 0".to_string());
    }
    let (sin, cos) = turn_degrees.to_radians().sin_cos();
    let place = |x: f64, y: f64| {
        checked((
            centre.0 + cos * radii.0 * x - sin * radii.1 * y,
            centre.1 + sin * radii.0 * x + cos * radii.1 * y,
        ))
    };
    let k = QUARTER_TURN;
    Ok(vec![
        Segment::Move(place(1.0, 0.0)?),
        Segment::Cubic(place(1.0, k)?, place(k, 1.0)?, place(0.0, 1.0)?),
        Segment::Cubic(place(-k, 1.0)?, place(-1.0, k)?, place(-1.0, 0.0)?),
        Segment::Cubic(place(-1.0, -k)?, place(-k, -1.0)?, place(0.0, -1.0)?),
        Segment::Cubic(place(k, -1.0)?, place(1.0, -k)?, place(1.0, 0.0)?),
        Segment::Close,
    ])
}

pub(super) fn rectangle(corner: Point, size: Point) -> Result<Vec<Segment>, String> {
    if size.0 <= 0.0 || size.1 <= 0.0 {
        return Err("a rect needs `w` and `h` above 0".to_string());
    }
    let far = checked((corner.0 + size.0, corner.1 + size.1))?;
    Ok(vec![
        Segment::Move(checked(corner)?),
        Segment::Line((far.0, corner.1)),
        Segment::Line(far),
        Segment::Line((corner.0, far.1)),
        Segment::Close,
    ])
}

fn push_number(out: &mut String, value: f64) {
    let tenths = (value * 10.0).round() / 10.0;
    // `-0` and `0` are the same place.
    let tenths = if tenths == 0.0 { 0.0 } else { tenths };
    out.push_str(&tenths.to_string());
}

fn push_point(out: &mut String, point: Point) {
    push_number(out, point.0);
    out.push(' ');
    push_number(out, point.1);
}

/// Path text built only from the numbers that were read.
pub(super) fn to_data(segments: &[Segment]) -> String {
    let mut out = String::with_capacity(segments.len() * 16);
    for segment in segments {
        match segment {
            Segment::Move(p) => {
                out.push('M');
                push_point(&mut out, *p);
            }
            Segment::Line(p) => {
                out.push('L');
                push_point(&mut out, *p);
            }
            Segment::Cubic(a, b, p) => {
                out.push('C');
                push_point(&mut out, *a);
                out.push(' ');
                push_point(&mut out, *b);
                out.push(' ');
                push_point(&mut out, *p);
            }
            Segment::Close => out.push('Z'),
        }
    }
    out
}

/// One run of points, and whether its end joins its start.
pub(super) struct Outline {
    pub(super) points: Vec<(f32, f32)>,
    pub(super) closed: bool,
}

/// The path as straight pieces, after moving by `-origin` and scaling by `scale`.
pub(super) fn flatten(segments: &[Segment], origin: Point, scale: f64) -> Vec<Outline> {
    let place = |p: Point| {
        (
            ((p.0 - origin.0) * scale) as f32,
            ((p.1 - origin.1) * scale) as f32,
        )
    };
    let mut out: Vec<Outline> = Vec::new();
    let mut here: Point = (0.0, 0.0);
    let mut start: Point = here;
    let mut fresh = true;
    for segment in segments {
        if fresh && !matches!(segment, Segment::Move(_)) {
            out.push(Outline {
                points: vec![place(here)],
                closed: false,
            });
        }
        fresh = false;
        match segment {
            Segment::Move(p) => {
                here = *p;
                start = here;
                out.push(Outline {
                    points: vec![place(here)],
                    closed: false,
                });
            }
            Segment::Line(p) => {
                here = *p;
                if let Some(run) = out.last_mut() {
                    run.points.push(place(here));
                }
            }
            Segment::Cubic(a, b, p) => {
                let length = (distance(here, *a) + distance(*a, *b) + distance(*b, *p)) * scale;
                // Enough pieces that a quarter of a circle is nowhere off by more than about 0.02.
                let pieces = (length * 9.0).sqrt().ceil().clamp(6.0, 96.0) as u32;
                if let Some(run) = out.last_mut() {
                    for piece in 1..=pieces {
                        let t = f64::from(piece) / f64::from(pieces);
                        run.points.push(place(cubic_at(here, *a, *b, *p, t)));
                    }
                }
                here = *p;
            }
            Segment::Close => {
                if let Some(run) = out.last_mut() {
                    run.closed = true;
                }
                here = start;
                fresh = true;
            }
        }
    }
    out.retain(|run| run.points.len() > 1);
    out
}

fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn cubic_at(p0: Point, p1: Point, p2: Point, p3: Point, t: f64) -> Point {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
        a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
    )
}

/// The box around the path as `[x, y, w, h]`, rounded outward to whole units.
pub(super) fn bounds(segments: &[Segment]) -> [i32; 4] {
    let mut low = (f32::INFINITY, f32::INFINITY);
    let mut high = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for run in flatten(segments, (0.0, 0.0), 1.0) {
        for (x, y) in run.points {
            low = (low.0.min(x), low.1.min(y));
            high = (high.0.max(x), high.1.max(y));
        }
    }
    if low.0 > high.0 {
        return [0; 4];
    }
    let (x, y) = (low.0.floor(), low.1.floor());
    [
        x as i32,
        y as i32,
        (high.0.ceil() - x) as i32,
        (high.1.ceil() - y) as i32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_and_shorthand_commands_become_absolute_ones() {
        let read = |d: &str| to_data(&parse(d).unwrap());
        assert_eq!(read("m10 10 l5 0 0 5 z"), "M10 10L15 10L15 15Z");
        assert_eq!(read("M0,0H10V10h-10Z"), "M0 0L10 0L10 10L0 10Z");
        assert_eq!(read("M0 0-5-5"), "M0 0L-5 -5");
        assert_eq!(
            read("M0 0C0 10 10 10 10 0S20-10 20 0"),
            "M0 0C0 10 10 10 10 0C10 -10 20 -10 20 0"
        );
        assert_eq!(read("M0 0Q15 30 30 0T60 0").matches('C').count(), 2);
    }

    #[test]
    fn what_was_written_reads_back_as_itself() {
        let first = to_data(&parse("M1.26 2 c3 4 5 6 7 8 a5 5 0 0 1 10 0 z").unwrap());
        assert_eq!(to_data(&parse(&first).unwrap()), first);
    }

    #[test]
    fn an_arc_ends_where_it_says_and_keeps_its_radius() {
        let half_circle = parse("M0 0A50 50 0 0 1 100 0").unwrap();
        assert_eq!(
            half_circle
                .last()
                .map(|s| matches!(s, Segment::Cubic(_, _, p) if *p == (100.0, 0.0))),
            Some(true)
        );
        assert_eq!(bounds(&half_circle), [0, -50, 100, 50]);
        // Flags may touch the numbers after them, as minified SVG writes them.
        assert_eq!(parse("M0 0A50 50 0 01100 0").unwrap(), half_circle);
    }

    #[test]
    fn a_turned_ellipse_has_the_turned_box() {
        assert_eq!(
            bounds(&ellipse((50.0, 50.0), (40.0, 10.0), 0.0).unwrap()),
            [10, 40, 80, 20]
        );
        let upright = bounds(&ellipse((50.0, 50.0), (40.0, 10.0), 90.0).unwrap());
        assert!(
            (upright[2] - 20).abs() <= 1 && (upright[3] - 80).abs() <= 1,
            "{upright:?}"
        );
    }

    #[test]
    fn text_that_is_not_a_path_is_refused_with_a_reason() {
        for (bad, reason) in [
            ("", "draws nothing"),
            ("L1 1", "must start with M"),
            ("M1", "no number"),
            ("M0 0 L5 5 <script>", "cannot be read"),
            ("M0 0 L5 5 url(x)", "unknown command"),
            ("M0 0 L99999 0", "further out"),
            ("M0 0 LNaN 0", "no number"),
        ] {
            let error = parse(bad).unwrap_err();
            assert!(error.contains(reason), "{bad:?} gave {error:?}");
        }
        let long = format!("M0 0{}", "L1 1".repeat(MAX_SEGMENTS + 1));
        assert!(parse(&long).unwrap_err().contains("segments"));
    }
}

//! Sequence diagrams: participants side by side, messages in the order they are listed.

use super::parts::{Legend, amber, draw_node, measure, tip};
use super::{Diagram, DiagramError, DiagramSpec, LineStyle, NOTE_SIZE, Rect, TITLE_SIZE, describe};
use crate::svg::{Canvas, TextStyle, num, text_width, wrap};
use std::collections::HashMap;

const SIZE: f64 = 14.0;
/// Room above the first message of a band, for its name.
const BAND_HEAD: f64 = 32.0;

pub(super) fn render(
    spec: &DiagramSpec,
    index: &HashMap<&str, usize>,
) -> Result<Diagram, DiagramError> {
    if let Some(node) = spec.nodes.iter().find(|node| !node.group.is_empty()) {
        return Err(DiagramError(format!(
            "in a sequence the messages go in a `group`, not parties such as `{}`",
            node.id
        )));
    }
    let bands = bands(spec)?;
    let theme = spec.theme.theme();
    let boxes: Vec<_> = spec.nodes.iter().map(measure).collect();
    let ends: Vec<(usize, usize)> = spec
        .edges
        .iter()
        .map(|edge| (index[edge.from.as_str()], index[edge.to.as_str()]))
        .collect();
    let lines: Vec<Vec<String>> = (0..spec.edges.len())
        .map(|at| wrap(&spec.label(at), SIZE, 230.0))
        .collect();
    let wide = |at: usize| {
        lines[at]
            .iter()
            .map(|line| text_width(line, SIZE))
            .fold(0.0, f64::max)
    };
    // Columns are as far apart as their boxes and the messages between them need.
    let mut columns = vec![0.0f64; spec.nodes.len()];
    for at in 1..columns.len() {
        columns[at] = columns[at - 1] + ((boxes[at - 1].w + boxes[at].w) / 2.0 + 36.0).max(150.0);
    }
    for _ in 0..2 {
        for (at, (from, to)) in ends.iter().enumerate() {
            let (left, right) = (*from.min(to), *from.max(to));
            let need = wide(at) + 40.0;
            let have = if left == right {
                match columns.get(left + 1) {
                    Some(next) => next - columns[left] - 40.0,
                    None => f64::INFINITY,
                }
            } else {
                columns[right] - columns[left]
            };
            if need > have {
                let first = left + 1;
                let last = right.max(first);
                let share = (need - have) / (last - left) as f64;
                for step in first..=last {
                    for column in &mut columns[step..] {
                        *column += share;
                    }
                }
            }
        }
    }
    let margin = 28.0;
    let last_self = ends
        .iter()
        .enumerate()
        .filter(|(_, (from, to))| from == to)
        .map(|(at, (from, _))| columns[*from] + 48.0 + wide(at))
        .fold(0.0, f64::max);
    let last = columns.len() - 1;
    let left = boxes[0].w / 2.0;
    let body = left + (columns[last] + boxes[last].w / 2.0).max(last_self);
    let width = body.max(text_width(&spec.title, TITLE_SIZE).min(700.0)) + margin * 2.0;
    let title = wrap(&spec.title, TITLE_SIZE, width - margin * 2.0);
    let notes = wrap(&spec.note, NOTE_SIZE, width - margin * 2.0);
    let legend = Legend::new(spec, width - margin * 2.0);
    let head = 20.0 + title.len() as f64 * 26.0 + 16.0;
    let tall = boxes.iter().map(|one| one.h).fold(0.0, f64::max);
    let x = |column: usize| margin + left + columns[column];
    let mut rows = Vec::new();
    let mut y = head + tall + 20.0;
    for (at, (from, to)) in ends.iter().enumerate() {
        if bands.iter().any(|band| band.first == at) {
            y += BAND_HEAD;
        }
        y += 18.0 + lines[at].len().max(1) as f64 * 17.0;
        rows.push(y);
        y += if from == to { 26.0 } else { 8.0 };
        if bands.iter().any(|band| band.last == at) {
            y += 14.0;
        }
    }
    let foot_line = y + 18.0;
    let height = foot_line + margin + legend.height() + notes.len() as f64 * 18.0;

    let mut canvas = Canvas::default();
    let text = |size, fill, weight, anchor| TextStyle {
        size,
        fill,
        weight,
        anchor,
    };
    tip(&mut canvas, theme);
    for (row, line) in title.iter().enumerate() {
        canvas.text(
            margin,
            40.0 + row as f64 * 26.0,
            text(TITLE_SIZE, theme.ink, 650, "start"),
            line,
        );
    }
    let tint = amber(theme, 0.24);
    let mut names = Vec::new();
    for band in &bands {
        let touched = ends[band.first..=band.last]
            .iter()
            .flat_map(|(from, to)| [*from, *to]);
        let (low, high) = touched.fold((usize::MAX, 0), |span, column| {
            (span.0.min(column), span.1.max(column))
        });
        let loops = (band.first..=band.last)
            .filter(|at| ends[*at].0 == ends[*at].1)
            .map(|at| x(ends[at].0) + 50.0 + wide(at))
            .fold(0.0, f64::max);
        let name_w = text_width(&band.label, NOTE_SIZE) * 1.06 + 24.0;
        let from = x(low) - 16.0;
        let to = (x(high) + 16.0).max(loops).max(from + name_w);
        let above = lines[band.first].len().max(1) as f64 * 17.0;
        let start = rows[band.first] - above - BAND_HEAD + 2.0;
        let last = rows[band.last];
        let end = last
            + if ends[band.last].0 == ends[band.last].1 {
                28.0
            } else {
                12.0
            };
        canvas.raw(&format!(
            r#"<rect data-group="{}" x="{}" y="{}" width="{}" height="{}" rx="4" fill="{tint}"/>"#,
            band.group,
            num(from),
            num(start),
            num(to - from),
            num(end - start)
        ));
        names.push((from + 12.0, start + 19.0, band));
    }
    for column in 0..columns.len() {
        canvas.raw(&format!(
            r#"<line x1="{x}" y1="{}" x2="{x}" y2="{}" stroke="{}" stroke-width="1.25"/>"#,
            num(head + tall),
            num(foot_line),
            theme.quiet,
            x = num(x(column))
        ));
    }
    for (x, y, band) in names {
        canvas.raw(&format!(
            r#"<rect x="{}" y="{}" width="{}" height="18" fill="{tint}"/>"#,
            num(x - 4.0),
            num(y - 13.5),
            num(text_width(&band.label, NOTE_SIZE) * 1.06 + 8.0)
        ));
        let style = text(NOTE_SIZE, theme.series[4], 650, "start");
        canvas.text(x, y, style, &band.label);
    }
    for (at, node) in spec.nodes.iter().enumerate() {
        let rect = Rect {
            x: x(at),
            y: head + tall / 2.0,
            w: boxes[at].w,
            h: tall,
        };
        draw_node(&mut canvas, spec, at, node, &boxes[at], &rect, None);
    }
    for (at, edge) in spec.edges.iter().enumerate() {
        let (from, to) = ends[at];
        let dash = if edge.style == LineStyle::Dashed {
            r#" stroke-dasharray="6 5""#
        } else {
            ""
        };
        let (a, b, y) = (x(from), x(to), rows[at]);
        let path = if from == to {
            format!("M{a} {y}h34v18h-32", a = num(a), y = num(y))
        } else {
            format!("M{} {}H{}", num(a), num(y), num(b))
        };
        canvas.raw(&format!(
            r#"<g data-edge="{at}" data-from="{from}" data-to="{to}"><path d="{path}" fill="none" stroke="{}" stroke-width="1.5"{dash} marker-end="url(#tip)"/>"#,
            theme.ink
        ));
        let (label_x, anchor) = if from == to {
            (a + 42.0, "start")
        } else {
            ((a + b) / 2.0, "middle")
        };
        let base = if from == to { y + 14.0 } else { y - 8.0 };
        let banded = bands
            .iter()
            .any(|band| (band.first..=band.last).contains(&at));
        let behind = if banded { tint.as_str() } else { theme.ground };
        for (row, line) in lines[at].iter().enumerate() {
            let line_y = base - (lines[at].len() - 1 - row) as f64 * 17.0;
            let half = text_width(line, SIZE) + 8.0;
            let start = if from == to {
                label_x - 4.0
            } else {
                label_x - half / 2.0
            };
            canvas.raw(&format!(
                r#"<rect x="{}" y="{}" width="{}" height="16" fill="{}"/>"#,
                num(start),
                num(line_y - 12.5),
                num(half),
                behind
            ));
            canvas.text(label_x, line_y, text(SIZE, theme.ink, 400, anchor), line);
        }
        canvas.raw("</g>");
    }
    legend.draw(&mut canvas, theme, margin, foot_line + 22.0);
    for (row, line) in notes.iter().enumerate() {
        canvas.text(
            margin,
            foot_line + 24.0 + legend.height() + row as f64 * 18.0,
            text(NOTE_SIZE, theme.muted, 400, "start"),
            line,
        );
    }
    Ok(Diagram {
        svg: canvas.finish(width, height, theme.ground, &spec.title, &describe(spec)),
        width,
        height,
        crossings: 0,
        warnings: Vec::new(),
    })
}

/// Messages that follow each other and share a name.
struct Band {
    group: usize,
    label: String,
    first: usize,
    last: usize,
}

fn bands(spec: &DiagramSpec) -> Result<Vec<Band>, DiagramError> {
    let mut bands = Vec::new();
    for (group, one) in spec.groups.iter().enumerate() {
        let of: Vec<usize> = (0..spec.edges.len())
            .filter(|at| spec.edges[*at].group == one.id)
            .collect();
        let (Some(first), Some(last)) = (of.first(), of.last()) else {
            return Err(DiagramError(format!(
                "no message is in the group `{}`",
                one.id
            )));
        };
        if last - first + 1 != of.len() {
            return Err(DiagramError(format!(
                "the messages of group `{}` must follow each other",
                one.id
            )));
        }
        bands.push(Band {
            group,
            label: one.label.clone(),
            first: *first,
            last: *last,
        });
    }
    Ok(bands)
}

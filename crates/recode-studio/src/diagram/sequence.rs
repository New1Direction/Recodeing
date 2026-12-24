//! Sequence diagrams: participants side by side, messages in the order they are listed.

use super::{Diagram, DiagramError, DiagramSpec, LineStyle, Rect, describe, draw_node, measure};
use crate::svg::{Canvas, TextStyle, num, text_width, wrap};
use std::collections::HashMap;

const SIZE: f64 = 13.0;

pub(super) fn render(
    spec: &DiagramSpec,
    index: &HashMap<&str, usize>,
) -> Result<Diagram, DiagramError> {
    if !spec.groups.is_empty() {
        return Err(DiagramError("a sequence has no groups".into()));
    }
    let theme = spec.theme.theme();
    let boxes: Vec<_> = spec.nodes.iter().map(measure).collect();
    let ends: Vec<(usize, usize)> = spec
        .edges
        .iter()
        .map(|edge| (index[edge.from.as_str()], index[edge.to.as_str()]))
        .collect();
    let lines: Vec<Vec<String>> = spec
        .edges
        .iter()
        .map(|edge| wrap(&edge.label, SIZE, 220.0))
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
        columns[at] = columns[at - 1] + ((boxes[at - 1].w + boxes[at].w) / 2.0 + 32.0).max(120.0);
    }
    for _ in 0..2 {
        for (at, (from, to)) in ends.iter().enumerate() {
            let (left, right) = (*from.min(to), *from.max(to));
            let need = wide(at) + 32.0;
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
    let width = body.max(text_width(&spec.title, 18.0).min(640.0)) + margin * 2.0;
    let title = wrap(&spec.title, 18.0, width - margin * 2.0);
    let notes = wrap(&spec.note, 12.0, width - margin * 2.0);
    let head = 20.0 + title.len() as f64 * 24.0 + 16.0;
    let tall = boxes.iter().map(|one| one.h).fold(0.0, f64::max);
    let x = |column: usize| margin + left + columns[column];
    let mut rows = Vec::new();
    let mut y = head + tall + 20.0;
    for (at, (from, to)) in ends.iter().enumerate() {
        y += 14.0 + lines[at].len().max(1) as f64 * 16.0;
        rows.push(y);
        y += if from == to { 24.0 } else { 8.0 };
    }
    let foot_line = y + 18.0;
    let height = foot_line + margin + notes.len() as f64 * 16.0;

    let mut canvas = Canvas::default();
    let text = |size, fill, weight, anchor| TextStyle {
        size,
        fill,
        weight,
        anchor,
    };
    canvas.raw(&format!(
        r#"<defs><marker id="tip" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="8" markerHeight="8" orient="auto"><path d="M0 0.8L9.5 5L0 9.2Z" fill="{}"/></marker></defs>"#,
        theme.ink
    ));
    for (row, line) in title.iter().enumerate() {
        canvas.text(
            margin,
            38.0 + row as f64 * 24.0,
            text(18.0, theme.ink, 650, "start"),
            line,
        );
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
        let base = if from == to { y + 14.0 } else { y - 7.0 };
        for (row, line) in lines[at].iter().enumerate() {
            let line_y = base - (lines[at].len() - 1 - row) as f64 * 16.0;
            let half = text_width(line, SIZE) + 8.0;
            let start = if from == to {
                label_x - 4.0
            } else {
                label_x - half / 2.0
            };
            canvas.raw(&format!(
                r#"<rect x="{}" y="{}" width="{}" height="16" fill="{}"/>"#,
                num(start),
                num(line_y - 12.0),
                num(half),
                theme.ground
            ));
            canvas.text(label_x, line_y, text(SIZE, theme.ink, 400, anchor), line);
        }
        canvas.raw("</g>");
    }
    for (row, line) in notes.iter().enumerate() {
        canvas.text(
            margin,
            foot_line + 24.0 + row as f64 * 16.0,
            text(12.0, theme.muted, 400, "start"),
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

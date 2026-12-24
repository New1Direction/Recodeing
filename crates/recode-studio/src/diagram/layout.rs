//! Layered layout: cycles are opened, boxes get layers, long links and labels take slots in the
//! layers they pass, and positions are solved for straight, untangled links.
//!
//! The method is the usual one for layered graphs (Sugiyama, Tagawa and Toda, 1981), with
//! positions from isotonic regression: each layer moves as close as it can to its neighbours
//! while keeping its order and gaps.
//!
//! Inside this file `along` is the direction layers follow and `across` runs within a layer.

use super::{Direction, Rect};
use crate::svg::num;
use std::fmt::Write as _;

/// The straight end of a link, under its arrow head.
const LEAD: f64 = 11.0;

pub(super) struct Link {
    pub from: usize,
    pub to: usize,
    /// Width and height of the label.
    pub label: Option<(f64, f64)>,
}

pub(super) struct Path {
    /// Corner points in order; the curve runs through them.
    pub points: Vec<(f64, f64)>,
    pub label: Option<Rect>,
    down: bool,
    looped: bool,
}

impl Path {
    /// SVG path data: straight inside a layer, a smooth curve between layers.
    pub fn d(&self) -> String {
        let mut out = String::new();
        if self.looped {
            let [a, b, c, d] = [
                self.points[0],
                self.points[1],
                self.points[2],
                self.points[3],
            ];
            let _ = write!(
                out,
                "M{} {}C{} {} {} {} {} {}",
                num(a.0),
                num(a.1),
                num(b.0),
                num(b.1),
                num(c.0),
                num(c.1),
                num(d.0),
                num(d.1)
            );
            return out;
        }
        let Some((first, rest)) = self.points.split_first() else {
            return out;
        };
        let _ = write!(out, "M{} {}", num(first.0), num(first.1));
        let mut last = *first;
        let end = self.points[self.points.len() - 1];
        for point in rest {
            // The arrow head needs a straight stretch to point along.
            let mut point = *point;
            if point == end {
                if self.down {
                    point.1 -=
                        LEAD.min((point.1 - last.1).abs() / 3.0) * (point.1 - last.1).signum();
                } else {
                    point.0 -=
                        LEAD.min((point.0 - last.0).abs() / 3.0) * (point.0 - last.0).signum();
                }
            }
            let straight = if self.down {
                (point.0 - last.0).abs() < 0.5
            } else {
                (point.1 - last.1).abs() < 0.5
            };
            if straight {
                let _ = write!(out, "L{} {}", num(point.0), num(point.1));
            } else if self.down {
                let mid = (last.1 + point.1) / 2.0;
                let _ = write!(
                    out,
                    "C{} {} {} {} {} {}",
                    num(last.0),
                    num(mid),
                    num(point.0),
                    num(mid),
                    num(point.0),
                    num(point.1)
                );
            } else {
                let mid = (last.0 + point.0) / 2.0;
                let _ = write!(
                    out,
                    "C{} {} {} {} {} {}",
                    num(mid),
                    num(last.1),
                    num(mid),
                    num(point.1),
                    num(point.0),
                    num(point.1)
                );
            }
            last = point;
        }
        let _ = write!(out, "L{} {}", num(end.0), num(end.1));
        out
    }
}

pub(super) struct Placed {
    pub nodes: Vec<Rect>,
    pub paths: Vec<Path>,
    pub crossings: usize,
}

/// A place in a layer: a real box, a label, or the point where a long link passes.
struct Slot {
    layer: usize,
    across: f64,
    along: f64,
    group: Option<usize>,
    real: bool,
}

pub(super) fn place(
    sizes: &[(f64, f64)],
    links: &[Link],
    groups: &[Option<usize>],
    direction: Direction,
) -> Placed {
    let down = direction == Direction::Down;
    let turn = |(w, h): (f64, f64)| if down { (w, h) } else { (h, w) };
    let count = sizes.len();
    let reversed = open_cycles(count, links);
    let ends = |at: usize| {
        let link = &links[at];
        if reversed[at] {
            (link.to, link.from)
        } else {
            (link.from, link.to)
        }
    };
    let layers = layer(count, links, &ends);
    // Even layers hold boxes, odd ones hold labels, so every label sits between two layers.
    let mut slots: Vec<Slot> = (0..count)
        .map(|node| {
            let (across, along) = turn(sizes[node]);
            Slot {
                layer: layers[node] * 2,
                across,
                along,
                group: groups[node],
                real: true,
            }
        })
        .collect();
    let mut chains: Vec<Vec<usize>> = Vec::with_capacity(links.len());
    for (at, link) in links.iter().enumerate() {
        let (top, bottom) = ends(at);
        let mut chain = vec![top];
        if top != bottom {
            let (from, to) = (layers[top] * 2, layers[bottom] * 2);
            // The label goes in the gap nearest the link's own start.
            let label_layer = if reversed[at] { to - 1 } else { from + 1 };
            for layer in from + 1..to {
                let (across, along) = match link.label {
                    Some(size) if layer == label_layer => turn(size),
                    _ => (10.0, 0.0),
                };
                let group = groups[top].filter(|_| groups[top] == groups[bottom]);
                slots.push(Slot {
                    layer,
                    across,
                    along,
                    group,
                    real: false,
                });
                chain.push(slots.len() - 1);
            }
            chain.push(bottom);
        }
        chains.push(chain);
    }
    let pairs: Vec<(usize, usize)> = chains
        .iter()
        .flat_map(|chain| chain.windows(2).map(|pair| (pair[0], pair[1])))
        .collect();
    let (rows, crossings) = order(&slots, &pairs);
    let mut centres = solve(&slots, &pairs, &rows);

    // Layer positions along the flow.
    let thickness: Vec<f64> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|slot| slots[*slot].along)
                .fold(0.0, f64::max)
        })
        .collect();
    let grouped = groups.iter().any(Option::is_some);
    let mut starts = Vec::with_capacity(rows.len());
    let mut at = 0.0;
    for (index, thick) in thickness.iter().enumerate() {
        starts.push(at);
        let gap = if grouped { 46.0 } else { 38.0 };
        at += thick
            + if index % 2 == 0 && *thick == 0.0 {
                0.0
            } else {
                gap
            };
        if index % 2 == 1 && *thick == 0.0 {
            // No label here: the two half gaps on its sides are enough.
            at -= gap / 2.0;
        }
    }
    let middle = |layer: usize| starts[layer] + thickness[layer] / 2.0;
    let point = |across: f64, along: f64| {
        if down {
            (across, along)
        } else {
            (along, across)
        }
    };
    let nodes: Vec<Rect> = (0..count)
        .map(|node| {
            let (x, y) = point(centres[node], middle(slots[node].layer));
            Rect {
                x,
                y,
                w: sizes[node].0,
                h: sizes[node].1,
            }
        })
        .collect();
    let ports = ports(&chains, &centres, &slots, count);
    align(&mut centres, &chains, &ports, &slots, &rows);
    let paths = links
        .iter()
        .enumerate()
        .map(|(at, link)| {
            let chain = &chains[at];
            if chain.len() == 1 {
                return loop_path(&nodes[chain[0]], link, down);
            }
            let mut points = Vec::new();
            let last = chain.len() - 1;
            let line = straighten(chain, &centres, ports[at]);
            for (step, slot) in chain.iter().enumerate() {
                let layer = slots[*slot].layer;
                let (band_start, band_end) = (starts[layer], starts[layer] + thickness[layer]);
                if layer % 2 == 1 && thickness[layer] == 0.0 {
                    // Nothing stands in this layer, so one curve can cross it.
                    continue;
                }
                let half = slots[*slot].along / 2.0;
                let across = line[step];
                if step > 0 {
                    points.push(point(across, band_start));
                }
                if step == 0 {
                    points.push(point(across, middle(layer) + half));
                    points.push(point(across, band_end));
                } else if step == last {
                    points.push(point(across, middle(layer) - half));
                } else {
                    points.push(point(across, band_end));
                }
            }
            points.dedup_by(|a, b| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01);
            if reversed[at] {
                points.reverse();
            }
            let label = link.label.and_then(|(w, h)| {
                let layer = if reversed[at] {
                    slots[chain[last]].layer - 1
                } else {
                    slots[chain[0]].layer + 1
                };
                let slot = *chain.iter().find(|slot| slots[**slot].layer == layer)?;
                let (x, y) = point(centres[slot], middle(layer));
                Some(Rect { x, y, w, h })
            });
            Path {
                points,
                label,
                down,
                looped: false,
            }
        })
        .collect();
    Placed {
        nodes,
        paths,
        crossings,
    }
}

/// The across value at each step of a link. Passing points have more than this much room on both
/// sides, so small steps are flattened instead of drawn as wobbles.
fn straighten(chain: &[usize], centres: &[f64], (start, end): (f64, f64)) -> Vec<f64> {
    const ROOM: f64 = 8.0;
    let last = chain.len() - 1;
    let mut line: Vec<f64> = chain.iter().map(|slot| centres[*slot]).collect();
    line[0] = start;
    line[last] = end;
    for step in 1..last {
        if (centres[chain[step]] - line[step - 1]).abs() <= ROOM {
            line[step] = line[step - 1];
        }
    }
    for step in (1..last).rev() {
        if (centres[chain[step]] - line[step + 1]).abs() <= ROOM {
            line[step] = line[step + 1];
        }
    }
    line
}

fn loop_path(rect: &Rect, link: &Link, down: bool) -> Path {
    let (right, top) = (rect.x + rect.w / 2.0, rect.y - rect.h / 2.0);
    let points = vec![
        (right - 26.0, top),
        (right - 20.0, top - 34.0),
        (right + 34.0, rect.y - 24.0),
        (right, rect.y - rect.h / 2.0 + 12.0),
    ];
    let label = link.label.map(|(w, h)| Rect {
        x: right + 22.0 + w / 2.0,
        y: top - 14.0,
        w,
        h,
    });
    Path {
        points,
        label,
        down,
        looped: true,
    }
}

/// Which links to turn around so that no cycle is left: those that lead back up a depth-first
/// walk started from the boxes nothing leads to.
fn open_cycles(count: usize, links: &[Link]) -> Vec<bool> {
    let mut reversed = vec![false; links.len()];
    let mut state = vec![0u8; count];
    let mut roots: Vec<usize> = (0..count)
        .filter(|node| {
            !links
                .iter()
                .any(|link| link.to == *node && link.from != *node)
        })
        .collect();
    roots.extend(0..count);
    for root in roots {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        let mut stack = vec![(root, 0usize)];
        while let Some((node, next)) = stack.pop() {
            let Some((at, link)) = links
                .iter()
                .enumerate()
                .skip(next)
                .find(|(_, link)| link.from == node)
            else {
                state[node] = 2;
                continue;
            };
            stack.push((node, at + 1));
            match state[link.to] {
                0 => {
                    state[link.to] = 1;
                    stack.push((link.to, 0));
                }
                1 if link.to != node => reversed[at] = true,
                _ => {}
            }
        }
    }
    reversed
}

/// The longest path to each box, then boxes with nothing above them moved down next to what they
/// lead to.
fn layer(count: usize, links: &[Link], ends: &impl Fn(usize) -> (usize, usize)) -> Vec<usize> {
    let mut layers = vec![0usize; count];
    for _ in 0..count {
        let mut moved = false;
        for at in 0..links.len() {
            let (top, bottom) = ends(at);
            if top != bottom && layers[bottom] < layers[top] + 1 {
                layers[bottom] = layers[top] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    for node in 0..count {
        let leads_in = (0..links.len()).any(|at| ends(at).1 == node && ends(at).0 != node);
        let nearest = (0..links.len())
            .filter(|at| ends(*at).0 == node && ends(*at).1 != node)
            .map(|at| layers[ends(at).1])
            .min();
        if let (false, Some(nearest)) = (leads_in, nearest) {
            layers[node] = nearest - 1;
        }
    }
    layers
}

fn count_crossings(slots: &[Slot], pairs: &[(usize, usize)], place: &[usize]) -> usize {
    let mut by_layer: std::collections::BTreeMap<usize, Vec<(usize, usize)>> = Default::default();
    for (a, b) in pairs {
        by_layer
            .entry(slots[*a].layer)
            .or_default()
            .push((place[*a], place[*b]));
    }
    by_layer
        .values()
        .map(|links| {
            links
                .iter()
                .enumerate()
                .map(|(at, (a, b))| {
                    links[at + 1..]
                        .iter()
                        .filter(|(c, d)| (a < c && b > d) || (a > c && b < d))
                        .count()
                })
                .sum::<usize>()
        })
        .sum()
}

/// The order within each layer that sweeping found with the fewest crossings.
fn order(slots: &[Slot], pairs: &[(usize, usize)]) -> (Vec<Vec<usize>>, usize) {
    let depth = slots.iter().map(|slot| slot.layer).max().unwrap_or(0) + 1;
    let mut rows: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for (at, slot) in slots.iter().enumerate() {
        rows[slot.layer].push(at);
    }
    let mut place = vec![0usize; slots.len()];
    let settle = |rows: &mut Vec<Vec<usize>>, place: &mut Vec<usize>, layer: usize, key: &[f64]| {
        // Boxes of one group stay side by side: the group moves as one.
        let row = &mut rows[layer];
        let mean = |group: usize| {
            let own: Vec<f64> = row
                .iter()
                .filter(|s| slots[**s].group == Some(group))
                .map(|s| key[*s])
                .collect();
            own.iter().sum::<f64>() / own.len().max(1) as f64
        };
        let sorted: Vec<(f64, usize, f64, usize)> = {
            let mut all: Vec<_> = row
                .iter()
                .map(|slot| match slots[*slot].group {
                    Some(group) => (mean(group), group + 1, key[*slot], *slot),
                    None => (key[*slot], 0, key[*slot], *slot),
                })
                .collect();
            all.sort_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then(a.1.cmp(&b.1))
                    .then(a.2.total_cmp(&b.2))
                    .then(a.3.cmp(&b.3))
            });
            all
        };
        *row = sorted.into_iter().map(|entry| entry.3).collect();
        for (at, slot) in row.iter().enumerate() {
            place[*slot] = at;
        }
    };
    let first: Vec<f64> = (0..slots.len()).map(|at| at as f64).collect();
    for layer in 0..depth {
        settle(&mut rows, &mut place, layer, &first);
    }
    let mut best = (count_crossings(slots, pairs, &place), rows.clone());
    for sweep in 0..24 {
        let downwards = sweep % 2 == 0;
        let walk: Vec<usize> = if downwards {
            (1..depth).collect()
        } else {
            (0..depth.saturating_sub(1)).rev().collect()
        };
        for layer in walk {
            let mut key: Vec<f64> = place.iter().map(|at| *at as f64).collect();
            for slot in &rows[layer] {
                let near: Vec<f64> = pairs
                    .iter()
                    .filter_map(|(a, b)| match downwards {
                        true if b == slot => Some(place[*a] as f64),
                        false if a == slot => Some(place[*b] as f64),
                        _ => None,
                    })
                    .collect();
                if !near.is_empty() {
                    key[*slot] = near.iter().sum::<f64>() / near.len() as f64;
                }
            }
            settle(&mut rows, &mut place, layer, &key);
        }
        let crossings = count_crossings(slots, pairs, &place);
        if crossings < best.0 {
            best = (crossings, rows.clone());
        }
    }
    (best.1, best.0)
}

/// How far apart the centres of two neighbours in a layer must be.
fn least_gap(slots: &[Slot], a: usize, b: usize) -> f64 {
    let base = if slots[a].real && slots[b].real {
        32.0
    } else {
        18.0
    };
    let apart = if slots[a].group == slots[b].group {
        0.0
    } else {
        34.0
    };
    (slots[a].across + slots[b].across) / 2.0 + base + apart
}

/// Move labels and passing points in line with the box they lead to, or else the one they come
/// from, where their neighbours leave room: one bend instead of two.
fn align(
    centres: &mut [f64],
    chains: &[Vec<usize>],
    ports: &[(f64, f64)],
    slots: &[Slot],
    rows: &[Vec<usize>],
) {
    let mut place = vec![0usize; slots.len()];
    for row in rows {
        for (index, slot) in row.iter().enumerate() {
            place[*slot] = index;
        }
    }
    let fits = |centres: &[f64], slot: usize, to: f64| {
        let row = &rows[slots[slot].layer];
        let at = place[slot];
        let before = at.checked_sub(1).map(|at| row[at]);
        let after = row.get(at + 1).copied();
        before.is_none_or(|b| to - centres[b] >= least_gap(slots, b, slot) - 0.01)
            && after.is_none_or(|a| centres[a] - to >= least_gap(slots, slot, a) - 0.01)
    };
    for (chain, port) in chains.iter().zip(ports) {
        let last = chain.len() - 1;
        for step in (1..last).rev() {
            let onward = if step + 1 == last {
                port.1
            } else {
                centres[chain[step + 1]]
            };
            let back = if step == 1 {
                port.0
            } else {
                centres[chain[step - 1]]
            };
            if let Some(to) = [onward, back]
                .into_iter()
                .find(|to| fits(centres, chain[step], *to))
            {
                centres[chain[step]] = to;
            }
        }
    }
}

/// Centres across each layer: every layer in turn moves to the average of its neighbours, as far
/// as its order and gaps allow.
fn solve(slots: &[Slot], pairs: &[(usize, usize)], rows: &[Vec<usize>]) -> Vec<f64> {
    let gap = |a: usize, b: usize| least_gap(slots, a, b);
    let mut centres = vec![0.0; slots.len()];
    for row in rows {
        let mut at = 0.0;
        for (index, slot) in row.iter().enumerate() {
            if index > 0 {
                at += gap(row[index - 1], *slot);
            }
            centres[*slot] = at;
        }
        let shift = at / 2.0;
        for slot in row {
            centres[*slot] -= shift;
        }
    }
    for round in 0..40 {
        let walk: Vec<usize> = if round % 2 == 0 {
            (0..rows.len()).collect()
        } else {
            (0..rows.len()).rev().collect()
        };
        for layer in walk {
            let row = &rows[layer];
            let wanted: Vec<(f64, f64)> = row
                .iter()
                .map(|slot| {
                    let mut sum = 0.0;
                    let mut weight = 0.0;
                    for (a, b) in pairs {
                        let other = if a == slot {
                            *b
                        } else if b == slot {
                            *a
                        } else {
                            continue;
                        };
                        // A pull between two passing points matters most: it keeps long links straight.
                        let pull = if slots[*slot].real || slots[other].real {
                            1.0
                        } else {
                            4.0
                        };
                        sum += centres[other] * pull;
                        weight += pull;
                    }
                    if weight > 0.0 {
                        (sum / weight, weight)
                    } else {
                        (centres[*slot], 0.05)
                    }
                })
                .collect();
            let mut offsets = vec![0.0; row.len()];
            for index in 1..row.len() {
                offsets[index] = offsets[index - 1] + gap(row[index - 1], row[index]);
            }
            for (slot, value) in row.iter().zip(isotonic(&wanted, &offsets)) {
                centres[*slot] = value;
            }
        }
    }
    centres
}

/// The positions closest to `wanted` (value, weight) that keep at least the given offsets apart:
/// pool adjacent violators.
fn isotonic(wanted: &[(f64, f64)], offsets: &[f64]) -> Vec<f64> {
    let mut pools: Vec<(f64, f64, usize)> = Vec::new();
    for ((value, weight), offset) in wanted.iter().zip(offsets) {
        let mut pool = (value - offset, *weight, 1usize);
        while let Some(last) = pools.last().copied() {
            if last.0 <= pool.0 {
                break;
            }
            pools.pop();
            let weight = last.1 + pool.1;
            pool = (
                (last.0 * last.1 + pool.0 * pool.1) / weight,
                weight,
                last.2 + pool.2,
            );
        }
        pools.push(pool);
    }
    pools
        .iter()
        .flat_map(|(value, _, size)| std::iter::repeat_n(*value, *size))
        .zip(offsets)
        .map(|(value, offset)| value + offset)
        .collect()
}

/// Where each link leaves and enters its boxes: spread along the side in the order of the other
/// ends, so links that share a box do not share a point.
fn ports(chains: &[Vec<usize>], centres: &[f64], slots: &[Slot], count: usize) -> Vec<(f64, f64)> {
    let mut out = vec![(0.0, 0.0); chains.len()];
    for node in 0..count {
        for leaving in [true, false] {
            let mut ends: Vec<(f64, usize)> = chains
                .iter()
                .enumerate()
                .filter(|(_, chain)| chain.len() > 1)
                .filter_map(|(at, chain)| {
                    let last = chain.len() - 1;
                    if leaving && chain[0] == node {
                        Some((centres[chain[1]], at))
                    } else if !leaving && chain[last] == node {
                        Some((centres[chain[last - 1]], at))
                    } else {
                        None
                    }
                })
                .collect();
            ends.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let room = (slots[node].across - 28.0).max(8.0);
            let step = (room / ends.len().max(1) as f64).min(26.0);
            let shift = (ends.len() as f64 - 1.0) / 2.0;
            for (index, (_, at)) in ends.iter().enumerate() {
                let place = centres[node] + (index as f64 - shift) * step;
                if leaving {
                    out[*at].0 = place;
                } else {
                    out[*at].1 = place;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isotonic_positions_keep_order_and_gaps_and_move_least() {
        let wanted = [(10.0, 1.0), (0.0, 1.0), (50.0, 1.0)];
        let placed = isotonic(&wanted, &[0.0, 20.0, 40.0]);
        assert_eq!(placed, vec![-5.0, 15.0, 50.0]);
    }

    #[test]
    fn a_cycle_is_opened_by_turning_one_link() {
        let link = |from, to| Link {
            from,
            to,
            label: None,
        };
        let links = [link(0, 1), link(1, 2), link(2, 0), link(1, 1)];
        assert_eq!(open_cycles(3, &links), [false, false, true, false]);
    }

    /// Random graphs with labels, cycles and groups: nothing may land on anything else.
    #[test]
    fn boxes_labels_and_passing_links_never_overlap() {
        let mut seed = 7u64;
        let mut next = |below: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % below
        };
        for round in 0..60 {
            let count = 2 + next(24);
            let sizes: Vec<(f64, f64)> = (0..count)
                .map(|_| (88.0 + next(140) as f64, 40.0 + next(50) as f64))
                .collect();
            let groups: Vec<Option<usize>> = (0..count)
                .map(|_| (next(3) == 0).then(|| next(2)))
                .collect();
            let links: Vec<Link> = (0..next(count * 2))
                .map(|_| Link {
                    from: next(count),
                    to: next(count),
                    label: (next(2) == 0).then(|| (40.0 + next(110) as f64, 21.0)),
                })
                .filter(|link| link.from != link.to)
                .collect();
            let direction = if round % 2 == 0 {
                Direction::Right
            } else {
                Direction::Down
            };
            let placed = place(&sizes, &links, &groups, direction);
            let mut solid: Vec<Rect> = placed.nodes.clone();
            solid.extend(placed.paths.iter().filter_map(|path| path.label));
            for (at, a) in solid.iter().enumerate() {
                for b in &solid[at + 1..] {
                    assert!(!a.overlaps(b), "round {round}: {a:?} {b:?}");
                }
            }
            for (path, link) in placed.paths.iter().zip(&links) {
                for (x, y) in &path.points {
                    let dot = Rect {
                        x: *x,
                        y: *y,
                        w: 2.0,
                        h: 2.0,
                    };
                    for (node, rect) in placed.nodes.iter().enumerate() {
                        assert!(
                            node == link.from || node == link.to || !dot.overlaps(rect),
                            "round {round}"
                        );
                    }
                }
            }
        }
    }
}

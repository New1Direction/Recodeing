//! Where slots stand across their layers: as close to their neighbours as order and gaps allow,
//! with the main path in one straight line, and where links meet their boxes.

use super::layout::Slot;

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
pub(super) fn align(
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
pub(super) fn solve(
    slots: &[Slot],
    pairs: &[(usize, usize)],
    main: &[(usize, usize)],
    rows: &[Vec<usize>],
) -> Vec<f64> {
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
    let mut on_main: Vec<usize> = main.iter().flat_map(|(a, b)| [*a, *b]).collect();
    on_main.sort_unstable();
    on_main.dedup();
    let mut line = None;
    for round in 0..60 {
        if round >= 40 && !on_main.is_empty() {
            // The main path has found its place: now it becomes one straight line.
            let sum: f64 = on_main.iter().map(|slot| centres[*slot]).sum();
            line = line.or(Some(sum / on_main.len() as f64));
        }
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
                    if let Some(line) = line.filter(|_| on_main.contains(slot)) {
                        return (line, 1e6);
                    }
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
                        // The main path pulls hardest, then two passing points: that keeps long
                        // links straight.
                        let pull = if main.contains(&(*a, *b)) {
                            12.0
                        } else if slots[*slot].real || slots[other].real {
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
/// ends, so links that share a box do not share a point. A link of the main path takes the middle.
pub(super) fn ports(
    chains: &[Vec<usize>],
    main: &[bool],
    centres: &[f64],
    slots: &[Slot],
    count: usize,
) -> Vec<(f64, f64)> {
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
            let (step, shift) = match ends.iter().position(|(_, at)| main[*at]) {
                Some(middle) => {
                    let most = middle.max(ends.len() - 1 - middle).max(1);
                    ((room / 2.0 / most as f64).min(26.0), middle as f64)
                }
                None => (
                    (room / ends.len().max(1) as f64).min(26.0),
                    (ends.len() as f64 - 1.0) / 2.0,
                ),
            };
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
}

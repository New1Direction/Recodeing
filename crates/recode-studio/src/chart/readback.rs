//! Reading a drawn chart back: the value each mark's rounded position stands for.

use super::{Mark, scale::Scale};
use crate::svg::num;

/// The largest gap between a mark's value and what its written coordinate reads as, as a share of
/// the axis (of its logarithm on a log axis). `along` picks the coordinate that carries the value.
pub(super) fn error(
    marks: &[Mark],
    scale: &Scale,
    along: impl Fn(&Mark) -> f64,
    value: impl Fn(&Mark) -> f64,
) -> f64 {
    let ends = (scale.place(scale.lo), scale.place(scale.hi));
    let length = (ends.1 - ends.0).abs().max(1.0);
    marks
        .iter()
        .map(|mark| {
            // What a viewer gets is the coordinate as written, so read that and not the float.
            let written: f64 = num(along(mark)).parse().unwrap_or(f64::NAN);
            (scale.place(scale.read(written)) - scale.place(value(mark))).abs() / length
        })
        .fold(
            0.0,
            |worst, one| if one.is_nan() { 1.0 } else { worst.max(one) },
        )
}

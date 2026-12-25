//! Scroll pages: whether the words hold up at every point of the ride, not only where someone
//! stopped to take a picture.
//!
//! Limits: words drawn into a canvas are not seen, and a page that shows nothing until it has
//! been scrolled at a certain speed is measured at rest.

use super::{Finding, Level};
use serde::Deserialize;
use std::collections::HashMap;

/// Evaluates to whether the page keeps a full-window picture in place, and its height in windows.
pub const PINNED: &str = "JSON.stringify([(document.scrollingElement.scrollHeight / innerHeight), [...document.querySelectorAll('body *')].some((node) => { const box = node.getBoundingClientRect(); return box.width > innerWidth * 0.8 && box.height > innerHeight * 0.6 && ['sticky', 'fixed'].includes(getComputedStyle(node).position); })])";

/// How many points of one ride are asked for at a time.
pub const PART: usize = 12;
const MOST: usize = 48;

/// Below this a page is an ordinary one with something pinned.
const LEAST_SCREENS: f64 = 2.5;

/// How many points to look at, or `None` for a page that is not a ride.
pub fn points(pinned: &str) -> Option<usize> {
    let (screens, pinned): (f64, bool) = serde_json::from_str(pinned).ok()?;
    (pinned && screens >= LEAST_SCREENS).then(|| ((screens * 4.0) as usize).clamp(PART, MOST))
}

/// An expression for `PART` points from `from` on. Its value reads as a list of [`Point`].
pub fn part(from: usize, total: usize) -> String {
    format!(
        "({})({from}, {PART}, {total})",
        include_str!("ride.js")
            .lines()
            .skip_while(|line| line.starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
            .trim_end()
    )
}

#[derive(Clone, Debug, Deserialize)]
pub struct Word {
    pub text: String,
    pub size: f64,
    pub fade: f64,
    pub pinned: bool,
    /// Left, top, right, bottom in the window.
    #[serde(rename = "box")]
    pub place: [f64; 4],
}

#[derive(Clone, Debug, Deserialize)]
pub struct Point {
    pub p: f64,
    pub words: Vec<Word>,
}

/// Words this clear or clearer count as shown.
const CLEAR: f64 = 0.85;
/// The share of the ride on which half-faded words are put up with: quick changes land there too.
const FADED_SHARE: f64 = 0.1;
/// Windows of scrolling without any words.
const SILENT_SCREENS: f64 = 0.8;

pub fn judge(points: &[Point], screens: f64, width: f64, height: f64) -> Vec<Finding> {
    let mut out = Vec::new();
    if points.len() < 2 {
        return out;
    }
    // What stands there nearly all the time, like a name and a button at the top, tells nothing.
    let mut often: HashMap<&str, usize> = HashMap::new();
    for point in points {
        for word in &point.words {
            *often.entry(&word.text).or_default() += 1;
        }
    }
    let always = |word: &Word| often[word.text.as_str()] * 10 > points.len() * 7;
    let told = |point: &Point| -> Vec<Word> {
        let words = point.words.iter().filter(|word| !always(word));
        words.cloned().collect()
    };
    let points: Vec<(f64, Vec<Word>)> = points.iter().map(|point| (point.p, told(point))).collect();
    let places = |found: &[(f64, String)]| {
        let some: Vec<String> = found
            .iter()
            .step_by(found.len().div_ceil(4).max(1))
            .map(|(p, text)| format!("{p:.2} \"{text}\""))
            .collect();
        some.join(", ")
    };
    let mut warn = |rule, text| {
        out.push(Finding {
            level: Level::Warning,
            rule,
            text,
            views: Vec::new(),
        });
    };

    let first_faded = |words: &[Word]| {
        let mut faded = words.iter().filter(|word| word.fade < CLEAR);
        faded.next().map(|word| word.text.clone())
    };
    let faded: Vec<(f64, String)> = points
        .iter()
        .filter_map(|(p, words)| Some((*p, first_faded(words)?)))
        .collect();
    let share = faded.len() as f64 / points.len() as f64;
    if share > FADED_SHARE {
        warn(
            "half_faded",
            format!(
                "words are half faded on {:.0}% of the way down: at {}. Whoever stops there cannot read them. Let words stand fully clear and change them within a few percent of a screen, or move them instead of fading",
                share * 100.0,
                places(&faded)
            ),
        );
    }

    let step = screens / (points.len() - 1) as f64;
    let mut longest = (0usize, 0.0);
    let mut run = 0;
    for (p, words) in &points {
        let speaks = words
            .iter()
            .any(|word| word.fade >= 0.5 && word.size >= 16.0);
        run = if speaks { 0 } else { run + 1 };
        if run > longest.0 {
            longest = (run, *p);
        }
    }
    let silent = longest.0 as f64 * step;
    if silent > SILENT_SCREENS {
        warn(
            "no_words",
            format!(
                "nothing is said for {silent:.1} screens of scrolling, up to {:.2}. Shorten that stretch or give it its line",
                longest.1
            ),
        );
    }

    let clear = |words: &'_ [Word]| -> Vec<Word> {
        let held = words
            .iter()
            .filter(|word| word.pinned && word.fade >= 0.5 && word.size >= 12.0);
        held.cloned().collect()
    };
    let mut cut: Vec<(f64, String)> = Vec::new();
    let mut crossed: Vec<(f64, String)> = Vec::new();
    for (at, (p, words)) in points.iter().enumerate() {
        let words = clear(words);
        let next = points.get(at + 1).map_or(&[][..], |(_, words)| words);
        if let Some(word) = words.iter().find(|word| {
            let [left, top, right, bottom] = word.place;
            // Over the top or bottom edge only when it stays there: a stage on its way out of the
            // window takes its words along.
            let stays = || {
                let mut same = next.iter().filter(|other| other.text == word.text);
                same.any(|other| (other.place[1] - top).abs() < 2.0)
            };
            left < -3.0 || right > width + 3.0 || ((top < -3.0 || bottom > height + 3.0) && stays())
        }) {
            cut.push((*p, word.text.clone()));
        }
        'pairs: for (at, a) in words.iter().enumerate() {
            for b in &words[at + 1..] {
                let over = |low: usize, high: usize| {
                    a.place[high].min(b.place[high]) - a.place[low].max(b.place[low])
                };
                let lower = (a.place[3] - a.place[1]).min(b.place[3] - b.place[1]);
                // Lines set tightly share a good part of their boxes without touching.
                if over(0, 2) > 8.0 && over(1, 3) > lower * 0.6 {
                    crossed.push((*p, format!("{} / {}", a.text, b.text)));
                    break 'pairs;
                }
            }
        }
    }
    // One point may be a moment on the way in or out.
    if cut.len() > 1 {
        warn(
            "words_cut",
            format!("words are cut off by the window: at {}", places(&cut)),
        );
    }
    if crossed.len() > 1 {
        warn(
            "words_cross",
            format!("words lie on other words: at {}", places(&crossed)),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, fade: f64) -> Word {
        Word {
            text: text.into(),
            size: 40.0,
            fade,
            pinned: true,
            place: [100.0, 100.0, 500.0, 160.0],
        }
    }

    fn ride(at: impl Fn(usize) -> Vec<Word>) -> Vec<Point> {
        (0..40)
            .map(|step| Point {
                p: step as f64 / 39.0,
                words: at(step),
            })
            .collect()
    }

    fn rules(points: &[Point]) -> Vec<&'static str> {
        let found = judge(points, 10.0, 1440.0, 900.0);
        found.iter().map(|finding| finding.rule).collect()
    }

    #[test]
    fn a_ride_whose_words_stand_clear_has_no_findings() {
        let scene = |step: usize| vec![word("Orison", 1.0), word(&format!("S{}", step / 8), 1.0)];
        let mut points = ride(scene);
        for point in &mut points {
            // A name that is always there, away from the words.
            point.words[0].place = [0.0, 0.0, 90.0, 30.0];
        }
        assert!(rules(&points).is_empty());
        // Quick changes that a point happens to land on are fine.
        points[8].words[1].fade = 0.4;
        points[24].words[1].fade = 0.4;
        assert!(rules(&points).is_empty());
    }

    #[test]
    fn each_fault_of_a_ride_is_found() {
        let faded = ride(|step| {
            let fade = if step % 4 == 0 { 0.3 } else { 1.0 };
            vec![word(&format!("S{}", step / 8), fade)]
        });
        assert_eq!(rules(&faded), ["half_faded"]);

        // The bar at the top does not break the silence.
        let silent = ride(|step| {
            let mut words = vec![word("Name", 1.0)];
            words[0].place = [0.0, 0.0, 90.0, 30.0];
            if !(10..16).contains(&step) {
                words.push(word(&format!("S{}", step / 8), 1.0));
            }
            words
        });
        assert_eq!(rules(&silent), ["no_words"]);

        let cut = ride(|step| {
            let mut words = vec![word(&format!("S{}", step / 8), 1.0)];
            words[0].place[2] = if step / 8 == 2 { 1500.0 } else { 500.0 };
            words
        });
        assert_eq!(rules(&cut), ["words_cut"]);

        let crossed = ride(|step| {
            let mut words = vec![word(&format!("S{}", step / 8), 1.0)];
            if step / 8 == 3 {
                words.push(word("over it", 1.0));
            }
            words
        });
        assert_eq!(rules(&crossed), ["words_cross"]);
    }

    #[test]
    fn only_long_pages_with_something_pinned_are_rides() {
        assert_eq!(points("[12.0, true]"), Some(48));
        assert_eq!(points("[5.0, true]"), Some(20));
        assert_eq!(points("[12.0, false]"), None);
        assert_eq!(points("[1.4, true]"), None);
        assert_eq!(points("null"), None);
        assert!(part(12, 48).ends_with("(12, 12, 48)"));
    }
}

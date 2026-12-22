//! One shared canvas: its marks, who made each one, and the log it is rebuilt from.
//!
//! A change is written to the log first and applied second, so what is on the canvas is always
//! what the log says. The log is one JSON object a line and is only ever added to: an erased mark
//! is a later line, not a missing one.
//!
//! The log's format is `recode-canvas@v1`.
//!
//! Limits: [`MAX_MARKS`] marks at once, [`MAX_MARKS_PER_CALL`] in one call and [`MAX_LOG_BYTES`]
//! of log. A full canvas refuses more marks and says so. The log is a plain file and proves nothing.

use super::mark::{Mark, colour, hex, read_mark};
use super::path;
use super::raster::{self, Rgb, Shape, View};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub(super) const MAX_MARKS: usize = 4000;
pub(super) const MAX_MARKS_PER_CALL: usize = 64;
const MAX_GUEST_MARKS: usize = 600;
const MAX_LOG_BYTES: u64 = 24 * 1024 * 1024;
const DEFAULT_SIDE: u32 = 1000;
/// How many marks of other people one answer lists.
const LISTED_CHANGES: usize = 24;

/// Who draws from the dashboard. An agent draws under its own name, a guest as `guest:<name>`.
pub(super) const HOST: &str = "host";
pub(super) const GUEST: &str = "guest:";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Change {
    Open {
        width: u32,
        height: u32,
        background: String,
    },
    Put(Vec<Mark>),
    /// Each erased mark, as who made it and its id.
    Erase(Vec<(String, String)>),
}

/// One line of the log, `recode-canvas@v1`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Op {
    pub(super) seq: u64,
    pub(super) at_ms: u64,
    pub(super) by: String,
    #[serde(flatten)]
    pub(super) change: Change,
}

/// Something a guest typed for the agents, waiting for the host to pass it on.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Say {
    pub(super) id: u64,
    pub(super) by: String,
    pub(super) text: String,
}

pub(super) struct Canvas {
    log: PathBuf,
    pub(super) width: u32,
    pub(super) height: u32,
    background: Rgb,
    marks: BTreeMap<(String, String), Mark>,
    pub(super) seq: u64,
    /// The last change each painter has been told about.
    told: HashMap<String, u64>,
    /// The last whole picture, and the change it was drawn at.
    picture: Option<(u64, usize, Vec<u8>)>,
    pub(super) says: Vec<Say>,
}

/// What came of a request to draw.
#[derive(Debug, Default)]
pub(super) struct Drawn {
    pub(super) ops: Vec<Op>,
    pub(super) drawn: usize,
    pub(super) erased: usize,
    pub(super) refused: Vec<String>,
}

fn log_path(data_dir: &Path, swarm_id: &str) -> PathBuf {
    data_dir
        .join("swarms")
        .join("canvas")
        .join(format!("{swarm_id}.jsonl"))
}

/// Deletes the canvas of a deleted swarm.
pub(super) fn delete_log(data_dir: &Path, swarm_id: &str) {
    let _ = fs::remove_file(log_path(data_dir, swarm_id));
}

impl Canvas {
    fn empty(log: PathBuf) -> Self {
        Self {
            log,
            width: DEFAULT_SIDE,
            height: DEFAULT_SIDE,
            background: [255; 3],
            marks: BTreeMap::new(),
            seq: 0,
            told: HashMap::new(),
            picture: None,
            says: Vec::new(),
        }
    }

    /// Opens a new canvas and returns the line that opened it.
    pub(super) fn open(
        data_dir: &Path,
        swarm_id: &str,
        by: &str,
        size: (Option<u64>, Option<u64>),
        background: Option<&str>,
        at_ms: u64,
    ) -> Result<(Self, Op), String> {
        let side = |value: Option<u64>, name: &str| match value {
            None => Ok(DEFAULT_SIDE),
            Some(value) => u32::try_from(value)
                .ok()
                .filter(|side| (64..=2048).contains(side))
                .ok_or_else(|| format!("`{name}` must be from 64 to 2048")),
        };
        let change = Change::Open {
            width: side(size.0, "width")?,
            height: side(size.1, "height")?,
            background: match background {
                None => "#ffffff".to_string(),
                Some(text) => {
                    hex(colour(text).ok_or("`background` must be a colour like #c8a165")?)
                }
            },
        };
        let mut canvas = Self::empty(log_path(data_dir, swarm_id));
        let op = canvas.commit(by, change, at_ms)?;
        Ok((canvas, op))
    }

    /// Reads a canvas back from its log. `None` when there is no log.
    ///
    /// A last line cut short by a crash is dropped. Any other line that does not read is an error:
    /// guessing at the rest would show a picture nobody drew.
    pub(super) fn load(data_dir: &Path, swarm_id: &str) -> Result<Option<Self>, String> {
        let log = log_path(data_dir, swarm_id);
        let text = match fs::read_to_string(&log) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("the canvas log cannot be read: {error}")),
        };
        let mut canvas = Self::empty(log);
        let whole = text.rfind('\n').map_or(0, |end| end + 1);
        for (index, line) in text[..whole].lines().enumerate() {
            let op: Op = serde_json::from_str(line)
                .map_err(|error| format!("line {} of the canvas log: {error}", index + 1))?;
            canvas.apply(&op);
        }
        if whole < text.len() {
            // Take the half line off, or the next change would be written onto its end.
            fs::OpenOptions::new()
                .write(true)
                .open(&canvas.log)
                .and_then(|file| file.set_len(whole as u64))
                .map_err(|error| format!("the canvas log cannot be repaired: {error}"))?;
        }
        Ok((canvas.seq > 0).then_some(canvas))
    }

    fn apply(&mut self, op: &Op) {
        self.seq = op.seq;
        match &op.change {
            Change::Open {
                width,
                height,
                background,
            } => {
                (self.width, self.height) = (*width, *height);
                self.background = colour(background).unwrap_or([255; 3]);
            }
            Change::Put(marks) => {
                for mark in marks {
                    self.marks
                        .insert((mark.by.clone(), mark.id.clone()), mark.clone());
                }
            }
            Change::Erase(keys) => {
                for key in keys {
                    self.marks.remove(key);
                }
            }
        }
    }

    /// Writes a change to the log, then applies it.
    fn commit(&mut self, by: &str, change: Change, at_ms: u64) -> Result<Op, String> {
        let op = Op {
            seq: self.seq + 1,
            at_ms,
            by: by.to_string(),
            change,
        };
        let mut line = serde_json::to_vec(&op).map_err(|error| error.to_string())?;
        line.push(b'\n');
        self.append(&line).map_err(|error| {
            format!("the canvas could not be saved, so nothing changed: {error}")
        })?;
        self.apply(&op);
        Ok(op)
    }

    fn append(&self, line: &[u8]) -> std::io::Result<()> {
        if let Some(folder) = self.log.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)?;
        let before = file.metadata()?.len();
        if before + line.len() as u64 > MAX_LOG_BYTES {
            return Err(std::io::Error::other("its log is full"));
        }
        file.write_all(line).inspect_err(|_| {
            // Half a line would make the log unreadable, so take it back off.
            let _ = file.set_len(before);
        })
    }

    /// Draws and erases for `by`. Marks that do not read are refused one by one, with the reason.
    pub(super) fn draw(
        &mut self,
        by: &str,
        marks: &[Value],
        erase: &[String],
        may_erase_all: bool,
        at_ms: u64,
    ) -> Result<Drawn, String> {
        if marks.len() > MAX_MARKS_PER_CALL {
            return Err(format!("send at most {MAX_MARKS_PER_CALL} marks a call"));
        }
        let mut out = Drawn::default();
        let doomed = self.to_erase(by, erase, may_erase_all, &mut out.refused);
        if !doomed.is_empty() {
            out.erased = doomed.len();
            out.ops.push(self.commit(by, Change::Erase(doomed), at_ms)?);
        }
        let seq = self.seq + 1;
        let mut ready: Vec<Mark> = Vec::with_capacity(marks.len());
        let own = self.marks.keys().filter(|(owner, _)| owner == by).count();
        let mut new = 0;
        for (index, value) in marks.iter().enumerate() {
            let mut mark = match read_mark(value, by, format!("m{seq}.{index}")) {
                Ok(mark) => mark,
                Err(reason) => {
                    out.refused.push(format!("marks[{index}]: {reason}"));
                    continue;
                }
            };
            let key = (mark.by.clone(), mark.id.clone());
            if let Some(there) = self.marks.get(&key) {
                mark.z = there.z;
            } else {
                if self.marks.len() + new >= MAX_MARKS {
                    out.refused.push(format!(
                        "marks[{index}]: the canvas is full at {MAX_MARKS} marks; erase or replace some"
                    ));
                    continue;
                }
                if by.starts_with(GUEST) && own + new >= MAX_GUEST_MARKS {
                    out.refused.push(format!(
                        "marks[{index}]: a guest may have {MAX_GUEST_MARKS} marks"
                    ));
                    continue;
                }
                new += 1;
                // Room for every mark of every call, in the order they came.
                mark.z = seq * 100 + index as u64;
            }
            ready.retain(|earlier| earlier.id != mark.id);
            ready.push(mark);
        }
        if !ready.is_empty() {
            out.drawn = ready.len();
            out.ops.push(self.commit(by, Change::Put(ready), at_ms)?);
        }
        Ok(out)
    }

    /// The marks that `names` stands for: `id` or `*` of one's own, and for the host and the
    /// coordinator also `name/id`, `name/*` and `*/*`.
    fn to_erase(
        &self,
        by: &str,
        names: &[String],
        may_erase_all: bool,
        refused: &mut Vec<String>,
    ) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for name in names {
            let (owner, id) = name.split_once('/').unwrap_or((by, name));
            if owner != by && !may_erase_all {
                refused.push(format!("erase `{name}`: you can erase only your own marks"));
                continue;
            }
            let before = out.len();
            for key in self.marks.keys() {
                if (owner == "*" || key.0 == owner)
                    && (id == "*" || key.1 == id)
                    && !out.contains(key)
                {
                    out.push(key.clone());
                }
            }
            if out.len() == before && id != "*" {
                refused.push(format!("erase `{name}`: there is no such mark"));
            }
        }
        out
    }

    /// Everyone with a mark here, in the order of their first one.
    pub(super) fn painters(&self) -> Vec<String> {
        let mut marks: Vec<&Mark> = self.marks.values().collect();
        marks.sort_by_key(|mark| mark.z);
        let mut out: Vec<String> = Vec::new();
        for mark in marks {
            if !out.contains(&mark.by) {
                out.push(mark.by.clone());
            }
        }
        out
    }

    /// Every mark, back to front.
    pub(super) fn in_order(&self) -> Vec<&Mark> {
        let mut marks: Vec<&Mark> = self.marks.values().collect();
        marks.sort_by_key(|mark| (mark.layer, mark.z));
        marks
    }

    pub(super) fn size_json(&self) -> Value {
        json!({ "width": self.width, "height": self.height, "background": hex(self.background) })
    }

    /// What others have drawn since `by` was last told, newest last, and marks it as told.
    pub(super) fn news_for(&mut self, by: &str) -> Option<String> {
        let since = self.told.insert(by.to_string(), self.seq).unwrap_or(0);
        let mut fresh: Vec<&Mark> = self
            .marks
            .values()
            .filter(|mark| mark.by != by && mark.z / 100 > since)
            .collect();
        if fresh.is_empty() {
            return None;
        }
        fresh.sort_by_key(|mark| mark.z);
        let hidden = fresh.len().saturating_sub(LISTED_CHANGES);
        let mut out = String::new();
        if hidden > 0 {
            let _ = write!(out, "{hidden} earlier marks, then ");
        }
        for (index, mark) in fresh[hidden..].iter().enumerate() {
            let [x, y, w, h] = mark.bounds;
            let comma = if index > 0 { "; " } else { "" };
            let _ = write!(
                out,
                "{comma}{}/{} layer {} box {x},{y},{w},{h}",
                mark.by, mark.id, mark.layer
            );
        }
        Some(out)
    }

    /// One line on what is there: its size, and how much each painter has drawn on which layers.
    pub(super) fn summary(&self) -> String {
        let mut painters: BTreeMap<&str, (usize, u8, u8)> = BTreeMap::new();
        for mark in self.marks.values() {
            let entry = painters
                .entry(mark.by.as_str())
                .or_insert((0, mark.layer, mark.layer));
            *entry = (
                entry.0 + 1,
                entry.1.min(mark.layer),
                entry.2.max(mark.layer),
            );
        }
        let mut out = format!(
            "Canvas {}x{}, {} marks",
            self.width,
            self.height,
            self.marks.len()
        );
        for (index, (by, (count, low, high))) in painters.into_iter().enumerate() {
            let lead = if index == 0 { ": " } else { ", " };
            let _ = write!(out, "{lead}{by} {count} (layers {low}-{high})");
        }
        out.push('.');
        out
    }

    /// The whole picture if it was already drawn at this size and nothing has changed since.
    pub(super) fn kept_picture(&self, side: usize) -> Option<Vec<u8>> {
        self.picture
            .as_ref()
            .filter(|(seq, kept_side, _)| *seq == self.seq && *kept_side == side)
            .map(|(_, _, file)| file.clone())
    }

    pub(super) fn keep_picture(&mut self, seq: u64, side: usize, file: &[u8]) {
        self.picture = Some((seq, side, file.to_vec()));
    }

    /// A copy of what a picture needs, so it can be drawn without holding the canvas.
    pub(super) fn sketch(&self) -> Sketch {
        Sketch {
            seq: self.seq,
            whole: [0.0, 0.0, f64::from(self.width), f64::from(self.height)],
            background: self.background,
            marks: self.in_order().into_iter().cloned().collect(),
        }
    }
}

pub(super) struct Sketch {
    pub(super) seq: u64,
    pub(super) whole: [f64; 4],
    background: Rgb,
    marks: Vec<Mark>,
}

impl Sketch {
    /// Draws `region`, or everything, with its longer side `side` pixels. A PNG file.
    pub(super) fn png(&self, region: Option<[f64; 4]>, side: usize) -> Result<Vec<u8>, String> {
        let view = View::of(region.unwrap_or(self.whole), side);
        let mut outlines = Vec::with_capacity(self.marks.len());
        for mark in &self.marks {
            outlines.push(path::parse(&mark.d).map_err(|why| format!("{}: {why}", mark.id))?);
        }
        let shapes: Vec<Shape<'_>> = self
            .marks
            .iter()
            .zip(&outlines)
            .map(|(mark, segments)| Shape {
                segments,
                fill: mark.fill.as_deref().and_then(colour),
                stroke: mark.stroke.as_deref().and_then(colour),
                width: mark.width,
                opacity: mark.opacity,
                blur: mark.blur,
            })
            .collect();
        let pixels = raster::draw(&shapes, self.background, &view);
        raster::png(&pixels, view.width, view.height).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(dir: &Path) -> Canvas {
        Canvas::open(dir, "sw-1", "coordinator", (Some(200), Some(100)), None, 1)
            .unwrap()
            .0
    }

    fn dot(id: &str, fill: &str) -> Value {
        json!({ "id": id, "cx": 50, "cy": 50, "rx": 10, "ry": 10, "fill": fill })
    }

    #[test]
    fn a_canvas_reads_back_from_its_log_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = canvas(dir.path());
        first
            .draw(
                "sky",
                &[dot("sun", "#fc0"), dot("moon", "#eee")],
                &[],
                false,
                2,
            )
            .unwrap();
        first.draw("sky", &[], &["moon".into()], false, 3).unwrap();
        first
            .draw(
                "sea",
                &[json!({ "d": "M0 80H200", "stroke": "#036", "width": 4, "blur": 2 })],
                &[],
                false,
                4,
            )
            .unwrap();

        let again = Canvas::load(dir.path(), "sw-1").unwrap().unwrap();
        assert_eq!(again.marks, first.marks);
        assert_eq!(
            (again.width, again.height, again.seq),
            (200, 100, first.seq)
        );
        // Erasing added a line; it took none away.
        let log = fs::read_to_string(log_path(dir.path(), "sw-1")).unwrap();
        assert_eq!(log.lines().count(), 4);
        assert!(log.contains("moon"));
    }

    #[test]
    fn a_half_written_last_line_is_dropped_and_a_broken_middle_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = canvas(dir.path());
        first
            .draw("sky", &[dot("sun", "#fc0")], &[], false, 2)
            .unwrap();
        let path = log_path(dir.path(), "sw-1");
        let whole = fs::read_to_string(&path).unwrap();

        fs::write(&path, format!("{whole}{{\"seq\":3,\"at")).unwrap();
        let mut again = Canvas::load(dir.path(), "sw-1").unwrap().unwrap();
        again
            .draw("sky", &[dot("moon", "#eee")], &[], false, 3)
            .unwrap();
        assert_eq!(
            Canvas::load(dir.path(), "sw-1")
                .unwrap()
                .unwrap()
                .marks
                .len(),
            2
        );

        fs::write(&path, format!("not json\n{whole}")).unwrap();
        assert!(
            Canvas::load(dir.path(), "sw-1")
                .err()
                .unwrap()
                .contains("line 1")
        );
    }

    #[test]
    fn redrawing_an_id_replaces_it_in_place_and_two_painters_can_share_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut canvas = canvas(dir.path());
        canvas
            .draw("a", &[dot("eye", "#111")], &[], false, 2)
            .unwrap();
        canvas
            .draw("b", &[dot("eye", "#222")], &[], false, 3)
            .unwrap();
        canvas
            .draw("a", &[dot("eye", "#333")], &[], false, 4)
            .unwrap();
        let fills: Vec<_> = canvas
            .in_order()
            .iter()
            .map(|m| (m.by.as_str(), m.fill.as_deref()))
            .collect();
        assert_eq!(fills, [("a", Some("#333333")), ("b", Some("#222222"))]);
    }

    #[test]
    fn layers_decide_the_order_and_not_who_was_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut canvas = canvas(dir.path());
        let mut face = dot("face", "#eca");
        face["layer"] = json!(6);
        canvas.draw("figure", &[face], &[], false, 2).unwrap();
        let mut sky = dot("sky", "#8ac");
        sky["layer"] = json!(0);
        canvas.draw("backdrop", &[sky], &[], false, 3).unwrap();
        let order: Vec<_> = canvas.in_order().iter().map(|m| m.id.clone()).collect();
        assert_eq!(order, ["sky", "face"]);
    }

    #[test]
    fn a_painter_erases_only_its_own_marks_and_the_host_erases_any() {
        let dir = tempfile::tempdir().unwrap();
        let mut canvas = canvas(dir.path());
        canvas
            .draw(
                "a",
                &[dot("one", "#111"), dot("two", "#111")],
                &[],
                false,
                2,
            )
            .unwrap();
        canvas
            .draw("b", &[dot("one", "#222")], &[], false, 3)
            .unwrap();

        let tried = canvas
            .draw("b", &[], &["a/one".into(), "*/*".into()], false, 4)
            .unwrap();
        assert_eq!((tried.erased, tried.refused.len()), (0, 2));
        assert!(tried.refused[0].contains("only your own"));

        canvas.draw("b", &[], &["*".into()], false, 5).unwrap();
        assert_eq!(canvas.marks.len(), 2);
        canvas.draw(HOST, &[], &["a/two".into()], true, 6).unwrap();
        assert_eq!(canvas.marks.len(), 1);
    }

    #[test]
    fn one_bad_mark_does_not_lose_the_good_ones_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut canvas = canvas(dir.path());
        let sent = [
            dot("ok", "#123"),
            json!({ "cx": 1, "cy": 1, "rx": 1, "ry": 1 }),
            json!({ "d": "M0 0L9 9", "stroke": "red" }),
            json!({ "d": "M0 0L9 9", "stroke": "#111", "onclick": "x" }),
            json!({ "d": "M0 0L9 9", "stroke": "#111", "layer": 12 }),
        ];
        let out = canvas.draw("a", &sent, &[], false, 2).unwrap();
        assert_eq!((out.drawn, out.refused.len()), (1, 4));
        for (line, reason) in out
            .refused
            .iter()
            .zip(["no `fill`", "colour", "onclick", "0 to 9"])
        {
            assert!(line.contains(reason), "{line}");
        }
    }

    #[test]
    fn each_painter_hears_once_about_what_the_others_drew() {
        let dir = tempfile::tempdir().unwrap();
        let mut canvas = canvas(dir.path());
        canvas
            .draw("a", &[dot("one", "#111")], &[], false, 2)
            .unwrap();
        assert_eq!(canvas.news_for("a"), None);
        let news = canvas.news_for("b").unwrap();
        assert_eq!(news, "a/one layer 5 box 40,40,20,20");
        assert_eq!(canvas.news_for("b"), None);
        assert_eq!(
            canvas.summary(),
            "Canvas 200x100, 1 marks: a 1 (layers 5-5)."
        );
    }

    #[test]
    fn a_full_canvas_says_so_and_still_takes_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let mut canvas = canvas(dir.path());
        for call in 0..MAX_MARKS.div_ceil(MAX_MARKS_PER_CALL) {
            let marks: Vec<Value> = (0..MAX_MARKS_PER_CALL)
                .map(|n| dot(&format!("c{call}.{n}"), "#111"))
                .collect();
            canvas.draw("a", &marks, &[], false, 2).unwrap();
        }
        assert_eq!(canvas.marks.len(), MAX_MARKS);
        let out = canvas
            .draw(
                "a",
                &[dot("extra", "#111"), dot("c0.0", "#f00")],
                &[],
                false,
                3,
            )
            .unwrap();
        assert_eq!(out.drawn, 1);
        assert!(out.refused[0].contains("full"));
    }

    #[test]
    fn the_picture_shows_the_marks() {
        let dir = tempfile::tempdir().unwrap();
        let mut canvas = canvas(dir.path());
        canvas
            .draw("a", &[dot("one", "#ff0000")], &[], false, 2)
            .unwrap();
        let file = canvas.sketch().png(None, 200).unwrap();
        assert_eq!(&file[16..24], &[0, 0, 0, 200, 0, 0, 0, 100]);
        assert_eq!(canvas.kept_picture(200), None);
        canvas.keep_picture(canvas.seq, 200, &file);
        assert_eq!(canvas.kept_picture(200), Some(file));
        canvas
            .draw("a", &[dot("two", "#00ff00")], &[], false, 3)
            .unwrap();
        assert_eq!(canvas.kept_picture(200), None);
    }
}

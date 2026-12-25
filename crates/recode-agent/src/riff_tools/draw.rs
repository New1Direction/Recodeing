//! `make_chart`, `make_diagram` and `make_scene`: from a description to a file.

use super::{Channels, Done, RiffTool, Stop, blocking_work, failed, parse};
use crate::*;
use recode_core::CallFacts;
use recode_studio::{chart, diagram, scene};
use serde::Deserialize;
use serde_json::{Map, json};

const MAX_CSV_BYTES: usize = 4 * 1024 * 1024;
/// A layer larger than this makes a page slow to open on a phone.
const HEAVY_LAYER_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    out: String,
    #[serde(default)]
    spec: Option<Value>,
    #[serde(default)]
    set: Map<String, Value>,
}

/// A drawing ready to be written, and what to say about it.
struct Drawing {
    text: String,
    about: String,
    warnings: Vec<String>,
    data: Value,
    /// Width and height of a drawing, to picture it for the model.
    size: Option<(f64, f64)>,
    stops: Vec<f64>,
    images: Vec<String>,
}

impl Agent {
    pub(super) async fn draw(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Done {
        let input: Input = parse(&call.input)?;
        let endings: &[&str] = match tool.name {
            "make_scene" => &["html"],
            _ => &["svg", "html"],
        };
        let path = self.output_file(&input.out, endings)?;
        let spec = self.full_spec(&path, input.spec, &input.set)?;
        let interactive = path.extension().is_some_and(|ending| ending == "html");

        let mut facts = CallFacts {
            writes: vec![path.clone()],
            ..CallFacts::default()
        };
        // The file a chart reads its values from.
        let csv = spec.pointer("/data/csv").and_then(Value::as_str);
        let csv = match csv {
            Some(named) => Some(
                recode_tools::project_file(&self.root, named)
                    .map_err(|error| Stop::Input(format!("`data.csv`: {error}")))?,
            ),
            None => None,
        };
        facts.reads.extend(csv.clone());
        self.allow(tool, call, &facts, channels, ask, cancel)
            .await?;

        let rows = match &csv {
            Some(csv) => Some(self.read_text(csv, MAX_CSV_BYTES).await?),
            None => None,
        };
        let (name, wanted) = (tool.name, spec.clone());
        let mut drawing = blocking_work(move || match name {
            "make_chart" => draw_chart(&wanted, rows.as_deref(), interactive),
            "make_diagram" => draw_diagram(&wanted, interactive),
            _ => draw_scene(&wanted),
        })
        .await?
        .map_err(Stop::Input)?;

        if tool.name == "make_diagram" {
            self.check_refs(&spec, &mut drawing.warnings);
        }
        self.check_layers(&path, &drawing.images, &mut drawing.warnings);
        let bytes = drawing.text.len();
        self.write_made(vec![(path.clone(), drawing.text.into_bytes())])
            .await?;
        if let Some(engine) = self.riffs() {
            if let Ok(mut drawn) = engine.drawn.lock() {
                drawn.insert(path.clone(), spec);
            }
            if let (Ok(mut stops), false) = (engine.stops.lock(), drawing.stops.is_empty()) {
                stops.insert(path.clone(), drawing.stops);
            }
        }
        let mut text = format!(
            "Wrote {} ({} KiB). {}",
            self.shown(&path),
            bytes.div_ceil(1024),
            drawing.about
        );
        for warning in &drawing.warnings {
            text.push_str("\n- ");
            text.push_str(warning);
        }
        let mut data = drawing.data;
        if let Some(data) = data.as_object_mut() {
            data.insert("bytes".into(), json!(bytes));
            data.insert("warnings".into(), json!(drawing.warnings.len()));
        }
        let picture = match drawing.size {
            Some((width, height)) => self.preview(&path, width, height).await,
            None => None,
        };
        if picture.is_some() {
            text.push_str("\nThis is how it looks:");
        }
        let mut output = ToolOutput::ok(text).with_data(data);
        output.parts.extend(picture);
        Ok(output)
    }

    /// The description to draw: the one given, or the last one for this file with changes.
    fn full_spec(
        &self,
        path: &Path,
        given: Option<Value>,
        set: &Map<String, Value>,
    ) -> Result<Value, Stop> {
        let mut spec = match given {
            Some(spec) => spec,
            None => self
                .riffs()
                .and_then(|engine| engine.drawn.lock().ok()?.get(path).cloned())
                .ok_or_else(|| {
                    Stop::Input(format!(
                        "send the whole `spec`: `{}` was not made in this conversation",
                        self.shown(path)
                    ))
                })?,
        };
        for (pointer, value) in set {
            set_at(&mut spec, pointer, value.clone()).map_err(Stop::Input)?;
        }
        Ok(spec)
    }

    /// Boxes and arrows say where they come from; a place that does not exist is a mistake.
    fn check_refs(&self, spec: &Value, warnings: &mut Vec<String>) {
        let items = |key: &str| spec[key].as_array().cloned().unwrap_or_default();
        let nodes = items("nodes");
        let mut without = Vec::new();
        for item in nodes.iter().chain(&items("edges")) {
            let Some(place) = item["ref"].as_str().filter(|place| !place.is_empty()) else {
                if let Some(label) = item["label"].as_str().filter(|_| item["id"].is_string()) {
                    without.push(label.to_string());
                }
                continue;
            };
            let (file, line) = match place.rsplit_once(':') {
                Some((file, line)) if line.chars().all(|c| c.is_ascii_digit()) => {
                    (file, line.parse::<usize>().ok())
                }
                _ => (place, None),
            };
            let lines = recode_tools::project_file(&self.root, file)
                .ok()
                .filter(|path| !self.guarded.is_guarded(path))
                .and_then(|path| recode_tools::read_bytes(&self.root, &path, MAX_CSV_BYTES).ok())
                .map(|bytes| bytes.iter().filter(|b| **b == b'\n').count() + 1);
            match lines {
                None => warnings.push(format!("`ref` {place}: there is no such file")),
                Some(last) if line.is_some_and(|line| line == 0 || line > last) => {
                    warnings.push(format!("`ref` {place}: the file has {last} lines"));
                }
                Some(_) => {}
            }
        }
        if !without.is_empty() && without.len() < nodes.len() {
            warnings.push(format!("no `ref` for: {}", without.join(", ")));
        }
    }

    fn check_layers(&self, page: &Path, images: &[String], warnings: &mut Vec<String>) {
        let folder = page.parent().unwrap_or(&self.root);
        for image in images {
            if image.starts_with("data:") {
                continue;
            }
            match std::fs::metadata(folder.join(image)) {
                Err(_) => warnings.push(format!(
                    "`{image}` does not exist yet (looked next to the page)"
                )),
                Ok(meta) if meta.len() > HEAVY_LAYER_BYTES => warnings.push(format!(
                    "`{image}` is {:.1} MB; keep layers under 2 MB",
                    meta.len() as f64 / 1e6
                )),
                Ok(_) => {}
            }
        }
    }
}

/// Sets, adds or (with `null`) removes the value at a JSON pointer.
fn set_at(spec: &mut Value, pointer: &str, value: Value) -> Result<(), String> {
    let (parent, key) = pointer
        .rsplit_once('/')
        .ok_or_else(|| format!("`{pointer}` is not a JSON pointer such as `/title`"))?;
    let key = key.replace("~1", "/").replace("~0", "~");
    let missing = || format!("`{pointer}`: there is nothing at `{parent}`");
    match spec.pointer_mut(parent).ok_or_else(missing)? {
        Value::Object(map) if value.is_null() => {
            map.remove(&key);
        }
        Value::Object(map) => {
            map.insert(key, value);
        }
        Value::Array(list) => {
            let at: usize = if key == "-" {
                list.len()
            } else {
                key.parse().map_err(|_| missing())?
            };
            if at > list.len() || (at == list.len() && value.is_null()) {
                return Err(format!("`{pointer}`: the list has {} items", list.len()));
            }
            if value.is_null() {
                list.remove(at);
            } else if at == list.len() {
                list.push(value);
            } else {
                list[at] = value;
            }
        }
        _ => return Err(missing()),
    }
    Ok(())
}

fn draw_chart(spec: &Value, csv: Option<&str>, interactive: bool) -> Result<Drawing, String> {
    let mut spec: chart::ChartSpec =
        serde_json::from_value(spec.clone()).map_err(|error| error.to_string())?;
    if let Some(csv) = csv {
        spec.fill_from_csv(csv).map_err(|error| error.to_string())?;
    }
    let (text, made) = if interactive {
        chart::render_html(&spec).map_err(|error| error.to_string())?
    } else {
        let made = chart::render(&spec).map_err(|error| error.to_string())?;
        (made.svg.clone(), made)
    };
    Ok(Drawing {
        text,
        about: format!(
            "{} values drawn and read back from the drawing; largest difference {:.3}% of the axis. {}",
            made.marks.len(),
            made.readback_error * 100.0,
            made.description
        ),
        warnings: made.warnings,
        data: json!({"marks": made.marks.len(), "readback_error": made.readback_error}),
        // The page adds a table under the chart, which a picture of the chart does not need.
        size: Some((spec.width, spec.height)),
        stops: Vec::new(),
        images: Vec::new(),
    })
}

fn draw_diagram(spec: &Value, interactive: bool) -> Result<Drawing, String> {
    let spec: diagram::DiagramSpec =
        serde_json::from_value(spec.clone()).map_err(|error| error.to_string())?;
    let (text, made) = if interactive {
        diagram::render_html(&spec).map_err(|error| error.to_string())?
    } else {
        let made = diagram::render(&spec).map_err(|error| error.to_string())?;
        (made.svg.clone(), made)
    };
    Ok(Drawing {
        text,
        about: format!(
            "{} boxes, {} arrows, {} crossings, {:.0} x {:.0}.",
            spec.nodes.len(),
            spec.edges.len(),
            made.crossings,
            made.width,
            made.height
        ),
        warnings: made.warnings,
        data: json!({"nodes": spec.nodes.len(), "edges": spec.edges.len(), "crossings": made.crossings}),
        size: Some((made.width, made.height)),
        stops: Vec::new(),
        images: Vec::new(),
    })
}

fn draw_scene(spec: &Value) -> Result<Drawing, String> {
    let spec: scene::SceneSpec =
        serde_json::from_value(spec.clone()).map_err(|error| error.to_string())?;
    let made = scene::render(&spec).map_err(|error| error.to_string())?;
    Ok(Drawing {
        text: made.html,
        about: format!(
            "{} scenes, {} pictures and fonts. Look at it with check_page and \"stops\": \"auto\".",
            spec.scenes.len(),
            made.images.len()
        ),
        warnings: made.warnings,
        data: json!({"scenes": spec.scenes.len(), "images": made.images.len()}),
        size: None,
        stops: made.stops,
        images: made.images,
    })
}

/// Kept here so that the message is the same for every tool that reads a list of files.
pub(super) fn too_many(what: &str, count: usize, most: usize) -> Stop {
    failed(format!("{count} {what}; at most {most} at once"))
}

#[cfg(test)]
mod tests {
    use super::set_at;
    use serde_json::json;

    #[test]
    fn one_value_changes_and_the_rest_stays() {
        let mut spec = json!({"title": "a", "nodes": [{"id": 1}, {"id": 2}]});
        set_at(&mut spec, "/title", json!("b")).unwrap();
        set_at(&mut spec, "/nodes/1/id", json!(3)).unwrap();
        set_at(&mut spec, "/nodes/-", json!({"id": 4})).unwrap();
        set_at(&mut spec, "/nodes/0", json!(null)).unwrap();
        assert_eq!(spec, json!({"title": "b", "nodes": [{"id": 3}, {"id": 4}]}));
        assert!(set_at(&mut spec, "title", json!(1)).is_err());
        assert!(set_at(&mut spec, "/nodes/7", json!(1)).is_err());
        assert!(set_at(&mut spec, "/none/x", json!(1)).is_err());
    }
}

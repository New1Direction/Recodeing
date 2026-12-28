//! `check_page`: open a page, look at it, measure it.

use super::{Channels, Done, RiffTool, Stop, failed, parse};
use crate::*;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::future::BoxFuture;
use recode_core::{CallFacts, ImageSource};
use recode_studio::audit::{self, Finding, Level, Measures, Pixels};
use recode_tools::browser::{Browser, find_headless_browser};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

const MAX_STOPS: usize = 9;
/// Past this a page is pictured in part, and the result says so.
const MAX_TALL: f64 = 9_000.0;
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
/// A page that is still loading then is measured as it is.
const LONGEST_LOAD: Duration = Duration::from_secs(3);

struct View {
    name: &'static str,
    width: u32,
    height: u32,
    narrow: bool,
    /// How much smaller the pictures are than the page, to keep them cheap to look at.
    shrink: f64,
}

const VIEWS: [View; 2] = [
    View {
        name: "desktop",
        width: 1440,
        height: 900,
        narrow: false,
        shrink: 0.75,
    },
    View {
        name: "phone",
        width: 390,
        height: 844,
        narrow: true,
        shrink: 1.0,
    },
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(alias = "path", alias = "file", alias = "url", alias = "target")]
    page: String,
    #[serde(default)]
    views: Vec<String>,
    #[serde(default)]
    stops: Option<Stops>,
    #[serde(default = "yes")]
    pictures: bool,
    #[serde(default)]
    wait_ms: u64,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stops {
    At(Vec<f64>),
    Named(String),
}

struct Picture {
    label: String,
    jpeg: String,
}

#[derive(Default)]
struct Look {
    findings: Vec<Finding>,
    pictures: Vec<Picture>,
    errors: Vec<String>,
    notes: Vec<String>,
}

/// What to look at in one view.
struct Asked<'a> {
    project: &'a Path,
    /// Where the browser has its profile.
    profiles: &'a Path,
    address: &'a str,
    stops: &'a [f64],
    /// The page takes `?p=`, as pages from `make_scene` do.
    held: bool,
    pictures: bool,
    wait: Duration,
    drawing: bool,
}

impl Agent {
    pub(super) async fn check_page(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Done {
        let input: Input = parse(&call.input)?;
        let (address, file, shown) =
            verify_ui::resolve_target(&self.root, Some(&input.page)).map_err(Stop::Input)?;
        let views: Vec<&View> = if input.views.is_empty() {
            VIEWS.iter().collect()
        } else {
            input
                .views
                .iter()
                .map(|name| {
                    VIEWS
                        .iter()
                        .find(|view| view.name == name)
                        .ok_or_else(|| Stop::Input(format!("`{name}` is not `desktop` or `phone`")))
                })
                .collect::<Result<_, _>>()?
        };
        let mut facts = CallFacts::default();
        match &file {
            Some(file) => facts.reads.push(file.clone()),
            None => facts.urls.push(address.clone()),
        }
        self.allow(tool, call, &facts, channels, ask, cancel)
            .await?;

        let known = self
            .riffs()
            .and_then(|engine| engine.stops.lock().ok()?.get(file.as_deref()?).cloned());
        let (stops, held) = match input.stops {
            None => (Vec::new(), known.is_some()),
            Some(Stops::At(stops)) => (stops, known.is_some()),
            Some(Stops::Named(name)) if name == "auto" => match known {
                Some(stops) => (stops, true),
                // Made earlier or by hand: even steps through the page.
                None => ((0..8).map(|at| f64::from(at) / 7.0).collect(), false),
            },
            Some(Stops::Named(name)) => {
                return Err(Stop::Input(format!(
                    "`stops` is a list or \"auto\", not `{name}`"
                )));
            }
        };
        if stops.len() > MAX_STOPS || stops.iter().any(|stop| !(0.0..=1.0).contains(stop)) {
            return Err(Stop::Input(format!(
                "`stops` is up to {MAX_STOPS} numbers from 0 to 1"
            )));
        }
        let Some(bin) = find_headless_browser(&self.root) else {
            return self.check_source(file.as_deref(), &shown).await;
        };
        let profiles = self.browser_profiles().map_err(failed)?;
        let asked = Asked {
            project: &self.root,
            profiles: &profiles,
            address: &address,
            stops: &stops,
            held,
            pictures: input.pictures,
            wait: Duration::from_millis(input.wait_ms.min(5_000)),
            drawing: file
                .as_deref()
                .and_then(Path::extension)
                .is_some_and(|ending| ending.eq_ignore_ascii_case("svg")),
        };
        // Each view has its own browser, so they do not wait for each other.
        let mut work: Vec<BoxFuture<'_, Result<Look, String>>> = Vec::new();
        for view in &views {
            work.push(Box::pin(look(&bin, view, &asked)));
        }
        let looks = futures_util::future::join_all(work);
        let looks = match cancel {
            Some(cancel) => tokio::select! {
                looks = looks => looks,
                () = cancel.cancelled() => {
                    return Err(Stop::Turn(AgentError::Stop("the turn was interrupted while a page was checked".into())));
                }
            },
            None => looks.await,
        };
        let mut all = Look::default();
        let mut by_view = Vec::new();
        for (view, look) in views.iter().zip(looks) {
            let look = look.map_err(|error| failed(format!("{} view: {error}", view.name)))?;
            by_view.push((view.name.to_string(), look.findings));
            all.pictures.extend(look.pictures);
            for error in look.errors {
                if !all.errors.contains(&error) {
                    all.errors.push(error);
                }
            }
            all.notes.extend(look.notes);
        }
        all.findings = audit::merge(by_view);
        self.report_page(&shown, all)
    }

    fn report_page(&self, shown: &str, look: Look) -> Done {
        let count = |level| {
            look.findings
                .iter()
                .filter(|finding| finding.level == level)
                .count()
        };
        let (errors, warnings, taste) = (
            count(Level::Error) + look.errors.len(),
            count(Level::Warning),
            count(Level::Taste),
        );
        let mut text =
            format!("{shown}: {errors} errors, {warnings} warnings, {taste} matters of taste.\n");
        for error in &look.errors {
            text.push_str(&format!("- error, script: {error}\n"));
        }
        text.push_str(&listed(&look.findings));
        for note in &look.notes {
            text.push_str(&format!("({note})\n"));
        }
        let sees = self.provider.caps(&self.model).vision;
        if !look.pictures.is_empty() && !sees {
            text.push_str("Pictures were left out: this model cannot see them.\n");
        }
        let data = json!({
            "errors": errors, "warnings": warnings, "taste": taste,
            "pictures": if sees { look.pictures.len() } else { 0 },
        });
        let mut output = ToolOutput::ok(text).with_data(data);
        if sees {
            for picture in look.pictures {
                output.parts.push(Part::Text {
                    text: picture.label,
                });
                output.parts.push(Part::Image {
                    source: ImageSource::Base64 {
                        media_type: "image/jpeg".into(),
                        data: picture.jpeg,
                    },
                });
            }
        }
        Ok(output)
    }

    /// Without a browser: what the source alone shows.
    async fn check_source(&self, file: Option<&Path>, shown: &str) -> Done {
        let Some(file) = file else {
            return Err(failed(
                "no Chrome, Chromium or Edge was found, so a running address cannot be checked. Install one, or name it in RECODE_CHROME_BIN.",
            ));
        };
        let findings = audit::from_source(&self.read_text(file, MAX_PAGE_BYTES).await?);
        let text = format!(
            "{shown}: no Chrome, Chromium or Edge was found (RECODE_CHROME_BIN can name one), so only the source was read. Layout, contrast and pictures were NOT checked; say so to the person.\n{}",
            listed(&findings)
        );
        Ok(ToolOutput::ok(text).with_data(json!({"browser": false, "findings": findings.len()})))
    }
}

fn listed(findings: &[Finding]) -> String {
    let mut out = String::new();
    for finding in findings {
        let level = match finding.level {
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Taste => "taste",
        };
        out.push_str(&format!(
            "- {level}, {} [{}]: {}\n",
            finding.rule,
            finding.views.join(", "),
            finding.text
        ));
    }
    out
}

async fn look(bin: &Path, view: &View, asked: &Asked<'_>) -> Result<Look, String> {
    let size = (view.width, view.height);
    let browser = &mut Browser::open(bin, asked.project, asked.profiles, size).await?;
    let mut out = Look::default();
    browser.set_view(size, view.narrow, 1.0).await?;
    // Pages that show things only once scrolled to them get the chance to.
    browser.go(asked.address, LONGEST_LOAD).await?;
    browser.wait(asked.wait).await;
    if asked.drawing {
        let broken = browser
            .eval_js("document.querySelector('parsererror')?.textContent.slice(0, 200) || ''")
            .await?;
        if let Some(text) = broken.as_str().filter(|text| !text.is_empty()) {
            out.errors.push(format!("the SVG cannot be read: {text}"));
        }
        out.notes
            .push("a drawing: only that it opens was checked".into());
        if asked.pictures {
            let jpeg = picture(browser, view, 0.0, f64::from(view.height), 1.0).await?;
            out.pictures.push(Picture {
                label: format!("{}:", view.name),
                jpeg,
            });
        }
        out.errors.append(&mut browser.errors);
        return Ok(out);
    }
    const SCROLL: &str = "(async () => { const step = innerHeight * 0.8; const end = Math.min(document.documentElement.scrollHeight, 40000); for (let y = 0; y < end; y += step) { scrollTo(0, y); await new Promise((go) => setTimeout(go, 40)); } scrollTo(0, 0); await new Promise((go) => setTimeout(go, 250)); return document.documentElement.scrollHeight; })()";
    let tall = browser.eval_js(SCROLL).await?.as_f64().unwrap_or(0.0);
    let riding = ride(browser, view).await?;
    if asked.pictures {
        out.pictures = pictures(browser, view, asked, tall, &mut out.notes).await?;
    }
    if asked.held {
        // Scenes are measured in their still form, where every text is on the page at once.
        let address = with_query(asked.address, "motion=off");
        browser.go(&address, LONGEST_LOAD).await?;
    }
    let raw = browser.eval_js(audit::MEASURE).await?;
    let measures: Measures = serde_json::from_str(raw.as_str().unwrap_or_default())
        .map_err(|error| format!("the page could not be measured: {error}"))?;
    let mut pixels: Option<Pixels> = None;
    if measures.over_pictures > 0 {
        browser.eval_js(audit::HIDE).await?;
        let height = tall_enough(browser).await.min(MAX_TALL);
        let shot = browser
            .call(
                "Page.captureScreenshot",
                json!({"format": "png", "captureBeyondViewport": true,
                       "clip": {"x": 0, "y": 0, "width": view.width, "height": height, "scale": 1}}),
            )
            .await?;
        let png = shot["data"].as_str().unwrap_or_default();
        let found = browser.eval_js(&audit::pixels(png)).await;
        pixels = found
            .ok()
            .and_then(|found| serde_json::from_str(found.as_str()?).ok());
        if pixels.is_none() {
            out.notes.push(format!(
                "{}: contrast over pictures could not be read",
                view.name
            ));
        }
    }
    out.findings = audit::judge(&measures, pixels.as_ref(), view.narrow);
    out.findings.extend(riding);
    out.errors.append(&mut browser.errors);
    Ok(out)
}

/// For a page whose picture stays put while people scroll: whether the words hold up all the way.
async fn ride(browser: &mut Browser, view: &View) -> Result<Vec<Finding>, String> {
    let pinned = browser.eval_js(audit::ride::PINNED).await?;
    let pinned = pinned.as_str().unwrap_or_default();
    let Some(total) = audit::ride::points(pinned) else {
        return Ok(Vec::new());
    };
    let mut points: Vec<audit::ride::Point> = Vec::new();
    for from in (0..total).step_by(audit::ride::PART) {
        let part = browser.eval_js(&audit::ride::part(from, total)).await?;
        let mut part = serde_json::from_str(part.as_str().unwrap_or_default())
            .map_err(|error| format!("the ride down the page could not be read: {error}"))?;
        points.append(&mut part);
    }
    let (screens, _): (f64, bool) = serde_json::from_str(pinned).unwrap_or_default();
    Ok(audit::ride::judge(
        &points,
        screens,
        f64::from(view.width),
        f64::from(view.height),
    ))
}

async fn tall_enough(browser: &mut Browser) -> f64 {
    browser
        .eval_js("document.documentElement.scrollHeight")
        .await
        .ok()
        .and_then(|height| height.as_f64())
        .unwrap_or(0.0)
}

fn with_query(address: &str, query: &str) -> String {
    let (page, part) = address
        .split_once('#')
        .map_or((address, ""), |(a, b)| (a, b));
    let join = if page.contains('?') { '&' } else { '?' };
    let part = if part.is_empty() {
        String::new()
    } else {
        format!("#{part}")
    };
    format!("{page}{join}{query}{part}")
}

async fn pictures(
    browser: &mut Browser,
    view: &View,
    asked: &Asked<'_>,
    tall: f64,
    notes: &mut Vec<String>,
) -> Result<Vec<Picture>, String> {
    let mut out = Vec::new();
    let height = f64::from(view.height);
    // Several stops are for comparing, so each picture can be smaller.
    let shrink = if asked.stops.len() > 3 {
        view.shrink * 0.8
    } else {
        view.shrink
    };
    for stop in asked.stops {
        if asked.held {
            let address = with_query(asked.address, &format!("p={stop}"));
            browser.go(&address, LONGEST_LOAD).await?;
            for _ in 0..30 {
                let ready = browser
                    .eval_js("document.documentElement.dataset.ready")
                    .await?;
                if ready.as_str() == Some("true") {
                    break;
                }
                browser.wait(Duration::from_millis(50)).await;
            }
        } else {
            browser.eval_js(&format!(
                "(async () => {{ scrollTo(0, {stop} * (document.documentElement.scrollHeight - innerHeight)); await new Promise((go) => setTimeout(go, 500)); }})()"
            ))
            .await?;
        }
        let top = browser.eval_js("scrollY").await?.as_f64().unwrap_or(0.0);
        out.push(Picture {
            label: format!("{} at {stop:.2}:", view.name),
            jpeg: picture(browser, view, top, height, shrink).await?,
        });
    }
    if asked.stops.is_empty() {
        out.push(Picture {
            label: format!("{}, top:", view.name),
            jpeg: picture(browser, view, 0.0, height, shrink).await?,
        });
        if tall > height * 1.15 {
            let part = tall.min(MAX_TALL);
            if part < tall {
                notes.push(format!(
                    "{}: the page is {tall:.0} px tall; the picture shows the first {part:.0}",
                    view.name
                ));
            }
            // Wide enough to see the layout, small enough to be worth sending.
            let small = (1_500.0 / part).min(shrink);
            out.push(Picture {
                label: format!("{}, whole page at {:.0}%:", view.name, small * 100.0),
                jpeg: picture(browser, view, 0.0, part, small).await?,
            });
        }
    }
    Ok(out)
}

async fn picture(
    browser: &mut Browser,
    view: &View,
    top: f64,
    height: f64,
    scale: f64,
) -> Result<String, String> {
    let shot = browser
        .call(
            "Page.captureScreenshot",
            json!({"format": "jpeg", "quality": 82, "captureBeyondViewport": height > f64::from(view.height),
                   "clip": {"x": 0, "y": top, "width": view.width, "height": height, "scale": scale}}),
        )
        .await?;
    let data = shot["data"]
        .as_str()
        .ok_or("the browser returned no picture")?;
    // Never pass on something that is not a picture.
    let bytes = BASE64.decode(data).map_err(|error| error.to_string())?;
    recode_tools::detect_valid_image(&bytes).ok_or("the browser's picture could not be read")?;
    Ok(data.to_string())
}

#[cfg(test)]
mod tests {
    use super::with_query;

    #[test]
    fn a_query_goes_before_the_fragment() {
        assert_eq!(
            with_query("file:///a.html", "p=0.5"),
            "file:///a.html?p=0.5"
        );
        assert_eq!(
            with_query("http://localhost:1/?a=1#b", "p=0"),
            "http://localhost:1/?a=1&p=0#b"
        );
    }
}

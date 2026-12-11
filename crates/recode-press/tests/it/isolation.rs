//! A pressing's page can load nothing from another pressing. Only a browser enforces a content
//! security policy, so this runs one: headless Chrome loads page A, which asks for pressing B's
//! script, style sheet, image and font, and for its own four as a control.
//!
//! Chrome is found from `CHROME_BIN`, then the usual install places. Without it the test fails
//! and says so; `RECODE_TEST_NO_BROWSER=1` skips it out loud.

use crate::publish::{file, first};
use crate::serve::{Server, start};
use recode_press::csp;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// A 1x1 PNG.
const PIXEL: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
const FONT: &[u8] = include_bytes!("../../../recode-server/ui/space-grotesk.woff2");

/// The four kinds of file, each published under the same names by both pressings.
fn assets() -> Vec<recode_press::NewFile> {
    vec![
        file(
            "asset.js",
            "window.loadedScripts = (window.loadedScripts || 0) + 1;",
        ),
        file("asset.css", "body { margin: 0 }"),
        file("pixel.png", PIXEL),
        file("font.woff2", FONT),
    ]
}

/// Page A. It records, for its own files and for `other`'s, whether each loaded, and every
/// policy violation, then writes them as JSON into `#result`.
fn probe_page(other: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8">
<script>
  window.seen = {{ violations: [] }};
  document.addEventListener('securitypolicyviolation', (e) => {{
    seen.violations.push(e.effectiveDirective + ' ' + e.blockedURI);
  }});
  function mark(name, outcome) {{ seen[name] = outcome; }}
</script>
<script src="asset.js" onload="mark('own_script','loaded')" onerror="mark('own_script','blocked')"></script>
<script src="{other}asset.js" onload="mark('other_script','loaded')" onerror="mark('other_script','blocked')"></script>
<link rel="stylesheet" href="asset.css" onload="mark('own_style','loaded')" onerror="mark('own_style','blocked')">
<link rel="stylesheet" href="{other}asset.css" onload="mark('other_style','loaded')" onerror="mark('other_style','blocked')">
<style>
  @font-face {{ font-family: own; src: url(font.woff2) format('woff2'); }}
  @font-face {{ font-family: other; src: url({other}font.woff2) format('woff2'); }}
</style>
</head><body>
<img src="pixel.png" onload="mark('own_image','loaded')" onerror="mark('own_image','blocked')">
<img src="{other}pixel.png" onload="mark('other_image','loaded')" onerror="mark('other_image','blocked')">
<pre id="result">pending</pre>
<script>
  const font = (family, name) => document.fonts.load('16px ' + family).then(
    (faces) => mark(name, faces.length > 0 ? 'loaded' : 'blocked'),
    () => mark(name, 'blocked'));
  const fonts = Promise.all([font('own', 'own_font'), font('other', 'other_font')]);
  window.addEventListener('load', () => fonts.then(() => {{
    document.getElementById('result').textContent = JSON.stringify(seen);
  }}));
</script>
</body></html>"#
    )
}

fn chrome() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("CHROME_BIN").filter(|b| !b.is_empty()) {
        return Some(PathBuf::from(bin));
    }
    let installed = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
    if let Some(found) = installed.iter().map(PathBuf::from).find(|p| p.exists()) {
        return Some(found);
    }
    let path = std::env::var_os("PATH")?;
    [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ]
    .iter()
    .flat_map(|name| std::env::split_paths(&path).map(move |dir| dir.join(name)))
    .find(|p| p.exists())
}

/// Load `url` in headless Chrome and return the text of `#result`.
fn load_in_chrome(chrome: &Path, url: &str) -> String {
    let profile = TempDir::new().unwrap();
    let mut command = Command::new(chrome);
    command.args([
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--virtual-time-budget=10000",
    ]);
    command.arg(format!("--user-data-dir={}", profile.path().display()));
    // Chrome's own process sandbox needs user namespaces, which Ubuntu 24.04 restricts. It is not
    // what this test is about: the page's sandbox comes from its policy, which Chrome still keeps.
    if cfg!(target_os = "linux") {
        command.arg("--no-sandbox");
    }
    let output = command.arg("--dump-dom").arg(url).output().unwrap();
    let dom = String::from_utf8_lossy(&output.stdout);
    let start = dom
        .find("<pre id=\"result\">")
        .map(|at| at + "<pre id=\"result\">".len());
    let text = start.and_then(|at| dom[at..].split("</pre>").next());
    match text {
        Some(text) => text
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">"),
        None => panic!(
            "Chrome printed no result. stdout: {dom}\nstderr: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

fn publish(server: &Server, title: &str, mut files: Vec<recode_press::NewFile>) -> String {
    files.extend(assets());
    let request = first(title, files);
    server.press().publish(request).unwrap().id.to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_cannot_load_another_pressings_script_style_image_or_font() {
    let Some(chrome) = chrome() else {
        if std::env::var("RECODE_TEST_NO_BROWSER").as_deref() == Ok("1") {
            eprintln!("skipped: RECODE_TEST_NO_BROWSER=1 and no Chrome to run the page in");
            return;
        }
        panic!(
            "this test needs Chrome: set CHROME_BIN, install Google Chrome, \
             or set RECODE_TEST_NO_BROWSER=1 to skip it"
        );
    };
    let data = TempDir::new().unwrap();
    let server = start(data.path()).await;
    let b = publish(
        &server,
        "B",
        vec![file("index.html", "<!DOCTYPE html><p>B")],
    );
    let other = format!("/p/{b}/v/1/");
    let a = publish(&server, "A", vec![file("index.html", probe_page(&other))]);

    // B's files are there to be had: whatever stops page A is the policy, not a missing file.
    for name in ["asset.js", "asset.css", "pixel.png", "font.woff2"] {
        let reply = reqwest::get(server.url(&format!("{other}{name}")))
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "{name}");
    }

    let url = server.url(&format!("/p/{a}/v/1/"));
    let result = tokio::task::spawn_blocking(move || load_in_chrome(&chrome, &url))
        .await
        .unwrap();
    let seen: Value = serde_json::from_str(&result).unwrap_or_else(|e| panic!("{e}: {result}"));

    for kind in ["script", "style", "image", "font"] {
        assert_eq!(seen[format!("own_{kind}")], "loaded", "own {kind}: {seen}");
        assert_eq!(
            seen[format!("other_{kind}")],
            "blocked",
            "B's {kind}: {seen}"
        );
    }
    let violations: Vec<&str> = seen["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for (directive, name) in [
        ("script-src-elem", "asset.js"),
        ("style-src-elem", "asset.css"),
        ("img-src", "pixel.png"),
        ("font-src", "font.woff2"),
    ] {
        let blocked = server.url(&format!("{other}{name}"));
        assert!(
            violations.contains(&format!("{directive} {blocked}").as_str()),
            "no {directive} violation for {blocked}: {violations:?}"
        );
    }
}

#[test]
fn the_contract_states_the_policy_the_server_sends() {
    let spec = include_str!("../../../../spec/recode-pressing-v1.md");
    let block = spec
        .split("Every file is served with this `Content-Security-Policy`:\n\n```\n")
        .nth(1)
        .and_then(|rest| rest.split("\n```").next())
        .expect("the contract's policy block");
    let mut sent = csp::content_policy("<own files>");
    for (hosts, name) in [
        (csp::SCRIPT_HOSTS, "<script hosts>"),
        (csp::STYLE_HOSTS, "<style hosts>"),
        (csp::FONT_HOSTS, "<font hosts>"),
    ] {
        sent = sent.replacen(&hosts.join(" "), name, 1);
    }
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(words(block), words(&sent));
}

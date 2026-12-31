//! The page's own files, built into the binary or read from the live UI folder.

use crate::{Shared, apply_security_headers, host_matches, live_ui, page_script, status_response};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use recode_core::Coded;
use std::path::Path;
use std::sync::Arc;

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";

/// The handler of a page file built into the binary, named by its path under `ui/` so live UI can
/// read the same file from disk instead.
macro_rules! page_file {
    ($file:literal, $content_type:expr) => {
        |State(state): State<Arc<Shared>>, headers: HeaderMap| async move {
            static FILE: CachedAsset =
                CachedAsset::new($file, include_bytes!(concat!("../ui/", $file)));
            asset_cached(&headers, &state, $content_type, &FILE)
        }
    };
}

/// The page's main script, joined from its parts.
pub(crate) static SCRIPT: CachedAsset =
    CachedAsset::new(page_script::NAME, page_script::WHOLE.as_bytes());

async fn script(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    asset_cached(&headers, &state, JS, &SCRIPT)
}

/// Where each page file is served, and as what.
pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/", get(page_file!("index.html", HTML)))
        .route("/dashboard.css", get(page_file!("dashboard.css", CSS)))
        .route("/dashboard.js", get(script))
        .route("/dollars.js", get(page_file!("dollars.js", JS)))
        .route("/history.js", get(page_file!("history.js", JS)))
        .route("/history.css", get(page_file!("history.css", CSS)))
        .route("/backdrop.js", get(page_file!("backdrop.js", JS)))
        .route("/wallpaper.js", get(page_file!("wallpaper.js", JS)))
        .route("/material.css", get(page_file!("material.css", CSS)))
        .route(
            "/material-schema.js",
            get(page_file!("material-schema.js", JS)),
        )
        .route(
            "/material-render.js",
            get(page_file!("material-render.js", JS)),
        )
        .route(
            "/material-studio.js",
            get(page_file!("material-studio.js", JS)),
        )
        .route(
            "/models-panel.css",
            get(page_file!("models-panel.css", CSS)),
        )
        .route("/dropdown.js", get(page_file!("dropdown.js", JS)))
        .route("/models-panel.js", get(page_file!("models-panel.js", JS)))
        .route("/commands.js", get(page_file!("commands.js", JS)))
        .route("/webmcp.js", get(page_file!("webmcp.js", JS)))
        .route("/field.js", get(page_file!("field.js", JS)))
        .route("/webgpu.js", get(page_file!("webgpu.js", JS)))
        .route("/browser_linux.js", get(page_file!("browser_linux.js", JS)))
        .route("/browser_os.js", get(page_file!("browser_os.js", JS)))
        .route(
            "/wasm/recode_wasm.js",
            get(page_file!("wasm/recode_wasm.js", JS)),
        )
        .route(
            "/wasm/recode_wasm_bg.wasm",
            get(page_file!("wasm/recode_wasm_bg.wasm", "application/wasm")),
        )
        .route(
            "/manifest.webmanifest",
            get(page_file!(
                "manifest.webmanifest",
                "application/manifest+json; charset=utf-8"
            )),
        )
        .route("/sw.js", get(page_file!("sw.js", JS)))
        .route("/orb.png", get(page_file!("orb.png", "image/png")))
        // Changes loads these when it opens, and the Board and a shared chat draw their changes with two of them.
        .route("/diff-view.js", get(page_file!("diff-view.js", JS)))
        .route("/diff-view.css", get(page_file!("diff-view.css", CSS)))
        .route("/changes-view.js", get(page_file!("changes-view.js", JS)))
        .route(
            "/changes-view.css",
            get(page_file!("changes-view.css", CSS)),
        )
        .route("/changes-tabs.js", get(page_file!("changes-tabs.js", JS)))
        .route("/librarian.js", get(page_file!("librarian.js", JS)))
        // The debugger loads these when it opens.
        .route("/debugger.js", get(page_file!("debugger.js", JS)))
        .route("/debugger-time.js", get(page_file!("debugger-time.js", JS)))
        .route(
            "/debugger-words.js",
            get(page_file!("debugger-words.js", JS)),
        )
        .route("/debugger-data.js", get(page_file!("debugger-data.js", JS)))
        .route("/debugger-dock.js", get(page_file!("debugger-dock.js", JS)))
        .route(
            "/debugger-lanes.js",
            get(page_file!("debugger-lanes.js", JS)),
        )
        .route("/debugger-list.js", get(page_file!("debugger-list.js", JS)))
        .route(
            "/debugger-parts.js",
            get(page_file!("debugger-parts.js", JS)),
        )
        .route("/debugger-step.js", get(page_file!("debugger-step.js", JS)))
        .route(
            "/debugger-context.js",
            get(page_file!("debugger-context.js", JS)),
        )
        .route(
            "/debugger-profile.js",
            get(page_file!("debugger-profile.js", JS)),
        )
        .route(
            "/debugger-problems.js",
            get(page_file!("debugger-problems.js", JS)),
        )
        .route(
            "/debugger-moment.js",
            get(page_file!("debugger-moment.js", JS)),
        )
        .route("/debugger-fork.js", get(page_file!("debugger-fork.js", JS)))
        .route(
            "/debugger-branches.js",
            get(page_file!("debugger-branches.js", JS)),
        )
        .route(
            "/debugger-branch.js",
            get(page_file!("debugger-branch.js", JS)),
        )
        .route(
            "/debugger-compare.js",
            get(page_file!("debugger-compare.js", JS)),
        )
        .route(
            "/debugger-bring.js",
            get(page_file!("debugger-bring.js", JS)),
        )
        .route("/debugger.css", get(page_file!("debugger.css", CSS)))
        .route(
            "/debugger-parts.css",
            get(page_file!("debugger-parts.css", CSS)),
        )
        .route(
            "/debugger-branches.css",
            get(page_file!("debugger-branches.css", CSS)),
        )
        // The page loads these four in every build. They do nothing until the labs features are on.
        .route("/walkaway.js", get(page_file!("walkaway.js", JS)))
        .route("/orb-fleet.js", get(page_file!("orb-fleet.js", JS)))
        .route("/multiplayer.js", get(page_file!("multiplayer.js", JS)))
        .route(
            "/cloud-multiplayer.css",
            get(page_file!("cloud-multiplayer.css", CSS)),
        )
        .route(
            "/space-grotesk.woff2",
            get(page_file!("space-grotesk.woff2", "font/woff2")),
        )
        .route("/favicon.ico", get(favicon))
}

pub(crate) struct CachedAsset {
    /// The file's path under `ui/`, which live UI reads from its folder instead of `raw`.
    path: &'static str,
    pub(crate) raw: &'static [u8],
    gz: std::sync::OnceLock<Vec<u8>>,
    etag: std::sync::OnceLock<String>,
}

impl CachedAsset {
    pub(crate) const fn new(path: &'static str, raw: &'static [u8]) -> Self {
        Self {
            path,
            raw,
            gz: std::sync::OnceLock::new(),
            etag: std::sync::OnceLock::new(),
        }
    }

    fn etag(&self) -> &str {
        self.etag
            .get_or_init(|| {
                use sha2::Digest;
                let digest = sha2::Sha256::digest(self.raw);
                format!("\"{}\"", &hex::encode(digest)[..16])
            })
            .as_str()
    }

    fn gzipped(&self) -> &[u8] {
        self.gz.get_or_init(|| {
            let mut encoder = flate2::write::GzEncoder::new(
                Vec::with_capacity(self.raw.len() / 3),
                flate2::Compression::default(),
            );
            if std::io::Write::write_all(&mut encoder, self.raw).is_err() {
                return Vec::new();
            }
            encoder.finish().unwrap_or_default()
        })
    }
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    for raw in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(val) = raw.to_str() else {
            continue;
        };
        for item in val.split(',') {
            let (enc, params) = item
                .split_once(';')
                .map_or((item.trim(), ""), |(e, p)| (e.trim(), p));
            if !enc.eq_ignore_ascii_case("gzip") {
                continue;
            }
            let disabled = params.split(';').any(|param| {
                let Some((k, v)) = param.trim().split_once('=') else {
                    return false;
                };
                k.trim().eq_ignore_ascii_case("q")
                    && v.trim().parse::<f32>().is_ok_and(|q| q <= 0.0)
            });
            if !disabled {
                return true;
            }
        }
    }
    false
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    for raw in headers.get_all(header::IF_NONE_MATCH) {
        let Ok(val) = raw.to_str() else {
            continue;
        };
        for candidate in val.split(',') {
            let tag = candidate.trim().trim_start_matches("W/");
            if tag == "*" || tag == etag {
                return true;
            }
        }
    }
    false
}

pub(crate) fn asset_cached(
    headers: &HeaderMap,
    state: &Shared,
    content_type: &'static str,
    asset: &'static CachedAsset,
) -> Response {
    if !host_matches(headers, state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(folder) = &state.config.ui_dir {
        return live_asset(state, folder, content_type, asset.path);
    }
    let etag = asset.etag();
    if if_none_match_matches(headers, etag) {
        let mut response = (
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (header::VARY, "Accept-Encoding")],
        )
            .into_response();
        apply_security_headers(&mut response, state);
        return response;
    }
    let use_gzip = accepts_gzip(headers);
    let gz = if use_gzip { asset.gzipped() } else { &[] };
    let mut response = if use_gzip && !gz.is_empty() && gz.len() < asset.raw.len() {
        (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CONTENT_ENCODING, "gzip"),
                (header::VARY, "Accept-Encoding"),
                (header::ETAG, etag),
            ],
            gz,
        )
            .into_response()
    } else {
        (
            [
                (header::CONTENT_TYPE, content_type),
                (header::VARY, "Accept-Encoding"),
                (header::ETAG, etag),
            ],
            asset.raw,
        )
            .into_response()
    };
    apply_security_headers(&mut response, state);
    response
}

/// A page file read fresh from the live UI folder. A file that cannot be read is an error the page
/// and the log show, never the built-in copy. Like every response, it is sent `no-store`.
fn live_asset(
    state: &Shared,
    folder: &Path,
    content_type: &'static str,
    name: &'static str,
) -> Response {
    let read = if name == page_script::NAME {
        page_script::read(folder)
    } else {
        live_ui::read(folder, name)
    };
    let mut response = match read {
        Ok(bytes) => ([(header::CONTENT_TYPE, content_type)], bytes).into_response(),
        Err(error) => {
            eprintln!("live UI: {error} ({})", error.code());
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                format!("Live UI: {error} ({})", error.code()),
            )
                .into_response()
        }
    };
    apply_security_headers(&mut response, state);
    response
}

async fn favicon(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !host_matches(&headers, &state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    status_response(&state, StatusCode::NO_CONTENT)
}

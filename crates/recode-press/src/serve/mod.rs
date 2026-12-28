//! `recode press serve`: one process per data folder that serves pressings on
//! `127.0.0.1:{port}`, sandboxed, plus the gallery and the API it uses.
//!
//! - Every request must name the host `127.0.0.1:{port}` exactly (421 otherwise), which stops
//!   DNS rebinding and any other name for this server.
//! - Page content (`/p/{id}/v/{n}/…`) needs no token: ids are 128 random bits, and each file is
//!   served under a `sandbox` policy without `allow-same-origin`, so a page runs in an opaque
//!   origin and cannot reach the API.
//! - The API needs the gallery token as a bearer token, and writes also need the exact origin.
//! - No response sets a cookie.

mod api;
mod content;

pub use content::{theme_of, with_theme};

use crate::instance::{self, ServerInfo};
use crate::{Press, PressError, now_ms};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

const PURGE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const LOCK_TRIES: u32 = 12;
const LOCK_RETRY: Duration = Duration::from_millis(25);
/// How often a running server checks that its data folder is still there.
const FOLDER_CHECK: Duration = Duration::from_secs(30);

/// The policy of the gallery's own files.
pub const GALLERY_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
     font-src 'self'; img-src 'self' data:; connect-src 'self'; frame-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'self' http://127.0.0.1:*";

#[derive(Clone)]
pub(crate) struct AppState {
    /// Serves every read and write.
    pub(crate) press: Arc<Press>,
    /// A second connection, only for `data_version`, which changes when any other connection
    /// commits: the server's own writes included.
    pub(crate) watch: Arc<Press>,
    pub(crate) token: Arc<str>,
    pub(crate) host: Arc<str>,
    pub(crate) origin: Arc<str>,
    pub(crate) stop: watch::Sender<bool>,
}

/// Serve the pressings of `data_dir` until stopped by `POST /api/stop`, SIGTERM or SIGINT, or
/// until its data folder is gone. Returns at once when another process already serves them.
pub async fn run(data_dir: PathBuf) -> Result<(), PressError> {
    run_checking_every(data_dir, FOLDER_CHECK).await
}

/// [`run`], checking every `every` that the data folder is still there.
pub async fn run_checking_every(data_dir: PathBuf, every: Duration) -> Result<(), PressError> {
    let press = Arc::new(Press::open(&data_dir)?);
    let paths = instance::paths(&data_dir);
    let Some(lock) = take_lock_patiently(&paths).await? else {
        match instance::saved_port(&paths.dir) {
            Some(port) => println!("Pressings is already running on port {port}"),
            None => println!("Pressings is already running"),
        }
        return Ok(());
    };
    let token = instance::gallery_token(&paths.dir)?;
    let listener = bind(instance::saved_port(&paths.dir)).await?;
    let port = listener.local_addr()?.port();
    instance::save_port(&paths.dir, port)?;
    instance::write_info(
        &paths.dir,
        &ServerInfo {
            port,
            pid: std::process::id(),
        },
    )?;
    let (stop, stopped) = watch::channel(false);
    let state = AppState {
        press: press.clone(),
        watch: Arc::new(Press::open(&data_dir)?),
        token: token.into(),
        host: format!("127.0.0.1:{port}").into(),
        origin: instance::local_origin(port).into(),
        stop,
    };
    let purger = tokio::spawn(purge_daily(press));
    let pid = std::process::id();
    let lost = folder_lost(paths.dir.clone(), pid, every);
    let served = axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown(stopped, lost))
        .await;
    purger.abort();
    // Only our own record: when the folder was replaced, the record there is a newer server's.
    let removed = if instance::record_names(&paths.dir, pid) == Some(true) {
        std::fs::remove_file(&paths.server_json)
    } else {
        Ok(())
    };
    drop(lock);
    served?;
    removed?;
    Ok(())
}

/// Resolves once the server's record in `dir` is gone or names another process: its data
/// folder was deleted (a test's temporary home, say) or replaced, so nothing can reach this
/// server any more. A record that cannot be read or understood for a moment is not taken for
/// either.
async fn folder_lost(dir: PathBuf, pid: u32, every: Duration) {
    let mut ticks = tokio::time::interval(every);
    loop {
        ticks.tick().await;
        let dir = dir.clone();
        let named = tokio::task::spawn_blocking(move || instance::record_names(&dir, pid))
            .await
            .unwrap_or(None);
        if named == Some(false) {
            return;
        }
    }
}

/// Take the server lock, trying for a moment: `instance::running` probes it by taking it
/// briefly, and a probe is not another server.
async fn take_lock_patiently(paths: &instance::Paths) -> Result<Option<std::fs::File>, PressError> {
    for _ in 0..LOCK_TRIES {
        if let Some(lock) = instance::take_lock(paths)? {
            return Ok(Some(lock));
        }
        tokio::time::sleep(LOCK_RETRY).await;
    }
    Ok(None)
}

/// Bind the saved port, or any free port when it is taken or none was saved.
async fn bind(saved: Option<u16>) -> Result<tokio::net::TcpListener, PressError> {
    if let Some(port) = saved
        && let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await
    {
        return Ok(listener);
    }
    Ok(tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?)
}

async fn shutdown(mut stopped: watch::Receiver<bool>, lost: impl Future<Output = ()>) {
    let stop = async {
        let _ = stopped.wait_for(|stop| *stop).await;
    };
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = stop => {}
        () = interrupt => {}
        () = terminate => {}
        () = lost => {}
    }
}

async fn purge_daily(press: Arc<Press>) {
    loop {
        let press = press.clone();
        match tokio::task::spawn_blocking(move || press.purge(now_ms())).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => eprintln!("pressings: purge failed: {e}"),
            Err(e) => eprintln!("pressings: purge panicked: {e}"),
        }
        tokio::time::sleep(PURGE_EVERY).await;
    }
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(health))
        .route("/", get(|| async { gallery_file("index.html") }))
        .route(
            "/gallery.css",
            get(|| async { gallery_file("gallery.css") }),
        )
        .route("/gallery.js", get(|| async { gallery_file("gallery.js") }))
        .route(
            "/gallery-model.js",
            get(|| async { gallery_file("gallery-model.js") }),
        )
        .route(
            "/space-grotesk.woff2",
            get(|| async { gallery_file("space-grotesk.woff2") }),
        )
        .merge(api::routes(state.clone()))
        .fallback(content::serve_file)
        .layer(middleware::from_fn_with_state(state.clone(), host_guard))
        .with_state(state)
}

/// Refuse any request that does not name this server exactly.
async fn host_guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    if host != Some(&*state.host) {
        return (
            StatusCode::MISDIRECTED_REQUEST,
            "this server answers only as its own host",
        )
            .into_response();
    }
    next.run(request).await
}

async fn health() -> Response {
    axum::Json(serde_json::json!({ "ok": true, "pid": std::process::id() })).into_response()
}

fn gallery_file(name: &str) -> Response {
    let (bytes, media_type): (&'static [u8], &'static str) = match name {
        "index.html" => (
            include_bytes!("../../gallery/index.html"),
            "text/html; charset=utf-8",
        ),
        "gallery.css" => (
            include_bytes!("../../gallery/gallery.css"),
            "text/css; charset=utf-8",
        ),
        "gallery.js" => (
            include_bytes!("../../gallery/gallery.js"),
            "text/javascript",
        ),
        "gallery-model.js" => (
            include_bytes!("../../gallery/gallery-model.js"),
            "text/javascript",
        ),
        // The dashboard's own font file: the gallery is on another origin and cannot load it
        // from there.
        "space-grotesk.woff2" => (
            include_bytes!("../../../recode-server/ui/space-grotesk.woff2"),
            "font/woff2",
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(media_type));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(GALLERY_POLICY),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

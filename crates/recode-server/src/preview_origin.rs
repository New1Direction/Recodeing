//! Live previews are served on their own origin.
//!
//! The dashboard is `http://127.0.0.1:PORT`. Previewed apps, the dev-server proxy and bake-off
//! previews answer only on `http://localhost:PORT`: the same listener under another host name.
//! A browser treats the two as different origins and different sites, so a script in a
//! previewed app cannot read the dashboard's storage, where the session token is kept, and its
//! requests to the API arrive with an origin the API refuses.
//!
//! Limits:
//! - The separation is the browser's same-origin rule. A client that is not a browser can send
//!   any `Host` header, so this is not authentication: a program on this machine can still read
//!   the previewed project's files through `/app-preview`.
//! - `localhost` must reach this listener. The listener is on 127.0.0.1 only; if another program
//!   listens on `[::1]` at the same port, a browser may reach that program instead.
//! - A dashboard opened under any other name (`recode cloud serve` behind a remote host name)
//!   has no second name for previews, so previews do not load there.
//! - Published apps and portals are still served on the dashboard's origin. They cannot read
//!   the token, which is in the dashboard tab's session storage, but they can call any route
//!   that needs no token.

use crate::{Shared, status_response};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::Response;

/// The host name previews are served under. The dashboard's is `127.0.0.1`.
const PREVIEW_HOST_NAME: &str = "localhost";
const DASHBOARD_HOST_NAME: &str = "127.0.0.1";

/// Paths that belong to a previewed app. The phone bridge uses this to forward them as the
/// preview origin.
#[cfg(feature = "labs")]
const PREVIEW_PATHS: [&str; 5] = [
    "/app-preview",
    "/dev-proxy",
    "/app-db",
    "/api/runtime/telemetry",
    "/recode-app-sdk.js",
];

/// `localhost:PORT`, the `Host` header of a request to the preview origin.
pub(crate) fn host(state: &Shared) -> String {
    match state.host.strip_prefix(DASHBOARD_HOST_NAME) {
        Some(port) => format!("{PREVIEW_HOST_NAME}{port}"),
        None => format!("{PREVIEW_HOST_NAME}.invalid"),
    }
}

/// `http://localhost:PORT`.
pub(crate) fn origin(state: &Shared) -> String {
    format!("http://{}", host(state))
}

fn header_is(headers: &HeaderMap, name: HeaderName, expected: &str) -> bool {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
}

/// Whether the request was addressed to the preview origin.
pub(crate) fn is_preview_host(headers: &HeaderMap, state: &Shared) -> bool {
    header_is(headers, header::HOST, &host(state))
}

/// Whether the request says it comes from a page on the preview origin.
pub(crate) fn from_preview_origin(headers: &HeaderMap, state: &Shared) -> bool {
    header_is(headers, header::ORIGIN, &origin(state))
}

/// Whether `candidate` is a host name the dashboard answers on. The preview's host name never
/// is, even when someone lists it among the allowed origins: the dashboard and a previewed app
/// must stay on different origins.
pub(crate) fn is_dashboard_host(state: &Shared, candidate: &str) -> bool {
    !candidate.eq_ignore_ascii_case(&host(state))
        && state.cloud_access.host_allowed(&state.host, candidate)
}

/// Whether `candidate` is an origin the dashboard's own pages have. The preview origin never is.
pub(crate) fn is_dashboard_origin(state: &Shared, candidate: &str) -> bool {
    !candidate.eq_ignore_ascii_case(&origin(state))
        && state.cloud_access.origin_allowed(&state.origin, candidate)
}

/// Whether a browser would send this request from the preview's own pages, or as the first
/// load of a frame. A request with no `Sec-Fetch-Site` is not from a current browser.
fn sent_by_the_preview_or_a_frame(method: &Method, headers: &HeaderMap) -> bool {
    let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) else {
        return true;
    };
    if site.eq_ignore_ascii_case("same-origin") || site.eq_ignore_ascii_case("none") {
        return true;
    }
    // Another site, or another port on localhost. The dashboard is such a site, and it loads
    // previews in a frame: a GET. A form on any site can aim at a frame too, so nothing but a
    // read comes in this way. `frame-ancestors` on the page then admits no embedder but the
    // dashboard and the preview itself.
    (method == Method::GET || method == Method::HEAD)
        && header_is(headers, HeaderName::from_static("sec-fetch-dest"), "iframe")
}

/// Refuses a request for preview content unless it is addressed to the preview origin and a
/// browser would have sent it from there or as a frame's first load. `None` lets it through.
pub(crate) fn refuse(method: &Method, headers: &HeaderMap, state: &Shared) -> Option<Response> {
    if is_preview_host(headers, state) && sent_by_the_preview_or_a_frame(method, headers) {
        return None;
    }
    Some(status_response(state, StatusCode::FORBIDDEN))
}

/// The header for preview content: only the dashboard and the preview's own pages (`'self'`)
/// may put it in a frame. A previewed app may frame its own pages, as Storybook does.
pub(crate) fn who_may_frame_a_preview(state: &Shared) -> (HeaderName, HeaderValue) {
    let policy = format!("frame-ancestors 'self' {}", state.origin);
    let value = HeaderValue::from_str(&policy)
        .unwrap_or_else(|_| HeaderValue::from_static("frame-ancestors 'none'"));
    (header::CONTENT_SECURITY_POLICY, value)
}

/// The `frame-src` list for the dashboard page: itself, the preview origin, and the Pressings
/// gallery when it runs.
pub(crate) fn dashboard_frame_sources(state: &Shared, pressings: Option<&str>) -> String {
    let preview = origin(state);
    match pressings {
        Some(gallery) => format!("'self' {preview} {gallery}"),
        None => format!("'self' {preview}"),
    }
}

/// Whether `path` is one a previewed app is served from or calls.
#[cfg(feature = "labs")]
pub(crate) fn is_preview_path(path: &str) -> bool {
    PREVIEW_PATHS.iter().any(|root| {
        path.strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || rest.starts_with('?'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_state;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    HeaderName::from_static(name),
                    HeaderValue::from_str(value).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn the_preview_origin_is_localhost_on_the_dashboard_port() {
        let state = test_state("demo", None);

        assert_eq!(host(&state), "localhost:1234");
        assert_eq!(origin(&state), "http://localhost:1234");
    }

    #[test]
    fn a_request_to_the_dashboard_host_is_refused() {
        let state = test_state("demo", None);

        let refused = refuse(
            &Method::GET,
            &headers(&[("host", "127.0.0.1:1234")]),
            &state,
        );

        assert_eq!(refused.map(|r| r.status()), Some(StatusCode::FORBIDDEN));
    }

    #[test]
    fn a_request_to_the_preview_host_from_its_own_page_or_a_frame_passes() {
        let state = test_state("demo", None);
        let plain = headers(&[("host", "localhost:1234")]);
        let own_page = headers(&[
            ("host", "LOCALHOST:1234"),
            ("sec-fetch-site", "same-origin"),
        ]);
        let typed_address = headers(&[("host", "localhost:1234"), ("sec-fetch-site", "none")]);
        let framed = headers(&[
            ("host", "localhost:1234"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-dest", "iframe"),
        ]);

        for request in [plain, own_page, typed_address, framed] {
            assert!(
                refuse(&Method::GET, &request, &state).is_none(),
                "{request:?}"
            );
        }
    }

    #[test]
    fn a_request_from_another_site_or_port_that_is_not_a_frame_is_refused() {
        let state = test_state("demo", None);
        for (site, dest) in [
            ("cross-site", "script"),
            ("cross-site", "document"),
            ("same-site", "image"),
            ("cross-site", "empty"),
        ] {
            let request = headers(&[
                ("host", "localhost:1234"),
                ("sec-fetch-site", site),
                ("sec-fetch-dest", dest),
            ]);

            assert!(
                refuse(&Method::GET, &request, &state).is_some(),
                "{site} {dest}"
            );
        }
    }

    #[test]
    fn another_site_may_load_a_frame_and_may_not_post_into_one() {
        let state = test_state("demo", None);
        let framed = headers(&[
            ("host", "localhost:1234"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-dest", "iframe"),
        ]);
        let own_form = headers(&[
            ("host", "localhost:1234"),
            ("sec-fetch-site", "same-origin"),
            ("sec-fetch-dest", "iframe"),
        ]);

        assert!(refuse(&Method::GET, &framed, &state).is_none());
        assert!(refuse(&Method::HEAD, &framed, &state).is_none());
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            assert!(refuse(&method, &framed, &state).is_some(), "{method}");
            assert!(refuse(&method, &own_form, &state).is_none(), "{method}");
        }
    }

    #[test]
    fn another_port_or_name_is_not_the_preview_host() {
        let state = test_state("demo", None);

        for name in [
            "localhost:9999",
            "localhost",
            "attacker.example:1234",
            "localhost.evil:1234",
        ] {
            assert!(
                !is_preview_host(&headers(&[("host", name)]), &state),
                "{name}"
            );
        }
    }

    #[cfg(feature = "labs")]
    #[test]
    fn preview_paths_are_matched_by_whole_segments() {
        for path in [
            "/app-preview",
            "/app-preview/index.html",
            "/dev-proxy/3000/",
            "/app-db/workspace/notes",
            "/api/runtime/telemetry",
            "/recode-app-sdk.js",
        ] {
            assert!(is_preview_path(path), "{path}");
        }
        for path in [
            "/app-previews",
            "/api/app-db",
            "/api/bakeoff/b1",
            "/shared/abc",
            "/",
        ] {
            assert!(!is_preview_path(path), "{path}");
        }
    }

    #[test]
    fn the_dashboard_may_frame_itself_the_preview_and_the_gallery() {
        let state = test_state("demo", None);

        assert_eq!(
            dashboard_frame_sources(&state, None),
            "'self' http://localhost:1234"
        );
        assert_eq!(
            dashboard_frame_sources(&state, Some("http://127.0.0.1:7777")),
            "'self' http://localhost:1234 http://127.0.0.1:7777"
        );
    }
}

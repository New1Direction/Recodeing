//! Page content: `/p/{id}/v/{n}/{path}`, sandboxed, with no token.
//!
//! The path is taken from the raw request, percent-decoded once, and must pass
//! `files::validate_path` before anything is looked up, so `..`, `%2e%2e`, a backslash or an
//! absolute path never reaches the store. Files are looked up by name in the version's list and
//! read from their blob; no path from the request ever touches the file system.

use super::AppState;
use crate::files::{self, INDEX};
use crate::{PressError, PressingId, csp};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

/// A request for one file of one version.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    File {
        id: PressingId,
        version: u32,
        path: String,
    },
    /// `/p/{id}/v/{n}` without the slash. Relative links need the slash, but the answer is not a
    /// redirect: a page's policy holds it to its own folder by path, and a browser stops matching
    /// the path once a load is redirected. Nothing under `/p/` ever redirects.
    Folder { id: PressingId, version: u32 },
}

fn parse_target(raw_path: &str) -> Option<Target> {
    let rest = raw_path.strip_prefix("/p/")?;
    let mut parts = rest.splitn(4, '/');
    let id = PressingId::parse(parts.next()?).ok()?;
    if parts.next()? != "v" {
        return None;
    }
    let version_text = parts.next()?;
    if version_text.is_empty() || !version_text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let version: u32 = version_text.parse().ok().filter(|v| *v > 0)?;
    let Some(raw_file) = parts.next() else {
        return Some(Target::Folder { id, version });
    };
    let path = if raw_file.is_empty() {
        INDEX.to_owned()
    } else {
        let decoded = percent_encoding::percent_decode_str(raw_file)
            .decode_utf8()
            .ok()?;
        files::validate_path(&decoded).ok()?;
        decoded.into_owned()
    };
    Some(Target::File { id, version, path })
}

/// `?theme=light` or `?theme=dark`; anything else is ignored.
pub fn theme_of(query: Option<&str>) -> Option<&'static str> {
    query?.split('&').find_map(|pair| match pair {
        "theme=light" => Some("light"),
        "theme=dark" => Some("dark"),
        _ => None,
    })
}

/// Add `data-theme` to the first `<html` tag, if there is one.
pub fn with_theme(mut body: Vec<u8>, theme: &str) -> Vec<u8> {
    let found = body.windows(6).position(|w| {
        w[..5].eq_ignore_ascii_case(b"<html")
            && (w[5].is_ascii_whitespace() || w[5] == b'>' || w[5] == b'/')
    });
    if let Some(at) = found {
        let attribute = format!(" data-theme=\"{theme}\"");
        body.splice(at + 5..at + 5, attribute.into_bytes());
    }
    body
}

pub(super) async fn serve_file(
    State(state): State<AppState>,
    method: Method,
    uri: Uri,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(target) = parse_target(uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (id, version, path) = match target {
        Target::Folder { id, version } => {
            let note =
                format!("Not found. This page is at /p/{id}/v/{version}/, with the slash.\n");
            return (StatusCode::NOT_FOUND, note).into_response();
        }
        Target::File { id, version, path } => (id, version, path),
    };
    let own_files = format!("{}/p/{id}/", state.origin);
    let press = state.press.clone();
    let found = tokio::task::spawn_blocking(move || -> Result<_, PressError> {
        let file = press.open_file(&id, version, &path)?;
        let bytes = std::fs::read(&file.blob)?;
        Ok((file.media_type, bytes))
    })
    .await;
    let (media_type, bytes) = match found {
        Ok(Ok(found)) => found,
        Ok(Err(PressError::NotFound)) => return StatusCode::NOT_FOUND.into_response(),
        Ok(Err(e)) => {
            eprintln!("pressings: serving {}: {e}", uri.path());
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        Err(e) => {
            eprintln!("pressings: serving {}: {e}", uri.path());
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let body = match theme_of(uri.query()) {
        Some(theme) if media_type.starts_with("text/html") => with_theme(bytes, theme),
        _ => bytes,
    };
    let mut response = body.into_response();
    set_content_headers(response.headers_mut(), &media_type, &own_files);
    response
}

fn set_content_headers(headers: &mut HeaderMap, media_type: &str, own_files: &str) {
    let media_type = HeaderValue::from_str(media_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CONTENT_TYPE, media_type);
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    let policy = match HeaderValue::from_str(&csp::content_policy(own_files)) {
        Ok(policy) => policy,
        Err(_) => HeaderValue::from_static("sandbox; default-src 'none'"),
    };
    headers.insert(header::CONTENT_SECURITY_POLICY, policy);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_goes_into_the_first_html_tag_only() {
        let page = b"<!DOCTYPE html><HTML>x<html lang=en>".to_vec();
        assert_eq!(
            with_theme(page, "dark"),
            b"<!DOCTYPE html><HTML data-theme=\"dark\">x<html lang=en>"
        );
        assert_eq!(with_theme(b"<htmlx><p>".to_vec(), "dark"), b"<htmlx><p>");
    }

    #[test]
    fn only_light_and_dark_are_themes() {
        assert_eq!(theme_of(Some("a=1&theme=dark")), Some("dark"));
        assert_eq!(theme_of(Some("theme=blue")), None);
        assert_eq!(theme_of(None), None);
    }
}

//! What a pressing's page may do: the content security policy it is served with, and the guide
//! that tells an agent how to write a page that works under it.

/// Where a page may load scripts from, besides its own files.
pub const SCRIPT_HOSTS: &[&str] = &[
    "https://cdnjs.cloudflare.com",
    "https://cdn.jsdelivr.net/npm/",
    "https://cdn.jsdelivr.net/pyodide/",
    "https://cdn.jsdelivr.net/gh/python-visualization/",
    "https://unpkg.com",
    "https://cdn.tailwindcss.com",
    "https://code.jquery.com",
    "https://cdn.plot.ly",
];
/// Where a page may load style sheets from, besides its own files.
pub const STYLE_HOSTS: &[&str] = &[
    "https://fonts.googleapis.com",
    "https://cdnjs.cloudflare.com",
    "https://cdn.jsdelivr.net/npm/",
    "https://unpkg.com",
];
/// Where a page may load fonts from, besides its own files.
pub const FONT_HOSTS: &[&str] = &[
    "https://fonts.gstatic.com",
    "https://cdnjs.cloudflare.com",
    "https://cdn.jsdelivr.net/npm/",
    "https://unpkg.com",
];

/// The `Content-Security-Policy` of every file a pressing serves. `sandbox` without
/// `allow-same-origin` gives the page an opaque origin: it cannot read the gallery or its API,
/// and it cannot keep cookies or storage.
///
/// `own_files` is the pressing's folder, `http://127.0.0.1:<port>/p/<id>/`. Everything the page
/// loads from this server (scripts, style sheets, fonts, images, media, workers, `fetch`) must
/// come from there, so it can use nothing of another pressing's. `'self'` would be the whole
/// server, and WebKit matches `'self'` in `connect-src` against nothing for a sandboxed page's
/// opaque origin.
///
/// A path in a source only holds until a redirect: browsers match the URL a redirect leads to
/// by host alone. So the server never redirects under `/p/` (`serve::content`).
pub fn content_policy(own_files: &str) -> String {
    let scripts = SCRIPT_HOSTS.join(" ");
    let styles = STYLE_HOSTS.join(" ");
    let fonts = FONT_HOSTS.join(" ");
    format!(
        "sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; default-src 'none'; \
         script-src {own_files} 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval' blob: {scripts}; \
         style-src {own_files} 'unsafe-inline' {styles}; font-src {own_files} data: {fonts}; \
         img-src {own_files} data: blob:; media-src {own_files} data: blob:; \
         connect-src {own_files}; worker-src {own_files} blob:; frame-src 'none'; \
         object-src 'none'; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'self' http://127.0.0.1:*"
    )
}

/// The rules a page follows, for `pressing_guide`.
pub fn guide_text() -> String {
    let list = |hosts: &[&str]| hosts.iter().map(|h| format!("- {h}\n")).collect::<String>();
    format!(
        "# Writing a pressing

A pressing is a web page you publish for the person. It is kept with every version, served from
this Mac, and opened in Recodeing's Pressings gallery. Each page runs sandboxed in its own
opaque origin.

## The page

- `index.html` is the page. It must begin with `<!DOCTYPE html>`.
- Put everything in that one document, or publish more files beside it (`files`, each with the
  path it is served at in `as`) and load them by relative path: `css/site.css`, never
  `/css/site.css`, since a pressing lives under its own path.
- The page may fetch its own files (`fetch('data.json')`). It may not reach any other host:
  no APIs, no analytics, no images from the web. Put the data in the page or in a file.
- It cannot load anything of another pressing's either: copy a file you need into this one.
- Scripts may also come from these hosts:
{scripts}- Style sheets from these:
{styles}- Fonts from these:
{fonts}- The page cannot use `alert`, `confirm` or `prompt`, cannot submit a form to a server
  (handle `submit` in script and call `preventDefault()`), and cannot keep cookies or local
  storage between visits.
- Give links `target=\"_blank\"`. In the gallery a link opens a new tab, sandboxed like the page
  (no cookies or storage, so a site that needs a sign-in may not work there). A link that would
  load another site in the page's place does nothing.
- `<html>` gets `data-theme=\"light\"` or `data-theme=\"dark\"` to match Recodeing. Style both,
  for example with `:root[data-theme=dark] {{ ... }}`.

## Changing a page

- `edit_pressing` replaces text in one file; each `old_text` must occur exactly once. Prefer it
  for small changes.
- `publish_pressing` with `id` and `base_version` replaces the files it names and keeps the rest;
  `remove` drops files.
- Both need the live version as `base_version`. If someone published first you get a conflict
  that names the live version: read the pressing again, then retry.
- You can ask for a pressing to be deleted with `delete_pressing`; the person confirms it.

## Limits

- `index.html` at most 16 MiB; any other file at most 32 MiB.
- At most 256 files and 64 MiB in one publish.
- The `old_text` of one edit call at most 64 KiB in all.
- File paths are relative, use `/` between folders, and no part may start with a dot.
",
        scripts = list(SCRIPT_HOSTS),
        styles = list(STYLE_HOSTS),
        fonts = list(FONT_HOSTS),
    )
}

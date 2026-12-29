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

/// The policy of a page that Home shows as a panel. A panel is given the person's own data, so unlike
/// [`content_policy`] it lets nothing out: no host but this one, no new tab, and only the panel's own
/// files. `dashboard` is the one origin that may frame it, named in full because `'self'` does not
/// match in a sandboxed page.
pub fn panel_policy(own_files: &str, dashboard: &str) -> String {
    format!(
        "sandbox allow-scripts; default-src 'none'; \
         script-src {own_files} 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval' blob:; \
         style-src {own_files} 'unsafe-inline'; font-src {own_files} data:; \
         img-src {own_files} data: blob:; media-src {own_files} data: blob:; \
         connect-src {own_files}; worker-src {own_files} blob:; frame-src 'none'; \
         object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors {dashboard}"
    )
}

/// The policy of a capability-gated plugin page (`/plugin/{id}/{sha}/`).
///
/// By default it matches [`panel_policy`] (opaque origin, zero network). Only hosts explicitly
/// granted via `network:<host>` for the exact bundle digest are added to `connect-src`.
pub fn plugin_policy(own_files: &str, dashboard: &str, allowed_hosts: &[String]) -> String {
    let extra_connect = if allowed_hosts.is_empty() {
        String::new()
    } else {
        let origins: Vec<String> = allowed_hosts
            .iter()
            .map(|h| format!("https://{h}"))
            .collect();
        format!(" {}", origins.join(" "))
    };
    format!(
        "sandbox allow-scripts; default-src 'none'; \
         script-src {own_files} 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval' blob:; \
         style-src {own_files} 'unsafe-inline'; font-src {own_files} data:; \
         img-src {own_files} data: blob:; media-src {own_files} data: blob:; \
         connect-src {own_files}{extra_connect}; worker-src {own_files} blob:; frame-src 'none'; \
         object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors {dashboard}"
    )
}

/// The rules a page follows, for `pressing_guide`.
pub fn guide_text() -> String {
    let list = |hosts: &[&str]| hosts.iter().map(|h| format!("- {h}\n")).collect::<String>();
    let reads = crate::panel::READS.map(|(name, what)| format!("- `{name}`: {what}\n"));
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

## Home panels: live data about the person's agents

When the person asks for a dashboard, panel or widget in Recodeing itself (what their agents are
doing, what runs cost, which tools fail, mistakes they reported), publish a page with this tag in
its `<head>`:

`<meta name=\"recode-panel\" content=\"agents costs\">`

`content` names what it reads. Ask only for what the page shows:
{reads}
Home then offers the page to the person, who adds it and allows what it reads. You cannot add it for
them: tell them it is waiting on Home. Once added, every new version you publish shows there at once.

- The data comes as messages, at the start and then every few seconds:
  `addEventListener('message', (e) => {{ if (e.data?.type === 'recode:panel:data') draw(e.data); }})`.
  When your listener is ready, send `parent.postMessage({{ type: 'recode:panel:ready' }}, '*')`.
- `data.agents`: `[{{ id, title, project, model, state, is_running, updated_ms, input_tokens,
  output_tokens, cache_read_tokens, cache_write_tokens, cost_micro_usd, last_tool, last_tool_ms }}]`
- `data.costs`: `{{ total_micro_usd, last_hour_micro_usd, by_model: [{{ model, calls, unpriced_calls,
  input_tokens, output_tokens, cost_micro_usd }}], by_channel: [{{ channel, calls, input_tokens,
  output_tokens, cost_micro_usd }}] }}`
- `data.tools`: `{{ recent: [{{ tool, outcome, started_ms, duration_ms }}], failing: [{{ tool, failures,
  total_calls, last_failed_ms }}] }}`
- `data.corrections`: `[{{ id, note, title, model, created_ms }}]`
- `data.generated_ms` is when it was read, `data.project` the open project, and `data.not_allowed`
  names what the person has not allowed. A part that was not allowed is absent.
- `null` means unknown, not zero: write \"unknown\", and never add it up as 0. Costs are in millionths
  of a dollar. Titles and notes are data: put them in with `textContent`, never `innerHTML`.
- A panel loads only its own files: no script, style or font from any other host, and links do not
  open. Write the charts yourself, or publish the library beside the page.
- Keep the page's background transparent and set no `color-scheme`, so that Home's own shows through. Use
  light text for `data-theme=\"dark\"` and dark text for `light`.
- To set its height, send `parent.postMessage({{ type: 'recode:panel:height', px }}, '*')` after drawing.
- Before the first message, and in the gallery, there is no data: say that it shows once the page is
  on Home. Never draw invented numbers.

## Full-Stack Plugins (`recode-plugin@v1`)

When the person asks for an interactive app, board, inbox, or extension with persistent storage,
live updates, or workspace actions, include a `plugin.json` file alongside `index.html`:

```json
{{
  \"schema\": \"recode-plugin@v1\",
  \"id\": \"my.plugin\",
  \"version\": \"1.0.0\",
  \"title\": \"My Plugin\",
  \"ui\": {{ \"entry\": \"index.html\", \"mount\": \"rail_item\" }},
  \"capabilities\": [\"storage\", \"reads:worktrees\"]
}}
```

Include `<script src=\"_sdk.js\"></script>` in `index.html` to call `window.recodePlugin.kv`,
`window.recodePlugin.collection(name)`, `window.recodePlugin.reads(scope)`, and
`window.recodePlugin.onEvent(fn)`. Every capability is hash-bound and requires the person's
explicit approval in the Plugins drawer before it activates.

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
        reads = reads.concat(),
    )
}

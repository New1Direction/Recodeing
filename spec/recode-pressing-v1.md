# recode-pressing@v1

A **pressing** is a web page an agent publishes for the person. It lives on this Mac, keeps every
version, and opens in Recodeing's Pressings gallery. Any agent can publish one: Recodeing's own
agent has the tools built in, and any MCP client gets them from `recode press mcp`.

This is the contract those tools follow. `crates/recode-press` implements it; the gallery and
the server are described in [docs/PRESSINGS.md](../docs/PRESSINGS.md).

## Tools

| Tool | Effect | Does |
| --- | --- | --- |
| `publish_pressing` | changes the store | Creates a pressing, or publishes a new version of one |
| `edit_pressing` | changes the store | Replaces text in one file, as a new version |
| `read_pressing` | reads | Reads a text file of a version, by line |
| `list_pressings` | reads | Lists pressings, newest change first |
| `get_pressing` | reads | One pressing with every version and its files |
| `delete_pressing` | asks (idempotent) | Asks the person to delete a pressing |
| `pressing_guide` | reads | The rules a page follows |

Every input is a JSON object. A field the tool does not define is an error.

### `publish_pressing`

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | string | The pressing to change. Without it, a new pressing is made. |
| `base_version` | integer | Required with `id`: the live version this publish replaces. |
| `title` | string | Required when creating. 1 to 120 characters on one line. |
| `icon` | string | One word, at most 32 characters. |
| `kind` | `"page"` | The only kind in v1. |
| `label` | string | What this version changed. At most 120 characters. |
| `content` | string | One HTML document, published as `index.html`. |
| `files` | `[{as, path}]` | Files to publish: `path` is an absolute path on the publishing machine, `as` the path it is served at. |
| `remove` | `[string]` | Served paths to drop. A path the pressing does not hold is ignored. |

- `content` and `files` together are an error.
- A first publish must include `index.html`.
- A republish keeps every file it does not name or remove.
- Every file's size is checked against the limits before any file is read.
- No file may be read from the host's data folder, which holds the Pressings folder, the host's
  keys and its history, or from a path with a part that names secrets (`.env`, `.ssh`,
  `id_ed25519`, `secrets.json`, `*.pem` and the like). A file that holds the gallery token is
  refused, and so is the whole publish when the token file exists but cannot be read.

### `edit_pressing`

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | string | The pressing. |
| `base_version` | integer | The live version. |
| `edits` | `[{old_text, new_text}]` | Applied in order, each to the text as the ones before it left it. |
| `path` | string | The file to edit. Default `index.html`. |
| `label` | string | What this version changed. |

Each `old_text` must occur exactly once, counting overlapping occurrences. If any edit cannot
apply, nothing is written. The file must be text: UTF-8 with no NUL byte.

### Result of a publish or an edit

```json
{
  "id": "<26 characters, a-z and 2-7>",
  "version": 2,
  "title": "Quarterly report",
  "files": 3,
  "url": { "local": "http://127.0.0.1:<port>/p/<id>/v/2/", "tailnet": null },
  "note": "Published, private to this Mac. ..."
}
```

`url.local` is `null` when the Pressings server has never run on this Mac.

### `read_pressing`

Input: `id`, and optionally `version` (default the live one), `path` (default `index.html`),
`offset` (the first line, counting from 1, default 1) and `limit` (lines, default 2000).

Result: `{version, path, total_lines, text, next_offset}`. `text` is at most 256 KiB and ends at
a line boundary; `next_offset` is the line to read next, or `null` at the end. A single line
longer than 256 KiB is cut, and the next read starts at the line after it.

### `list_pressings`

Input: optionally `query` (every word must appear in the title, in any case), `kind`, and
`limit` (default 50, at most 200).

Result: `{pressings: [{id, title, icon, kind, version, updated_at_ms, delete_requested_by, url}]}`.

### `get_pressing`

Input: `id`. Result: `{summary, versions, url}`, where `summary` is one list entry and `versions`
is newest first, each `{number, label, author, created_at_ms, files: [{path, size, media_type}]}`.

### `delete_pressing`

Input: `id`. Result: `{requested: true, note}`. The request only marks the pressing; the person
confirms or keeps it in the gallery. A confirmed delete can be undone for 30 days, after which
the pressing and its files are removed.

### `pressing_guide`

Input: nothing. Result: `{text}`, the rules below written for a model.

## Errors

A failed call returns one line of text, written for the model to act on. The ones to handle:

| Error | What to do |
| --- | --- |
| `version conflict: the live version is N ...` | Someone published first. Read the pressing, then retry with `base_version` N. |
| `base_version is required ...` | Republishing needs the live version. |
| `edits[i]: old_text was not found ...` | Read the file again and copy the text exactly. |
| `edits[i]: old_text occurs N times ...` | Include more surrounding text. |
| `index.html must begin with <!DOCTYPE html>` | Fix the page. |
| `no such pressing, version or file` | The id, version or path is wrong, or the pressing was deleted. |

No result or error contains the gallery's token.

## Content URLs

A version's files are served at `http://127.0.0.1:<port>/p/<id>/v/<version>/<path>`, and
`index.html` at the folder itself. The folder's address ends in `/`: without it the answer is
404, never a redirect (see below). A version's files never change, so these responses are cached
for a year. They need no token: the id is 128 random bits.

## The page sandbox

Every file is served with this `Content-Security-Policy`:

```
sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; default-src 'none';
script-src <own files> 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval' blob: <script hosts>;
style-src <own files> 'unsafe-inline' <style hosts>; font-src <own files> data: <font hosts>;
img-src <own files> data: blob:; media-src <own files> data: blob:; connect-src <own files>;
worker-src <own files> blob:; frame-src 'none'; object-src 'none'; base-uri 'none';
form-action 'none'; frame-ancestors 'self' http://127.0.0.1:*
```

| List | Hosts |
| --- | --- |
| Script hosts | `https://cdnjs.cloudflare.com`, `https://cdn.jsdelivr.net/npm/`, `https://cdn.jsdelivr.net/pyodide/`, `https://cdn.jsdelivr.net/gh/python-visualization/`, `https://unpkg.com`, `https://cdn.tailwindcss.com`, `https://code.jquery.com`, `https://cdn.plot.ly` |
| Style hosts | `https://fonts.googleapis.com`, `https://cdnjs.cloudflare.com`, `https://cdn.jsdelivr.net/npm/`, `https://unpkg.com` |
| Font hosts | `https://fonts.gstatic.com`, `https://cdnjs.cloudflare.com`, `https://cdn.jsdelivr.net/npm/`, `https://unpkg.com` |

`<own files>` is the pressing's folder, `http://127.0.0.1:<port>/p/<id>/`. Everything a page
loads from this server, in every directive, comes from there: any version's files of its own
pressing and nothing else. It is named rather than written `'self'`: `'self'` would be the whole
server, and WebKit matches `'self'` in `connect-src` against nothing for a sandboxed page.

A path in a source holds only until a redirect: browsers match the URL a redirect leads to by its
host alone. So the server never answers a request under `/p/` with a redirect.

Without `allow-same-origin` the page has an opaque origin. It cannot read the gallery or its
API, and it keeps no cookies or storage. It cannot load, run or read anything of another
pressing's, even knowing its id. Its own files are served with `Access-Control-Allow-Origin: *`,
so its `fetch` calls can read them.

A gallery that shows a page in a frame gives the frame `sandbox="allow-scripts allow-popups"`
and nothing more: never `allow-same-origin`, `allow-popups-to-escape-sandbox` or
`allow-top-navigation`. Whatever the frame then loads, including the gallery's own address, runs
in an opaque origin and cannot reach the gallery's key or storage. A new tab the page opens
inherits the same flags, so it is sandboxed too.

`?theme=light` or `?theme=dark` on the page's URL sets `data-theme` on its `<html>`.

## Panels

A page whose `index.html` has `<meta name="recode-panel" content="NAMES">` in its first 64 KiB asks to be a
panel on Home. `NAMES` are parted by spaces or commas: `agents`, `costs`, `tools`, `corrections`. A name that a
version of Recodeing does not have is told to the person. Only the person puts a panel on Home and allows what it
reads, and an agent has no tool for it.

On Home the page is served under a stricter policy: nothing but its own files, and no new tabs. It sends and
gets these messages (`recode-panel@v1`):

| Message | From | Holds |
| --- | --- | --- |
| `recode:panel:ready` | the page, to `parent` | Asks for the data now |
| `recode:panel:height` | the page, to `parent` | `px`, kept between 80 and 900 |
| `recode:panel:data` | Home | `format`, `generated_ms`, `project`, `not_allowed`, and each allowed part by its name |

`pressing_guide` lists the fields of each part. `null` is a value nobody knows. A part that was not allowed is
absent, and its name is in `not_allowed`.

## Limits

| Limit | Value |
| --- | --- |
| `index.html` | 16 MiB |
| Any other file | 32 MiB |
| Files in one publish | 256 |
| Bytes in one publish | 64 MiB |
| `old_text` of one edit call, all edits together | 64 KiB |
| One read | 256 KiB |
| One list | 200 pressings |
| A file path | 255 bytes; relative; `/` between folders; no part empty or starting with a dot |

In v1 the only kind is `page`, and `url.tailnet` is always `null`: links open only on this Mac.
The 256-file limit counts one publish, so republishing can grow a pressing past it. Agents
cannot confirm a delete, share a pressing, or see comments; those belong to the person, in the
gallery.

"use strict";
// Where a live preview loads from, and what its frame may do.
//
// The dashboard is http://127.0.0.1:PORT. A previewed app loads from http://localhost:PORT: the
// same server under another host name. The browser treats that as another origin, so a script
// in the previewed app cannot read the dashboard's storage, where the session token is kept.
// The server refuses preview paths on the dashboard's own origin (src/preview_origin.rs).
//
// Limits: a dashboard opened under any other address (a remote host name) has no second name
// for previews, so frameTarget returns a reason and no address. A page the dashboard builds
// itself (a blob: or data: address) gets no origin while a session token exists, so it has no
// storage; with no server and no token it keeps the page's origin, as before.
(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodePreviewOrigin = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  const DASHBOARD_HOST_NAME = "127.0.0.1";
  const PREVIEW_HOST_NAME = "localhost";
  const PREVIEW_PATH = /^\/(app-preview(\/|\?|$)|dev-proxy\/\d+\/|api\/bakeoff\/[^/]+\/preview\/)/;
  const OWN_ORIGIN = "allow-scripts allow-forms allow-same-origin allow-modals";
  const NO_ORIGIN = "allow-scripts allow-forms allow-modals";
  const NOT_LOCAL =
    "Live Preview loads only when the dashboard is open at http://127.0.0.1. This one is open at another address.";
  const NOT_A_PREVIEW = "That address is not a preview.";

  /** The preview origin for a dashboard at `loc`, or "" when it is not at 127.0.0.1. */
  function previewOrigin(loc) {
    if (!loc || loc.protocol !== "http:" || loc.hostname !== DASHBOARD_HOST_NAME) return "";
    return `http://${PREVIEW_HOST_NAME}${loc.port ? `:${loc.port}` : ""}`;
  }

  /**
   * What to put on a preview frame for `url`: `{ src, sandbox }`, or `{ error }` with the reason.
   * `hasSession` says a dashboard session token exists.
   */
  function frameTarget(url, loc, { hasSession = true } = {}) {
    const text = String(url || "");
    if (/^(blob|data):/i.test(text)) return { src: text, sandbox: hasSession ? NO_ORIGIN : OWN_ORIGIN };
    const own = loc?.origin || "";
    const pathPart = own && text.startsWith(`${own}/`) ? text.slice(own.length) : text;
    if (!PREVIEW_PATH.test(pathPart)) return { error: NOT_A_PREVIEW };
    const origin = previewOrigin(loc);
    if (!origin) return { error: NOT_LOCAL };
    return { src: `${origin}${pathPart}`, sandbox: OWN_ORIGIN };
  }

  /** Whether a `message` event came from this frame's own window. */
  function isFromFrame(event, frame) {
    return Boolean(frame?.contentWindow) && event?.source === frame.contentWindow;
  }

  return { previewOrigin, frameTarget, isFromFrame };
});

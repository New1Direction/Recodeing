/* Recodeing Standalone Browser OS Offline Service Worker (PWA).
 * Zero eval, registered only in standalone Browser OS mode.
 */

const CACHE_NAME = "recodeing-browser-os-v1";
const CORE_ASSETS = [
  "./",
  "./index.html",
  "./dashboard.css",
  "./manifest.webmanifest",
  "./receipt.js",
  "./backdrop.js",
  "./commands.js",
  "./webmcp.js",
  "./aside.js",
  "./rl.js",
  "./webgpu.js",
  "./browser_linux.js",
  "./browser_os.js",
  "./dashboard.js",
  "./wasm/recode_wasm.js",
  "./wasm/recode_wasm_bg.wasm",
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) => cache.addAll(CORE_ASSETS).catch(() => undefined))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(keys.filter((k) => k !== CACHE_NAME).map((k) => caches.delete(k))),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  let url;
  try {
    url = new URL(req.url);
  } catch {
    return;
  }
  if (url.origin !== self.location.origin) return;
  if (url.pathname.startsWith("/api/")) return;

  event.respondWith(
    caches.match(req).then((cached) => {
      const networkFetch = fetch(req)
        .then((res) => {
          if (res && res.status === 200 && res.type === "basic") {
            const clone = res.clone();
            caches.open(CACHE_NAME).then((cache) => cache.put(req, clone)).catch(() => {});
          }
          return res;
        })
        .catch(() => cached);
      return cached || networkFetch;
    }),
  );
});

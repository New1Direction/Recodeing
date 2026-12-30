/* Recodeing Standalone Browser OS Offline Service Worker (PWA).
 * Zero eval, registered only in standalone Browser OS mode.
 */

// Every site on the same origin shares one set of caches (on GitHub Pages, that is every
// project under the same account), so cleanup only ever touches caches with this prefix.
const CACHE_PREFIX = "recodeing-browser-os-";
const CACHE_NAME = "recodeing-browser-os-v58";
const CORE_ASSETS = [
  "./",
  "./index.html",
  "./dashboard.css",
  "./manifest.webmanifest",
  "./dollars.js",
  "./receipt.js",
  "./backdrop.js",
  "./wallpaper.js",
  "./material.css",
  "./material-schema.js",
  "./material-render.js",
  "./material-studio.js",
  "./appearance.css",
  "./appearance-panel.css",
  "./appearance-presets.css",
  "./hover.css",
  "./appearance-schema.js",
  "./pick-css.js",
  "./appearance-render.js",
  "./snow.js",
  "./pick.js",
  "./appearance-sections.js",
  "./appearance-gallery.js",
  "./appearance-hover-panel.js",
  "./models-panel.css",
  "./dropdown.js",
  "./models-panel.js",
  "./provider-connect.js",
  "./bots.css",
  "./snow.css",
  "./pick.css",
  "./rebot-home.css",
  "./agent-ready.css",
  "./cloud-multiplayer.css",
  "./studio-fullstack.css",
  "./builder-launch.css",
  "./mobile.css",
  // Loaded when Climb, Swarms or Changes first open, not with the page; cached so they open offline too.
  "./climb.js",
  "./climb.css",
  "./swarms.js",
  "./swarms-flow.js",
  "./jam.js",
  "./jam.css",
  "./swarms.css",
  "./changes-view.js",
  "./changes-view.css",
  "./changes-tabs.js",
  "./diff-view.js",
  "./diff-view.css",
  "./librarian.js",
  "./walkaway.js",
  "./walkaway.css",
  "./walkaway-app.js",
  "./walkaway-drawer.js",
  "./walkaway-proof.js",
  "./bots.js",
  "./bots-panels.js",
  "./bots-settings.js",
  "./bots-cloud.js",
  "./cloud-sheets.js",
  "./commands.js",
  "./webmcp.js",
  "./field.js",
  "./webgpu.js",
  "./browser_linux.js",
  "./browser_os.js",
  "./chat-activity.js",
  "./chat-images.js",
  "./chat-media.js",
  "./change-review.js",
  "./chat-visuals.js",
  "./chat-diagrams.js",
  "./chat-visuals.css",
  "./mobile.js",
  "./changes-panel.js",
  "./run-choices.js",
  "./rc-icons.js",
  "./dashboard.js",
  "./cloud-onboard.js",
  "./rebot-home.js",
  "./project-tools.js",
  "./panels.js",
  "./panels.css",
  "./corrections.js",
  "./agent-ready.js",
  "./orb-fleet.js",
  "./multiplayer.js",
  "./shared-room.js",
  "./app-creator.js",
  "./work-receipt.js",
  "./live-steer.js",
  "./bakeoff.js",
  "./labs.js",
  "./preview-origin.js",
  "./ship.js",
  "./pins.js",
  "./visual-intake.js",
  "./phone-pair.js",
  "./composer-context.js",
  "./plan-card.js",
  "./home-quickstart.js",
  "./business-starters.js",
  "./experience-mode.js",
  "./studio-hub.js",
  "./history.js",
  "./history.css",
  "./plugins.js",
  "./plugins.css",
  "./coop-browser.js",
  "./coop-browser.css",
  "./coordinator.js",
  "./coordinator.css",
  "./voice-orb.js",
  "./voice-orb.css",
  "./state-files.js",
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
        Promise.all(
          keys
            .filter((k) => k.startsWith(CACHE_PREFIX) && k !== CACHE_NAME)
            .map((k) => caches.delete(k)),
        ),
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
  if (
    url.pathname.startsWith("/api/") ||
    url.pathname === "/session" ||
    url.pathname.startsWith("/plugin/") ||
    url.pathname.startsWith("/plugin-frame/") ||
    url.pathname.startsWith("/wallpaper/") ||
    url.pathname.startsWith("/preview/") ||
    url.pathname.startsWith("/pin/") ||
    url.pathname.startsWith("/portal/") ||
    url.pathname.startsWith("/box/") ||
    url.pathname.startsWith("/shared/") ||
    url.pathname.startsWith("/jam/")
  ) {
    return;
  }

  event.respondWith(
    fetch(req)
      .then((res) => {
        const cc = (res.headers.get("cache-control") || "").toLowerCase();
        if (res && res.status === 200 && res.type === "basic" && !cc.includes("no-store")) {
          const clone = res.clone();
          caches.open(CACHE_NAME).then((cache) => cache.put(req, clone)).catch(() => {});
        }
        return res;
      })
      .catch(() => caches.match(req)),
  );
});

self.addEventListener("push", (event) => {
  let payload = { title: "Recodeing", body: "An agent needs your attention." };
  try {
    if (event.data) payload = Object.assign(payload, event.data.json());
  } catch {
    if (event.data) payload.body = event.data.text();
  }
  event.waitUntil(
    self.registration.showNotification(payload.title || "Recodeing", {
      body: payload.body || "",
      icon: "./orb.png",
      badge: "./orb.png",
      data: { url: payload.url || "./" },
    }),
  );
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  let targetUrl = "./";
  try {
    const raw = (event.notification.data && event.notification.data.url) || "./";
    const resolved = new URL(raw, self.location.href);
    if (resolved.origin === self.location.origin) {
      targetUrl = resolved.href;
    }
  } catch {}
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((list) => {
      for (const client of list) {
        if ("focus" in client) return client.focus();
      }
      if (self.clients.openWindow) return self.clients.openWindow(targetUrl);
      return undefined;
    }),
  );
});

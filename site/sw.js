/* The browser app used to live at this address and registered a service worker here. It moved
 * to ./app/, which registers its own. A browser that still has the old worker fetches this file
 * when it checks for updates: this worker takes over, answers no requests (so the landing page
 * always comes from the network), and removes itself.
 */
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => {
  event.waitUntil(self.registration.unregister());
});

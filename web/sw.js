// sync-web.sh stamps VERSION with the source git commit id at publish time.
const VERSION = "dev";
// Local dev builds all share VERSION "dev", so caching would serve stale
// assets forever; only published (stamped) builds get the PWA cache.
const DEV_MODE = VERSION === "dev";
const CACHE_NAME = `wemu-pwa-${VERSION}`;
const ASSETS = [
  "/",
  "/index.html",
  "/player/",
  "/player/index.html",
  "/version.js",
  "/wemu.js",
  "/vfs-storage.mjs",
  "/zip.min.js",
  "/wemu.wasm",
  "/manifest.webmanifest",
  "/icons/wemu-icon-180.png",
  "/icons/wemu-icon-192.png",
  "/icons/wemu-icon-512.png",
];

// Precache through cache-busted no-cache fetches so a new VERSION never picks
// up stale assets from the browser HTTP cache heuristic.
self.addEventListener("install", (event) => {
  if (DEV_MODE) {
    event.waitUntil(self.skipWaiting());
    return;
  }
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) =>
        Promise.all(
          ASSETS.map((asset) =>
            fetch(`${asset}?v=${VERSION}`, { cache: "no-cache" }).then((response) => {
              if (!response.ok) {
                throw new Error(`precache failed: ${asset}`);
              }
              return cache.put(asset, response);
            }),
          ),
        ),
      )
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((names) =>
        Promise.all(
          names
            .filter((name) => DEV_MODE || name !== CACHE_NAME)
            .map((name) => caches.delete(name)),
        ),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") {
    return;
  }
  const url = new URL(request.url);
  if (url.origin !== location.origin) {
    return;
  }
  if (DEV_MODE) {
    event.respondWith(fetch(request, { cache: "no-cache" }));
    return;
  }
  event.respondWith(
    caches.match(request).then((cached) => {
      if (cached) {
        return cached;
      }
      return fetch(request).then((response) => {
        if (response.ok) {
          const copy = response.clone();
          caches.open(CACHE_NAME).then((cache) => cache.put(request, copy));
        }
        return response;
      });
    }),
  );
});

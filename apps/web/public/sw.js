// Agent OS service worker: app-shell cache only.
// API and health requests are never cached. Private data stays out of Cache Storage.
// BUILD_ID is replaced by scripts/build-web.sh for each build.

const BUILD_ID = "__BUILD_ID__";
const CACHE_PREFIX = "agent-os-shell-";
const CACHE_NAME = `${CACHE_PREFIX}${BUILD_ID}`;

const SHELL_ASSETS = [
  "/",
  "/index.html",
  "/offline.html",
  "/styles.css",
  "/boot.js",
  "/agent_os_web.js",
  "/agent_os_web_bg.wasm",
  "/manifest.webmanifest",
  "/icons/icon.svg",
  "/icons/icon-192.png",
  "/icons/icon-512.png",
  "/icons/apple-touch-icon.png",
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) =>
        cache.addAll(
          SHELL_ASSETS.map((url) => new Request(url, { cache: "reload" })),
        ),
      )
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => {
        const stale = keys.filter(
          (key) => key.startsWith(CACHE_PREFIX) && key !== CACHE_NAME,
        );
        return Promise.all(stale.map((key) => caches.delete(key))).then(
          () => stale.length > 0,
        );
      })
      .then((upgraded) =>
        self.clients.claim().then(() => {
          if (!upgraded) {
            return;
          }
          // A new build replaced an old one. Reload open tabs so they pick up
          // the new shell instead of running stale cached code.
          return self.clients
            .matchAll({ type: "window", includeUncontrolled: true })
            .then((windows) =>
              Promise.all(
                windows.map((client) =>
                  "navigate" in client
                    ? client.navigate(client.url).catch(() => {})
                    : Promise.resolve(),
                ),
              ),
            );
        }),
      ),
  );
});

self.addEventListener("message", (event) => {
  if (event.data === "SKIP_WAITING") {
    self.skipWaiting();
  }
});

// Outbound notifications use Web Push only. The payload is JSON written by the
// owner's server; it is shown as plain notification text, never as markup.
self.addEventListener("push", (event) => {
  let data = {};
  try {
    data = event.data ? event.data.json() : {};
  } catch (_) {
    data = { title: "Agent OS", body: "You have a new notification." };
  }
  const title = typeof data.title === "string" && data.title ? data.title : "Agent OS";
  const target = typeof data.deep_link === "string" ? data.deep_link : data.url;
  const url = typeof target === "string" && target.startsWith("/") ? target : "/";
  event.waitUntil(
    self.registration.showNotification(title, {
      body: typeof data.body === "string" ? data.body : "",
      icon: "/icons/icon-192.png",
      badge: "/icons/icon-192.png",
      tag: typeof data.tag === "string" ? data.tag : undefined,
      data: { url },
    }),
  );
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const target = (event.notification.data && event.notification.data.url) || "/";
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((windows) => {
      for (const client of windows) {
        if ("focus" in client) {
          client.navigate(target);
          return client.focus();
        }
      }
      return self.clients.openWindow(target);
    }),
  );
});

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") {
    return;
  }

  const url = new URL(request.url);
  if (url.origin !== self.location.origin) {
    return;
  }

  // Live data always goes to the network. No offline fallback for the API.
  if (
    url.pathname === "/api" ||
    url.pathname.startsWith("/api/") ||
    url.pathname === "/health" ||
    url.pathname.startsWith("/health/")
  ) {
    return;
  }

  if (request.mode === "navigate") {
    // Fresh shell first. Fall back to the cached shell, then the offline page.
    event.respondWith(
      fetch(request).catch(async () => {
        const shell = await caches.match("/index.html");
        if (shell) {
          return shell;
        }
        const offline = await caches.match("/offline.html");
        return offline || Response.error();
      }),
    );
    return;
  }

  // Fresh assets first so a running page sees new code. Fall back to the
  // cached shell only when the network is unavailable.
  event.respondWith(
    fetch(request)
      .then((response) => {
        if (response && response.ok) {
          const copy = response.clone();
          caches
            .open(CACHE_NAME)
            .then((cache) => cache.put(request, copy))
            .catch(() => {});
        }
        return response;
      })
      .catch(() =>
        caches
          .match(request)
          .then((cached) => cached || Response.error()),
      ),
  );
});

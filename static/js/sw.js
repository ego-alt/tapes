// Offline support for Tapes.
//
// Four caches. "shell": the page (which carries the first screen's data) and our static files,
// fonts included. "lists": the JSON lists (tapes, albums, artists, shows, episodes), kept
// across updates, so an update doesn't make every list slow again. Pages and JSON are network-first
// (fresh online; the last copy offline, or when the network is slow to answer); static
// files are stale-while-revalidate. "covers": covers by their own links (covers/<hash>),
// which never change, so they're kept and never asked for again. "audio": the songs and
// episodes kept on this device (static/js/offline.js fills it), asked for as
// offline/<id> and offline/ep/<id> and answered from here, byte ranges included, since
// that's how a phone plays audio. Streams and song files are never touched.
//
// Served from the app root (see server/pages.rs), so the scope is the whole
// mount: "/" standalone, "/music/" behind the dashboard proxy.

const VERSION = '__VERSION__';   // the static files' version, filled in by server/pages.rs
const SHELL_CACHE = `tapes-shell-${VERSION}`;
const AUDIO_CACHE = 'tapes-audio-v1';      // kept across updates: it's what you chose to keep
const LISTS_CACHE = 'tapes-lists-v1';      // kept across updates: bump it if the lists' JSON changes shape
const COVER_CACHE = 'tapes-covers-v1';     // kept across updates: a link's cover never changes
// How long a list may take before the copy from last time is shown instead.
const PATIENCE_MS = 3000;
const ROOT = new URL(self.registration.scope).pathname;   // always ends in "/"

// Never touched: audio, the live rip stream, auth, health and the worker.
const PASSTHROUGH = ['stream/', 'podcast/stream/', 'files/', 'api/downloads', 'auth/', 'login', 'logout',
                     'healthz', 'sw.js'];

self.addEventListener('install', (event) => {
    event.waitUntil(
        caches.open(SHELL_CACHE)
            .then((cache) => Promise.all([ROOT, `${ROOT}manifest.webmanifest`]
                .map((url) => cache.add(url).catch(() => {}))))
            .then(() => self.skipWaiting())
    );
});

self.addEventListener('activate', (event) => {
    // The browser asks for the page while this worker is still starting.
    event.waitUntil(self.registration.navigationPreload?.enable());
    event.waitUntil(
        caches.keys()
            .then((keys) => Promise.all(keys.filter((k) => k.startsWith('tapes-') && ![SHELL_CACHE, LISTS_CACHE, AUDIO_CACHE, COVER_CACHE].includes(k)).map((k) => caches.delete(k))))
            .then(() => self.clients.claim())
    );
});

self.addEventListener('fetch', (event) => {
    const request = event.request;
    if (request.method !== 'GET') return;
    const url = new URL(request.url);

    if (url.origin !== self.location.origin || !url.pathname.startsWith(ROOT)) return;
    const path = url.pathname.slice(ROOT.length);
    if (path.startsWith('offline/')) { event.respondWith(keptAudio(request, path)); return; }
    if (request.headers.has('range')) return;
    if (PASSTHROUGH.some((p) => path.startsWith(p))) return;

    if (request.mode === 'navigate') {
        event.respondWith(networkFirst(request, SHELL_CACHE, ROOT, event.preloadResponse));
    } else if (path.startsWith('api/')) {
        event.respondWith(networkFirst(request, LISTS_CACHE));
    } else if (path.startsWith('covers/')) {
        event.respondWith(cacheFirst(request));
    } else if (path.startsWith('static/') || path.startsWith('podcast/cover/')
               || path === 'manifest.webmanifest' || path === 'favicon.ico') {
        event.respondWith(staleWhileRevalidate(request));
    }
});

// Fresh from the network; the cached copy when the network fails, or hasn't answered
// within PATIENCE_MS (the fresh answer still lands in the cache for next time).
// Non-OK replies (e.g. the dashboard asking you to sign in) pass through.
async function networkFirst(request, cacheName, fallbackUrl, preloaded) {
    const cache = await caches.open(cacheName);
    const network = (async () => {
        const response = await preloaded || await fetch(request);
        if (response.ok) cache.put(request, response.clone());
        return response;
    })();
    const fallback = async () => await cache.match(request) || (fallbackUrl && await cache.match(fallbackUrl));
    const slow = new Promise((resolve) => setTimeout(resolve, PATIENCE_MS)).then(fallback);
    try {
        return await Promise.race([network, slow.then((cached) => cached || network)]);
    } catch (err) {
        const cached = await fallback();
        if (cached) return cached;
        throw err;
    }
}

// Kept for good: a link that names its contents, asked for once.
async function cacheFirst(request) {
    const cache = await caches.open(COVER_CACHE);
    const cached = await cache.match(request);
    if (cached) return cached;
    const response = await fetch(request);
    if (response.ok) cache.put(request, response.clone());
    return response;
}

async function staleWhileRevalidate(request) {
    const cache = await caches.open(SHELL_CACHE);
    const cached = await cache.match(request);
    const network = fetch(request).then((response) => {
        if (response.ok) cache.put(request, response.clone());
        return response;
    }).catch(() => cached);
    return cached || network;
}

// A kept song or episode, from the audio cache: whole, or the byte range asked for (a
// media element asks in ranges, and Safari won't play without them). One that isn't
// here (the browser cleared it) comes from the server's stream instead.
async function keptAudio(request, path) {
    const cache = await caches.open(AUDIO_CACHE);
    const kept = await cache.match(request.url, { ignoreSearch: true, ignoreVary: true });
    if (!kept) {
        const ep = path.startsWith('offline/ep/');
        const id = path.slice(ep ? 'offline/ep/'.length : 'offline/'.length);
        return fetch(`${ROOT}${ep ? 'podcast/stream/' : 'stream/'}${id}`, { headers: request.headers });
    }
    const type = kept.headers.get('Content-Type') || 'audio/mpeg';
    const range = /^bytes=(\d*)-(\d*)$/.exec(request.headers.get('range') || '');
    const blob = await kept.blob();
    const size = blob.size;
    if (!range || (range[1] === '' && range[2] === '')) {
        return new Response(blob, { headers: { 'Content-Type': type, 'Content-Length': String(size), 'Accept-Ranges': 'bytes' } });
    }
    let start, end;
    if (range[1] === '') { start = Math.max(0, size - Number(range[2])); end = size - 1; }      // the last N bytes
    else { start = Number(range[1]); end = range[2] === '' ? size - 1 : Math.min(Number(range[2]), size - 1); }
    if (start >= size || start > end) {
        return new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${size}` } });
    }
    return new Response(blob.slice(start, end + 1), { status: 206, headers: {
        'Content-Type': type, 'Content-Length': String(end - start + 1),
        'Content-Range': `bytes ${start}-${end}/${size}`, 'Accept-Ranges': 'bytes' } });
}

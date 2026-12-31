// Offline support for Tapes.
//
// Two caches. "shell": the page, our static files (fonts included), covers and the JSON
// lists (shelves, tapes, albums, artists, shows, episodes). Pages and JSON are
// network-first (fresh online, last copy offline); static files are
// stale-while-revalidate. "audio": the songs and episodes kept on this device
// (static/js/offline.js fills it), asked for as offline/<id> and offline/ep/<id> and
// answered from here, byte ranges included, since that's how a phone plays audio.
// Streams (stream/<id>) are never touched.
//
// Served from the app root (see routes/pwa.py), so the scope is the whole
// mount: "/" standalone, "/music/" behind the dashboard proxy.

const VERSION = '__VERSION__';   // the static files' version, filled in by routes/pwa.py
const SHELL_CACHE = `tapes-shell-${VERSION}`;
const AUDIO_CACHE = 'tapes-audio-v1';      // kept across updates: it's what you chose to keep
const ROOT = new URL(self.registration.scope).pathname;   // always ends in "/"

// Never touched: audio, the live rip stream, auth, health and the worker.
const PASSTHROUGH = ['stream/', 'podcast/stream/', 'api/downloads', 'auth/', 'login', 'logout',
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
            .then((keys) => Promise.all(keys.filter((k) => k.startsWith('tapes-') && k !== SHELL_CACHE && k !== AUDIO_CACHE).map((k) => caches.delete(k))))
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
        event.respondWith(networkFirst(request, ROOT, event.preloadResponse));
    } else if (path.startsWith('api/')) {
        event.respondWith(networkFirst(request));
    } else if (path.startsWith('static/') || path.startsWith('cover/') || path.startsWith('podcast/cover/')
               || path === 'manifest.webmanifest' || path === 'favicon.ico') {
        event.respondWith(staleWhileRevalidate(request));
    }
});

// Fresh from the network; the cached copy only when the network fails.
// Non-OK replies (e.g. the dashboard asking you to sign in) pass through.
async function networkFirst(request, fallbackUrl, preloaded) {
    const cache = await caches.open(SHELL_CACHE);
    try {
        const response = await preloaded || await fetch(request);
        if (response.ok) cache.put(request, response.clone());
        return response;
    } catch (err) {
        const cached = await cache.match(request) || (fallbackUrl && await cache.match(fallbackUrl));
        if (cached) return cached;
        throw err;
    }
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

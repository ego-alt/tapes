// Offline support for Tapes.
//
// Four caches. "shell": the page and our static files, fonts included, installed whole with
// each version, and the page's data (api/start). The page opens from here at once, with that
// data put in it; player.js then asks api/start for what has changed, which is kept for next
// time. "lists": the JSON lists (tapes, albums, artists, shows, episodes), kept across
// updates, so an update doesn't make every list slow again; they're network-first (fresh
// online; the last copy offline, or when the network is slow to answer). Static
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
const LISTS_CACHE = 'tapes-lists-v2';      // kept across updates: bump it if the lists' JSON changes shape
const COVER_CACHE = 'tapes-covers-v1';     // kept across updates: a link's cover never changes
// How long a list may take before the copy from last time is shown instead.
const PATIENCE_MS = 3000;
const ROOT = new URL(self.registration.scope).pathname;   // always ends in "/"
const START = `${ROOT}api/start`;
const LISTS = /^api\/(playlists\/[^/]+\/tracks|(albums|artists)(\/tracks)?|shortlist|podcast\/.+)$/;

// Never touched: audio, the live rip stream, auth, health and the worker.
const PASSTHROUGH = ['stream/', 'podcast/stream/', 'files/', 'api/downloads', 'auth/', 'login', 'logout',
                     'healthz', 'sw.js'];

// A version is installed whole, the page with every file it names, or not at all.
self.addEventListener('install', (event) => {
    event.waitUntil((async () => {
        const page = await fetch(ROOT);
        if (!page.ok || page.redirected) throw new Error('signed out');
        const html = await page.clone().text();
        const files = [...html.matchAll(/(?:href|src)="([^"]*static\/[^"]*)"/g)].map((m) => m[1]);
        const cache = await caches.open(SHELL_CACHE);
        await cache.put(ROOT, page);
        await cache.addAll([...new Set(files), `${ROOT}manifest.webmanifest`]);
        await self.skipWaiting();
    })());
});

self.addEventListener('activate', (event) => {
    event.waitUntil(self.registration.navigationPreload?.disable());   // (earlier versions used it)
    event.waitUntil(
        caches.keys()
            .then((keys) => Promise.all(keys.filter((k) => k.startsWith('tapes-') && ![SHELL_CACHE, LISTS_CACHE, AUDIO_CACHE, COVER_CACHE].includes(k)).map((k) => caches.delete(k))))
            .then(() => self.clients.claim())
    );
});

self.addEventListener('fetch', (event) => {
    const request = event.request;
    const url = new URL(request.url);
    if (request.method === 'POST' && url.pathname === `${ROOT}api/playstate`) { leaving(event); return; }
    if (request.method !== 'GET') return;

    if (url.origin !== self.location.origin || !url.pathname.startsWith(ROOT)) return;
    const path = url.pathname.slice(ROOT.length);
    if (path.startsWith('offline/')) { event.respondWith(keptAudio(request, path)); return; }
    if (request.headers.has('range')) return;
    if (PASSTHROUGH.some((p) => path.startsWith(p))) return;

    if (request.mode === 'navigate') {
        if (!path) event.respondWith(openPage(event));
    } else if (url.pathname === START) {
        event.respondWith(freshStart(request));
    } else if (LISTS.test(path)) {
        event.respondWith(networkFirst(request));
    } else if (path.startsWith('covers/')) {
        event.respondWith(cacheFirst(request));
    } else if (path.startsWith('static/') || path.startsWith('podcast/cover/')
               || path === 'manifest.webmanifest' || path === 'favicon.ico') {
        event.respondWith(staleWhileRevalidate(request));
    }
});

async function openPage(event) {
    const cache = await caches.open(SHELL_CACHE);
    const [page, start] = await Promise.all([cache.match(ROOT), cache.match(START)]);
    if (!page) return fetch(event.request);
    if (!start) return page;
    const data = (await start.text()).replaceAll('<', '\\u003c');
    const html = (await page.text()).replace(/(<script id="start"[^>]*>)[^<]*/, (_, tag) => tag + data);
    return new Response(html, { headers: { 'Content-Type': 'text/html; charset=utf-8' } });
}

async function freshStart(request) {
    const response = await fetch(request);
    if (response.ok) await (await caches.open(SHELL_CACHE)).put(START, response.clone());
    return response;
}

// The page's parting word on what's playing (beaconPlaystate in player.js): once that's
// saved, the page's data is fetched again, to open there.
function leaving(event) {
    const saved = fetch(event.request);
    event.respondWith(saved);
    event.waitUntil(saved.then(() => freshStart(START)).catch(() => {}));
}

// Fresh from the network; the cached copy when the network fails, or hasn't answered
// within PATIENCE_MS (the fresh answer still lands in the cache for next time).
// Non-OK replies (e.g. the dashboard asking you to sign in) pass through.
async function networkFirst(request) {
    const cache = await caches.open(LISTS_CACHE);
    const network = (async () => {
        const response = await fetch(request);
        if (response.ok) cache.put(request, response.clone());
        return response;
    })();
    const fallback = () => cache.match(request);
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

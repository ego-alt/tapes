// Offline listening: songs, tapes and downloaded episodes kept on this device.
//
// What's kept is a list here (localStorage, per device: "on this phone" means this
// one); the audio is in its own cache, "tapes-audio-v1", each song under
// offline/<id> and each episode under offline/ep/<id>. The service worker answers
// those addresses from the cache, byte ranges included (static/js/sw.js), and the
// player asks for them only for what's kept, so ordinary streaming never goes near
// any of this. A kept song plays from the phone online too, which spares the
// connection.
//
// A song is on the phone while anything keeps it: kept on its own, or on a kept
// tape. A kept tape follows the tape: songs added to it come down, songs taken off
// go (unless kept some other way) whenever it's opened online, and when the app
// starts. Everything's checked against the cache when the app starts, so a cache the
// browser cleared shows as not on the phone, and comes down again.
window.Offline = (() => {
  const KEY = "tapes-offline-v1", CACHE = "tapes-audio-v1";
  const M = window.MUSIC;
  const at = (p) => new URL(p, document.baseURI).href;
  const songUrl = (id) => at(`offline/${id}`), epUrl = (id) => at(`offline/ep/${id}`);
  const supported = "caches" in window && "serviceWorker" in navigator;

  const blank = () => ({ songs: {}, singles: [], tapes: {}, episodes: {} });
  let state = blank();
  try {
    const s = JSON.parse(localStorage.getItem(KEY));
    if (s && s.songs) state = { ...blank(), ...s };
  } catch (_) { /* private mode, or nothing kept yet */ }
  const save = () => { try { localStorage.setItem(KEY, JSON.stringify(state)); } catch (_) { /* full or private */ } };

  const here = new Set(), hereEp = new Set();    // what the cache actually holds
  const listeners = new Set();
  const changed = () => listeners.forEach((f) => { try { f(); } catch (e) { console.error(e); } });

  function wanted() {
    const ids = new Set(state.singles);
    Object.values(state.tapes).forEach((t) => t.ids.forEach((id) => ids.add(id)));
    return ids;
  }

  // ---------- filling the cache ----------
  let running = null, again = false, report = () => {};
  // Bring down what's wanted and not here, and let go of what's here and not wanted.
  function fill() {
    if (!supported) return Promise.resolve(null);
    if (running) { again = true; return running; }
    running = (async () => {
      let got = 0, failed = 0, full = false, total = 0;
      do {
        again = false;
        const cache = await caches.open(CACHE);
        const want = wanted();
        for (const id of [...here]) if (!want.has(id)) { await cache.delete(songUrl(id)); here.delete(id); }
        for (const id of [...hereEp]) if (!state.episodes[id]) { await cache.delete(epUrl(id)); hereEp.delete(id); }
        Object.keys(state.songs).map(Number).forEach((id) => { if (!want.has(id)) delete state.songs[id]; });
        save();
        changed();
        const todo = [...[...want].filter((id) => !here.has(id)).map((id) => ["song", id]),
                      ...Object.keys(state.episodes).map(Number).filter((id) => !hereEp.has(id)).map((id) => ["ep", id])];
        total += todo.length;
        if (todo.length) report({ got, total });
        for (const [kind, id] of todo) {
          if (!navigator.onLine || full) break;
          const ep = kind === "ep";
          if (ep ? !state.episodes[id] : !wanted().has(id)) continue;     // let go while waiting
          try {
            const res = await fetch(ep ? M.epStreamBase + id : M.streamBase + id, { cache: "no-store" });
            if (!res.ok) throw new Error(`stream ${res.status}`);
            const blob = await res.blob();          // all of it, so a dropped connection keeps no half-song
            await cache.put(ep ? epUrl(id) : songUrl(id), new Response(blob, { headers: {
              "Content-Type": res.headers.get("Content-Type") || "audio/mpeg", "Content-Length": String(blob.size) } }));
            (ep ? hereEp : here).add(id);
            got++;
            report({ got, total });
            changed();
          } catch (e) {
            if (e && e.name === "QuotaExceededError") full = true;
            failed++;
          }
        }
      } while (again && !full && navigator.onLine);
      return { got, failed, full, total };
    })().finally(() => { running = null; });
    return running;
  }

  // What the cache holds, read as soon as this loads: the player waits for it before it
  // restores what was playing, so a kept song picks up offline.
  const ready = (async () => {
    if (!supported) return;
    try {
      const keys = await (await caches.open(CACHE)).keys();
      for (const req of keys) {
        const m = /\/offline\/(ep\/)?(\d+)$/.exec(new URL(req.url).pathname);
        if (m) (m[1] ? hereEp : here).add(Number(m[2]));
      }
    } catch (_) { /* no Cache API here: nothing's on the phone */ }
  })();

  async function init() {
    await ready;
    if (!supported) return;
    changed();
    if (!navigator.onLine) return;
    // A kept tape may have changed on another device since: follow it.
    for (const [key, tape] of Object.entries(state.tapes)) {
      try {
        const res = await fetch(at(`api/playlists/${key}/tracks`), { cache: "no-store" });
        if (res.status === 404) { delete state.tapes[key]; continue; }    // the tape's gone
        if (res.ok) follow(key, tape.name, await res.json());
      } catch (_) { /* offline after all: keep what's here */ }
    }
    save();
    fill();
  }
  window.addEventListener("online", () => fill());

  function remember(tracks) { tracks.forEach((t) => { if (t && t.kind !== "episode") state.songs[t.id] = t; }); }
  function follow(key, name, tracks) {
    state.tapes[key] = { name, ids: tracks.filter((t) => t.kind !== "episode").map((t) => t.id) };
    remember(tracks);
  }
  async function persist() {
    // Ask the browser to keep the cache when space runs low (it may say no).
    try { if (navigator.storage && navigator.storage.persist) await navigator.storage.persist(); } catch (_) { /* fine */ }
  }

  return {
    supported,
    onChange: (f) => listeners.add(f),
    onProgress: (f) => { report = f; },
    ready,
    init,
    fill,
    // Kept and in the cache: plays with no connection.
    has: (id) => here.has(id),
    hasEpisode: (id) => hereEp.has(id),
    // Kept (whether or not it's down yet).
    keepsSong: (id) => wanted().has(id),
    keepsSingle: (id) => state.singles.includes(id),
    keepsTape: (key) => !!state.tapes[key],
    keepsEpisode: (id) => !!state.episodes[id],
    // Where the player should ask for it: the phone's copy when there is one.
    // (Only once the service worker answers for this page: before that the server would 404.)
    src: (t) => !navigator.serviceWorker.controller ? null
      : t.kind === "episode" ? (hereEp.has(t.id) ? epUrl(t.id) : null) : (here.has(t.id) ? songUrl(t.id) : null),
    // Everything kept, for the "On this phone" shelf: kept songs first, then each tape's.
    tracks() {
      const seen = new Set(), out = [];
      const add = (id) => { if (!seen.has(id) && state.songs[id]) { seen.add(id); out.push(state.songs[id]); } };
      state.singles.forEach(add);
      Object.values(state.tapes).forEach((t) => t.ids.forEach(add));
      return out;
    },
    count: () => wanted().size,
    keepSong(t) { persist(); if (!state.singles.includes(t.id)) state.singles.push(t.id); remember([t]); save(); return fill(); },
    // True when the song stays anyway, kept by a tape.
    forgetSong(id) {
      state.singles = state.singles.filter((x) => x !== id);
      save(); fill();
      return wanted().has(id);
    },
    keepTape(key, name, tracks) { persist(); follow(key, name, tracks); save(); return fill(); },
    forgetTape(key) { delete state.tapes[key]; save(); return fill(); },
    // A kept tape opened online: follow what's on it now.
    syncTape(key, tracks) {
      if (!state.tapes[key]) return;
      const before = state.tapes[key].ids.join();
      follow(key, state.tapes[key].name, tracks);
      if (state.tapes[key].ids.join() !== before) { save(); fill(); }
    },
    keepEpisode(ep) { persist(); state.episodes[ep.id] = { id: ep.id, title: ep.title }; save(); return fill(); },
    forgetEpisode(id) { delete state.episodes[id]; save(); return fill(); },
    async usage() {
      try { const e = await navigator.storage.estimate(); return e; } catch (_) { return null; }
    },
  };
})();

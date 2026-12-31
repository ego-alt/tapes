/* A file fetched in chunks that carries on from where it stopped when the connection
 * drops: it asks again for the rest (a byte range), a few times, waiting longer each
 * time, so a bad patch of signal costs a pause rather than the whole download. The
 * gapless deck (deck-audio.js) streams songs through it, and the device cache
 * (offline.js) fills through it. An answer that isn't the file (a 404, a 403) ends it. */
(function () {
  const TRIES = 5;                 // in a row without a byte getting through
  const wait = (ms, signal) => new Promise((resolve, reject) => {
    const t = setTimeout(resolve, ms);
    signal?.addEventListener("abort", () => { clearTimeout(t); reject(new DOMException("aborted", "AbortError")); }, { once: true });
  });

  /** Yields the file's bytes in order, from byte `start`; `info.type` is its Content-Type
   *  once known. `cache` is fetch's: "no-store" when the bytes are kept elsewhere (the
   *  device cache). */
  async function* chunks(url, { signal, cache = "default", info = {}, start = 0 } = {}) {
    let got = start, misses = 0;
    for (;;) {
      let res;
      try {
        res = await fetch(url, { signal, cache, headers: got ? { Range: `bytes=${got}-` } : {} });
      } catch (e) {
        if (e.name === "AbortError" || ++misses >= TRIES) throw e;
        await wait(500 * 2 ** misses, signal);
        continue;
      }
      if (!res.ok || !res.body) throw new Error(`stream ${res.status}`);
      if (got && res.status !== 206) throw new Error("the server sent the file from the start");
      info.type = info.type || res.headers.get("Content-Type");
      const reader = res.body.getReader();
      try {
        for (;;) {
          const { done, value } = await reader.read();
          if (done) return;
          got += value.length;
          misses = 0;
          yield value;
        }
      } catch (e) {
        if (e.name === "AbortError" || ++misses >= TRIES) throw e;
        await wait(500 * 2 ** misses, signal);
      }
    }
  }

  window.Resume = { chunks };
})();
